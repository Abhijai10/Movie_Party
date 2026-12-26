//! Test-only diagnostics for the exact owned W2 finite source benchmark.
//! No production log/event behavior, credentials, source URLs or media bytes.
use super::{
    mpv_get_double, mpv_get_flag, mpv_get_int64, MpvEvent, MpvFns, MpvHandle, MpvPlayer,
    W2CallbackCounts, DIRECT_RESOURCE,
};
use crate::media::direct::{DirectError, DirectMedia};
use crate::media::player::LocalPlayer;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;
use std::sync::{
    atomic::{AtomicI64, AtomicUsize, Ordering},
    Arc, OnceLock,
};
use std::time::{Duration, Instant};

pub(super) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("MP_W2_MPV_SEEK_TRACE").is_some())
}

// Pinned v0.41.0 client.h mpv_event / mpv_event_log_message. Consume before
// the next mpv_wait_event; only inspect the documented log-message payload.
#[repr(C)]
struct Event {
    kind: c_int,
    error: c_int,
    _reply_userdata: u64,
    data: *mut c_void,
}
#[repr(C)]
struct Log {
    prefix: *const c_char,
    _level: *const c_char,
    text: *const c_char,
    _log_level: c_int,
}

pub(super) unsafe fn request(lib: &libloading::Library, handle: MpvHandle) {
    if !enabled() {
        return;
    }
    let Ok(request) = lib.get::<unsafe extern "C" fn(MpvHandle, *const c_char) -> c_int>(
        b"mpv_request_log_messages\0",
    ) else {
        eprintln!("W2 native seek diagnostic log subscription symbol unavailable");
        return;
    };
    let result = request(handle, c"v".as_ptr());
    eprintln!("W2 native seek diagnostic verbose subscription result={result}");
}

// The opt-in causal experiment runs a single generated player. Track
// ordered real native start/loaded/restart IDs, not command admission.
static STARTED: AtomicI64 = AtomicI64::new(-1);
static LOADED: AtomicI64 = AtomicI64::new(-1);
static RESTARTED: AtomicI64 = AtomicI64::new(-1);

unsafe fn event(ptr: MpvEvent) -> bool {
    static RECORDS: AtomicUsize = AtomicUsize::new(0);
    let Some(event) = ptr.cast::<Event>().as_ref() else {
        return false;
    };
    if event.kind == 0 {
        return false;
    }
    match event.kind {
        6 => {
            if let Some(id) = event.data.cast::<i64>().as_ref() {
                STARTED.store(*id, Ordering::SeqCst);
            }
        }
        8 => LOADED.store(STARTED.load(Ordering::SeqCst), Ordering::SeqCst),
        21 => RESTARTED.store(STARTED.load(Ordering::SeqCst), Ordering::SeqCst),
        _ => {}
    }
    if matches!(event.kind, 6 | 7 | 8 | 20 | 21 | 24) {
        if RECORDS.fetch_add(1, Ordering::Relaxed) < 300 {
            eprintln!("W2 native event id={} result={}", event.kind, event.error);
        }
    } else if event.kind == 2 {
        if let Some(log) = event.data.cast::<Log>().as_ref() {
            if !log.prefix.is_null() && !log.text.is_null() {
                let prefix = CStr::from_ptr(log.prefix).to_string_lossy();
                // Only diagnostic categories and bounded technical text;
                // the runner is an isolated generated fixture and never
                // uses a real media file or remote address.
                let message = CStr::from_ptr(log.text).to_string_lossy();
                let bounded: String = message.chars().take(480).collect();
                let lower = bounded.to_ascii_lowercase();
                if (["demux", "lavf", "cplayer", "ffmpeg", "stream", "overflow"]
                    .iter()
                    .any(|v| prefix.contains(*v)))
                    && (["seek", "restart", "eof", "cache", "overflow", "read error"]
                        .iter()
                        .any(|v| lower.contains(*v)))
                    && !lower.contains("http")
                    && !lower.contains("/users/")
                    && !lower.contains("/volumes/")
                    && RECORDS.fetch_add(1, Ordering::Relaxed) < 300
                {
                    eprintln!("W2 native diagnostic {prefix}: {}", bounded.trim());
                }
            }
        }
    }
    true
}

pub(super) unsafe fn record_one(ptr: MpvEvent) {
    if enabled() {
        event(ptr);
    }
}

pub(super) unsafe fn consume(handle: MpvHandle, fns: &MpvFns, first: MpvEvent) {
    if !enabled() {
        return;
    }
    let mut next = first;
    for i in 0..16 {
        if !event(next) || i == 15 {
            break;
        }
        next = (fns.mpv_wait_event)(handle, 0.0);
    }
}

pub(super) fn state(p: &MpvPlayer, target: u64, elapsed: u128, frame_seen: bool, phase: &str) {
    if !enabled() || !p.direct.as_ref().is_some_and(|d| d.source.is_hls()) {
        return;
    }
    let props = [
        "time-pos",
        "pause",
        "seeking",
        "seekable",
        "paused-for-cache",
        "cache-buffering-state",
        "demuxer-cache-duration",
        "demuxer-cache-state/debug-seeking",
        "demuxer-cache-state/debug-low-level-seeks",
        "demuxer-cache-state/debug-byte-level-seeks",
        "demuxer-cache-state/reader-pts",
        "demuxer-cache-state/cache-end",
        "demuxer-cache-state/idle",
        "demuxer-cache-state/eof",
        "eof-reached",
        "stream-pos",
        "audio-pts",
        "video-pts",
    ]
    .iter()
    .map(|key| (*key, p.property_text(key)))
    .collect::<Vec<_>>();
    let snapshot = p.snapshot();
    eprintln!("W2 native seek poll {phase} target={target} elapsed={elapsed}ms frame={frame_seen} state={:?} pos={} ranges={:?} props={props:?}",snapshot.state,snapshot.position_ms,p.hls_cache_ranges_for_test());
}

/// Isolated experiment only. Never an enabled production seek path: same
/// existing native handle and same already admitted fixed callback resource,
/// fresh demux/cursor, actual file-loaded/restart/frame proof before the
/// original 5-second budget. The normal fixture remains unchanged without
/// this explicitly selected diagnostic.
pub(super) fn same_owner_reopen(
    p: &mut MpvPlayer,
    source: &Arc<DirectMedia>,
    target: u64,
) -> Result<Arc<W2CallbackCounts>, DirectError> {
    let registration = p.direct.as_ref().ok_or(DirectError::Superseded)?;
    if !Arc::ptr_eq(&registration.source, source) || !source.is_hls() {
        return Err(DirectError::Superseded);
    }
    if let Some(error) = source.failure() {
        return Err(error);
    }
    if !enabled() || std::env::var_os("MP_W2_SAME_REOPEN").is_none() {
        return Err(DirectError::NotSeekable);
    }
    let (handle, fns) = p.handle.zip(p.fns).ok_or(DirectError::Superseded)?;
    let generation = p.native_decoder_generation_for_test();
    let callbacks = registration.callbacks.clone();
    let previous = callbacks.snapshot();
    let duration = p.duration().ok_or(DirectError::NotSeekable)?;
    if target >= duration
        || !source.timeline_matches(duration)
        || p.property_text("path").as_deref() != Some("moviepartydirect://movie")
        || unsafe { mpv_get_flag(handle, &fns, "pause") } != Some(true)
        || previous.2 != 1
        || previous.3 != 1
    {
        return Err(DirectError::NotSeekable);
    }
    let old_id =
        unsafe { mpv_get_int64(handle, &fns, "playlist/0/id") }.ok_or(DirectError::NotSeekable)?;
    let fields = [
        "volume",
        "mute",
        "speed",
        "aid",
        "sid",
        "ao",
        "sub-delay",
        "video-aspect-override",
    ];
    let presentation = fields
        .iter()
        .map(|k| (*k, p.property_text(k)))
        .collect::<Vec<_>>();
    for _ in 0..4 {
        unsafe {
            consume(handle, &fns, (fns.mpv_wait_event)(handle, 0.0));
        }
    }
    // Clear the diagnostic's preceding loaded/restart observation. The
    // old ID can never satisfy the new mpv playlist entry's lifecycle.
    let began = Instant::now();
    STARTED.store(-1, Ordering::SeqCst);
    LOADED.store(-1, Ordering::SeqCst);
    RESTARTED.store(-1, Ordering::SeqCst);
    p.first_direct_frame = false;
    p.frame_decoded = false;
    let options = CString::new(format!(
        "start={:.3},pause=yes,hr-seek=yes",
        target as f64 / 1000.0
    ))
    .unwrap();
    let args = [
        c"loadfile".as_ptr(),
        DIRECT_RESOURCE.as_ptr(),
        c"replace".as_ptr(),
        c"-1".as_ptr(),
        options.as_ptr(),
        ptr::null(),
    ];
    let rc = unsafe { (fns.mpv_command)(handle, args.as_ptr()) };
    eprintln!("W2 causal same-owned loadfile accepted code={rc} oldEntry={old_id} callbackBefore={previous:?} target={target}");
    if rc != 0 {
        return Err(DirectError::NotSeekable);
    }
    let mut frame = false;
    let mut last_trace = 0;
    while began.elapsed() < Duration::from_secs(5) {
        if let Some(error) = source.failure() {
            return Err(error);
        }
        if p.handle != Some(handle)
            || p.native_decoder_generation_for_test() != generation
            || !p
                .direct
                .as_ref()
                .is_some_and(|r| Arc::ptr_eq(&r.source, source))
            || unsafe { mpv_get_flag(handle, &fns, "pause") } == Some(false)
        {
            return Err(DirectError::Superseded);
        }
        let rendered = p.render_next_frame().is_some();
        let id = unsafe { mpv_get_int64(handle, &fns, "playlist/0/id") };
        let start = STARTED.load(Ordering::SeqCst);
        let loaded = LOADED.load(Ordering::SeqCst);
        let restart = RESTARTED.load(Ordering::SeqCst);
        let lifecycle = id.is_some_and(|v| v != old_id && v == start && v == loaded);
        let actual = unsafe { mpv_get_double(handle, &fns, "time-pos") }
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| (v * 1000.0) as u64);
        let near_target = actual.is_some_and(|v| v.abs_diff(target) <= 150);
        let native_at_target =
            near_target && unsafe { mpv_get_flag(handle, &fns, "seeking") } == Some(false);
        let observed = callbacks.snapshot();
        let new_cursor = observed.0 == previous.0 + 1
            && observed.1 == previous.1 + 1
            && observed.2 == 1
            && observed.3 == 1;
        // A new-file render can precede its restart event. Latch only the
        // exact new entry/cursor at the actual target, then separately
        // require matched restart and settled native clock before success.
        frame |= lifecycle && new_cursor && near_target && rendered && p.video_height().is_some();
        if began.elapsed().as_millis() >= last_trace {
            eprintln!("W2 causal reopen waiting {}ms id={id:?} start={start} loaded={loaded} restart={restart} callbacks={observed:?} clock={actual:?} frame={frame} paused={:?}",began.elapsed().as_millis(),p.property_text("pause"));
            last_trace = began.elapsed().as_millis() + 250;
        }
        if lifecycle
            && id == Some(restart)
            && new_cursor
            && native_at_target
            && frame
            && p.duration() == Some(duration)
            && p.video_height().is_some()
            && unsafe { mpv_get_flag(handle, &fns, "pause") } == Some(true)
        {
            assert_eq!(
                p.property_text("path").as_deref(),
                Some("moviepartydirect://movie")
            );
            assert_eq!(
                p.tracks()
                    .map_err(|_| DirectError::NotSeekable)?
                    .audio
                    .len(),
                1
            );
            let after = fields
                .iter()
                .map(|k| (*k, p.property_text(k)))
                .collect::<Vec<_>>();
            assert_eq!(presentation, after, "actual local presentation retained");
            eprintln!("W2 causal same-owned reopened actual {}ms entry={id:?} old={old_id} callbacks={observed:?} actualClock={actual:?} presentation={after:?} no automatic playback",began.elapsed().as_millis());
            p.first_direct_frame = true;
            return Ok(callbacks);
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    eprintln!("W2 causal same-owned reopen timed out; no actual readiness claimed");
    Err(DirectError::NotSeekable)
}
