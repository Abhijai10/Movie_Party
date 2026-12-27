//! Real libmpv backend using dynamic loading (dlopen/dlsym) with the
//! software renderer (`mpv_render_context` / `MPV_RENDER_API_TYPE_SW`).
//!
//! This module is only compiled when the `mpv` feature is enabled.
//! At runtime, the bundled libmpv shared library must be present in the
//! `.app` bundle at `Contents/Resources/mpv_runtime/`.
//!
//! GPU context embedding (`wid`) is NOT supported by this LGPL build of
//! libmpv (the `gpu`/`gpu-next` VOs have no macOS GPU context).  Instead
//! we use the `mpv_render_context` API with software rendering, which
//! produces an RGBA buffer that the host pushes onto the native NSView's
//! backing layer via `native_surface::display_frame`.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use crate::media::direct::{DirectError, DirectFormat, DirectMedia};

use super::tracks::{assemble_tracks, external_subtitle_flags, RawTrack};
use super::{
    is_streaming_media_source, presentation, LocalPlayer, PlayerError, PlayerSnapshot, PlayerState,
    PlayerTracks,
};

mod cache_seek;
mod direct_caption;
mod hls_frame;
mod hls_readback;
mod hls_reopen;
#[cfg(test)]
mod w2_seek_diagnostic;

type MpvHandle = *mut c_void;
type MpvEvent = *const c_void;
const DIRECT_PROTOCOL: &CStr = c"moviepartydirect";
const DIRECT_RESOURCE: &CStr = c"moviepartydirect://movie";
const MPV_ERROR_LOADING_FAILED: c_int = -13;

type StreamOpen = unsafe extern "C" fn(*mut c_void, *mut c_char, *mut StreamCallbacks) -> c_int;
#[repr(C)]
struct StreamCallbacks {
    cookie: *mut c_void,
    read: Option<unsafe extern "C" fn(*mut c_void, *mut c_char, u64) -> i64>,
    seek: Option<unsafe extern "C" fn(*mut c_void, i64) -> i64>,
    size: Option<unsafe extern "C" fn(*mut c_void) -> i64>,
    close: Option<unsafe extern "C" fn(*mut c_void)>,
}
// libmpv before 1.106 has only the stable prefix above.
#[repr(C)]
struct CancellableStreamCallbacks {
    base: StreamCallbacks,
    cancel: Option<unsafe extern "C" fn(*mut c_void)>,
}
#[cfg(test)]
#[derive(Default)]
pub(crate) struct W2CallbackCounts {
    opened: std::sync::atomic::AtomicUsize,
    closed: std::sync::atomic::AtomicUsize,
    active: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
}
#[cfg(test)]
impl W2CallbackCounts {
    pub(crate) fn snapshot(&self) -> (usize, usize, usize, usize) {
        (
            self.opened.load(Ordering::SeqCst),
            self.closed.load(Ordering::SeqCst),
            self.active.load(Ordering::SeqCst),
            self.peak.load(Ordering::SeqCst),
        )
    }
}
struct DirectRegistration {
    source: Arc<DirectMedia>,
    cancellable: bool,
    // mpv_event_end_file playlist_entry_id was added in client API1.108.
    // Older native runtimes cannot prove this exact replacement lifecycle.
    reopen_events: bool,
    #[cfg(test)]
    callbacks: Arc<W2CallbackCounts>,
}
struct DirectCursor {
    source: Arc<DirectMedia>,
    offset: u64, // only accessed by the serial mpv demux callbacks
    cancelled: AtomicBool,
    #[cfg(test)]
    callbacks: Arc<W2CallbackCounts>,
}
unsafe extern "C" fn direct_open(
    data: *mut c_void,
    uri: *mut c_char,
    info: *mut StreamCallbacks,
) -> c_int {
    if CStr::from_ptr(uri) != DIRECT_RESOURCE {
        return MPV_ERROR_LOADING_FAILED;
    }
    let registration = &*(data.cast::<DirectRegistration>());
    #[cfg(test)]
    {
        let active = registration.callbacks.active.fetch_add(1, Ordering::SeqCst) + 1;
        registration
            .callbacks
            .peak
            .fetch_max(active, Ordering::SeqCst);
        registration.callbacks.opened.fetch_add(1, Ordering::SeqCst);
    }
    let cursor = Box::new(DirectCursor {
        source: registration.source.clone(),
        offset: 0,
        cancelled: AtomicBool::new(false),
        #[cfg(test)]
        callbacks: registration.callbacks.clone(),
    });
    info.write(StreamCallbacks {
        cookie: Box::into_raw(cursor).cast(),
        read: Some(direct_read),
        seek: Some(direct_seek),
        size: Some(direct_size),
        close: Some(direct_close),
    });
    if registration.cancellable {
        ptr::addr_of_mut!((*info.cast::<CancellableStreamCallbacks>()).cancel)
            .write(Some(direct_cancel));
    }
    0
}

#[cfg(test)]
fn w2_trace_read(
    source: &DirectMedia,
    offset: u64,
    max: u64,
    result: Result<usize, DirectError>,
    elapsed: Duration,
) {
    use std::sync::{atomic::AtomicUsize, OnceLock};
    static ENABLED: OnceLock<bool> = OnceLock::new();
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    if *ENABLED.get_or_init(|| std::env::var_os("MP_W2_READ_TRACE").is_some())
        && source.is_hls()
        && (offset >= source.length().saturating_sub(1024 * 1024)
            || result.is_err()
            || result == Ok(0))
        && COUNT.fetch_add(1, Ordering::Relaxed) < 256
    {
        eprintln!(
            "W2 direct callback read offset={offset}/{} max={max} result={result:?} elapsed={}ms",
            source.length(),
            elapsed.as_millis()
        );
    }
}
unsafe extern "C" fn direct_read(cookie: *mut c_void, out: *mut c_char, max: u64) -> i64 {
    // The cancel callback accesses only the atomic flag. Do not take an
    // exclusive reference to the entire cursor on the demux thread.
    let cursor = cookie.cast::<DirectCursor>();
    let cancelled = &*ptr::addr_of!((*cursor).cancelled);
    if cancelled.load(Ordering::Relaxed) {
        return -1;
    }
    let source = &*ptr::addr_of!((*cursor).source);
    let offset = &mut *ptr::addr_of_mut!((*cursor).offset);
    let buffer = std::slice::from_raw_parts_mut(out.cast::<u8>(), max.min(1024 * 1024) as usize);
    #[cfg(test)]
    let began = Instant::now();
    let result = source.read(*offset, buffer, cancelled);
    #[cfg(test)]
    w2_trace_read(source, *offset, max, result, began.elapsed());
    match result {
        Ok(count) => {
            *offset += count as u64;
            count as i64
        }
        Err(_) => -1,
    }
}
unsafe extern "C" fn direct_seek(cookie: *mut c_void, position: i64) -> i64 {
    let cursor = cookie.cast::<DirectCursor>();
    if position < 0
        || position as u64 > (*cursor).source.length()
        || (*cursor).cancelled.load(Ordering::Relaxed)
    {
        return -1;
    }
    #[cfg(test)]
    {
        use std::sync::{atomic::AtomicUsize, OnceLock};
        static ENABLED: OnceLock<bool> = OnceLock::new();
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        if *ENABLED.get_or_init(|| std::env::var_os("MP_W2_READ_TRACE").is_some())
            && (*cursor).source.is_hls()
            && COUNT.fetch_add(1, Ordering::Relaxed) < 128
        {
            eprintln!(
                "W2 direct callback seek from={} to={position}/{}",
                (*cursor).offset,
                (*cursor).source.length()
            );
        }
    }
    (*cursor).offset = position as u64;
    position
}
unsafe extern "C" fn direct_size(cookie: *mut c_void) -> i64 {
    (*cookie.cast::<DirectCursor>()).source.length() as i64
}
unsafe extern "C" fn direct_cancel(cookie: *mut c_void) {
    (*cookie.cast::<DirectCursor>())
        .cancelled
        .store(true, Ordering::Relaxed);
}
unsafe extern "C" fn direct_close(cookie: *mut c_void) {
    let cursor = Box::from_raw(cookie.cast::<DirectCursor>());
    #[cfg(test)]
    {
        cursor.callbacks.active.fetch_sub(1, Ordering::SeqCst);
        cursor.callbacks.closed.fetch_add(1, Ordering::SeqCst);
    }
    drop(cursor);
}

#[derive(Clone, Copy)]
struct MpvFns {
    mpv_create: unsafe extern "C" fn() -> MpvHandle,
    mpv_initialize: unsafe extern "C" fn(MpvHandle) -> c_int,
    mpv_terminate_destroy: unsafe extern "C" fn(MpvHandle),
    mpv_command: unsafe extern "C" fn(MpvHandle, *const *const c_char) -> c_int,
    mpv_command_async: Option<unsafe extern "C" fn(MpvHandle, u64, *const *const c_char) -> c_int>,
    mpv_command_ret: Option<
        unsafe extern "C" fn(MpvHandle, *const *const c_char, *mut cache_seek::Node) -> c_int,
    >,
    mpv_get_property: unsafe extern "C" fn(MpvHandle, *const c_char, u64, *mut c_void) -> c_int,
    mpv_get_property_async:
        Option<unsafe extern "C" fn(MpvHandle, u64, *const c_char, c_int) -> c_int>,
    mpv_set_property: unsafe extern "C" fn(MpvHandle, *const c_char, u64, *const c_void) -> c_int,
    /// String-valued property write. libmpv's own C string helpers, used for
    /// subtitle presentation and `aid`/`sid` selection (M16).
    mpv_set_property_string: unsafe extern "C" fn(MpvHandle, *const c_char, *const c_char) -> c_int,
    /// Borrowed string read; the returned buffer must be released with
    /// [`MpvFns::mpv_free`].
    mpv_get_property_string: unsafe extern "C" fn(MpvHandle, *const c_char) -> *mut c_char,
    mpv_free: unsafe extern "C" fn(*mut c_void),
    mpv_free_node_contents: Option<unsafe extern "C" fn(*mut cache_seek::Node)>,
    mpv_set_option_string: unsafe extern "C" fn(MpvHandle, *const c_char, *const c_char) -> c_int,
    mpv_wait_event: unsafe extern "C" fn(MpvHandle, f64) -> MpvEvent,
    mpv_error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    mpv_render_context_create:
        unsafe extern "C" fn(*mut *mut c_void, MpvHandle, *const MpvRenderParam) -> c_int,
    mpv_render_context_render: unsafe extern "C" fn(*mut c_void, *const MpvRenderParam) -> c_int,
    /// Optional: present since mpv 0.29. Without it the renderer always
    /// renders, exactly as before this was introduced.
    mpv_render_context_update: Option<unsafe extern "C" fn(*mut c_void) -> u64>,
    mpv_render_context_get_info: Option<unsafe extern "C" fn(*mut c_void, MpvRenderParam) -> c_int>,
    mpv_render_context_free: unsafe extern "C" fn(*mut c_void),
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MpvRenderParam {
    type_: i32,
    data: *mut c_void,
}

const MPV_FORMAT_FLAG: u64 = 3;
const MPV_FORMAT_DOUBLE: u64 = 5;
const MPV_FORMAT_INT64: u64 = 4;
const MPV_ERROR_SUCCESS: c_int = 0;
/// libmpv's `MPV_ERROR_COMMAND`: the command was refused or failed to run.
const MPV_ERROR_COMMAND: c_int = -12;

unsafe fn mpv_get_double(mpv: MpvHandle, fns: &MpvFns, name: &str) -> Option<f64> {
    let c_name = CString::new(name).ok()?;
    let mut out: f64 = 0.0;
    let result = (fns.mpv_get_property)(
        mpv,
        c_name.as_ptr(),
        MPV_FORMAT_DOUBLE,
        &mut out as *mut _ as *mut c_void,
    );
    if result == MPV_ERROR_SUCCESS {
        Some(out)
    } else {
        None
    }
}

unsafe fn mpv_get_int64(mpv: MpvHandle, fns: &MpvFns, name: &str) -> Option<i64> {
    let c_name = CString::new(name).ok()?;
    let mut out: i64 = 0;
    let result = (fns.mpv_get_property)(
        mpv,
        c_name.as_ptr(),
        MPV_FORMAT_INT64,
        &mut out as *mut _ as *mut c_void,
    );
    if result == MPV_ERROR_SUCCESS {
        Some(out)
    } else {
        None
    }
}

unsafe fn mpv_get_flag(mpv: MpvHandle, fns: &MpvFns, name: &str) -> Option<bool> {
    let c_name = CString::new(name).ok()?;
    // mpv's MPV_FORMAT_FLAG is an `int` that reads back as 0/1.
    let mut out: c_int = 0;
    let result = (fns.mpv_get_property)(
        mpv,
        c_name.as_ptr(),
        MPV_FORMAT_FLAG,
        &mut out as *mut _ as *mut c_void,
    );
    if result == MPV_ERROR_SUCCESS {
        Some(out != 0)
    } else {
        None
    }
}

/// Read a string-valued property. libmpv owns the buffer it returns, so it is
/// released with `mpv_free` before this function returns.
unsafe fn mpv_get_string(mpv: MpvHandle, fns: &MpvFns, name: &str) -> Option<String> {
    let c_name = CString::new(name).ok()?;
    let value = (fns.mpv_get_property_string)(mpv, c_name.as_ptr());
    if value.is_null() {
        return None;
    }
    let text = CStr::from_ptr(value).to_string_lossy().into_owned();
    (fns.mpv_free)(value as *mut c_void);
    Some(text)
}

/// Write one string property and report libmpv's own error text on refusal.
unsafe fn mpv_set_string(
    mpv: MpvHandle,
    fns: &MpvFns,
    name: &str,
    value: &str,
) -> Result<(), String> {
    let c_name = CString::new(name).map_err(|e| format!("property name {name}: {e}"))?;
    let c_value = CString::new(value).map_err(|e| format!("property {name} value: {e}"))?;
    let result = (fns.mpv_set_property_string)(mpv, c_name.as_ptr(), c_value.as_ptr());
    if result == MPV_ERROR_SUCCESS {
        return Ok(());
    }
    let reason = (fns.mpv_error_string)(result);
    let message = if reason.is_null() {
        format!("libmpv refused {name}={value}")
    } else {
        CStr::from_ptr(reason).to_string_lossy().into_owned()
    };
    Err(format!("{name}={value}: {message}"))
}

/// Read libmpv's `track-list` into the app's track snapshot.
///
/// libmpv exposes the list only through indices and scalar properties, so the
/// rows are read one property at a time and handed to the pure assembler.
unsafe fn read_tracks(mpv: MpvHandle, fns: &MpvFns) -> PlayerTracks {
    let count = mpv_get_int64(mpv, fns, "track-list/count")
        .unwrap_or(0)
        .max(0);
    // Which track is actually playing is `current-tracks/*/id`, not the
    // `selected` flag on the list row: the row flag stays false until libmpv
    // activates the file, and `aid=auto` resolves only then.
    let current_audio = mpv_get_int64(mpv, fns, "current-tracks/audio/id");
    let current_sub = mpv_get_int64(mpv, fns, "current-tracks/sub/id");
    let mut raw = Vec::with_capacity(count as usize);
    for index in 0..count {
        let prefix = format!("track-list/{index}");
        let id = mpv_get_int64(mpv, fns, &format!("{prefix}/id"));
        let kind = mpv_get_string(mpv, fns, &format!("{prefix}/type"));
        let selected = match (kind.as_deref(), id) {
            (Some("audio"), Some(id)) => current_audio == Some(id),
            (Some("sub"), Some(id)) => current_sub == Some(id),
            _ => false,
        };
        raw.push(RawTrack {
            id,
            kind,
            language: mpv_get_string(mpv, fns, &format!("{prefix}/lang")),
            title: mpv_get_string(mpv, fns, &format!("{prefix}/title")),
            codec: mpv_get_string(mpv, fns, &format!("{prefix}/codec")),
            selected,
        });
    }
    assemble_tracks(&raw)
}

/// The mpv options this player sets at initialisation, as `(name, value)`.
///
/// Kept as a pure function so the configuration is assertable without a
/// libmpv handle or a loaded file — the audio decision in particular
/// (AUD-06) was previously invisible to every test.
fn player_init_options() -> Vec<(&'static str, &'static str)> {
    vec![
        ("msg-level", "all=status"),
        ("quiet", "yes"),
        ("terminal", "no"),
        // This backend owns a software render context; never select a separate OS window.
        ("vo", "libmpv"),
        // AUD-03: hold the last frame at end of file instead of dropping into
        // mpv's idle state. Without this the file is unloaded at EOF,
        // `time-pos`/`duration` stop resolving, and "the movie finished" is
        // indistinguishable from "the player broke" — there is nothing stable
        // left to detect. With it, `eof-reached` stays yes, the final frame
        // remains on screen, and `snapshot()` can report a real `Completed`.
        ("keep-open", "yes"),
        // AUD-06: audio is enabled *explicitly* rather than by omission.
        //
        // These are mpv's documented defaults, so this is not a behaviour
        // change — it is the decision made visible. Nothing in this repository
        // had ever produced a sound, and a silent default is not a decision
        // anyone can review. `ao=auto` lets mpv pick the platform's audio
        // output (CoreAudio on macOS, WASAPI on Windows) rather than pinning
        // one that may not exist.
        //
        // This does NOT prove audio works. It proves the player asks for it.
        // End-to-end audio and A-V sync remain unverified — see the AUD-06
        // entry in the remediation report.
        ("audio", "auto"),
        ("aid", "auto"),
        ("ao", "auto"),
    ]
}

unsafe fn mpv_set_option(
    mpv: MpvHandle,
    fns: &MpvFns,
    name: &str,
    value: &str,
) -> Result<(), PlayerError> {
    let c_name = CString::new(name).map_err(|_| PlayerError::PlaybackError {
        message: "invalid option name".to_string(),
    })?;
    let c_value = CString::new(value).map_err(|_| PlayerError::PlaybackError {
        message: "invalid option value".to_string(),
    })?;
    let result = (fns.mpv_set_option_string)(mpv, c_name.as_ptr(), c_value.as_ptr());
    if result == MPV_ERROR_SUCCESS {
        Ok(())
    } else {
        mpv_result(result, fns, "option failed")
    }
}

unsafe fn mpv_result(result: c_int, fns: &MpvFns, fallback: &str) -> Result<(), PlayerError> {
    if result == MPV_ERROR_SUCCESS {
        return Ok(());
    }
    let error_str = (fns.mpv_error_string)(result);
    let message = if error_str.is_null() {
        fallback.to_string()
    } else {
        CStr::from_ptr(error_str).to_string_lossy().into_owned()
    };
    Err(PlayerError::PlaybackError { message })
}

fn direct_player_error(error: PlayerError) -> DirectError {
    // This helper only wraps static setup failures; never report curl
    // stderr or a private remote input from the decoder.
    tracing::debug!(%error, "native direct media setup did not complete");
    #[cfg(test)]
    eprintln!("P1 native setup: {error}");
    DirectError::Unsupported
}

// Test-only observation of the actual single production correction token.
// These receipt fields do not grant or change ordinary seek admission.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct W2SameCacheCorrectionReceipt {
    pub(crate) considered: bool,
    pub(crate) lost_output: bool,
    pub(crate) observed: Option<u64>,
    pub(crate) ranges: Option<Vec<(f64, f64)>>,
    pub(crate) before_epoch: Option<u64>,
    pub(crate) after_epoch: Option<u64>,
    pub(crate) command_result: Option<c_int>,
    pub(crate) reason: &'static str,
}

// Local correction cannot itself grant readiness; the fresh render and
// typed readback epoch must prove the same exact requested target.
#[derive(Clone, Copy)]
struct HlsCacheCorrectionGate {
    considered: bool,
    deadline_live: bool,
    owner_current: bool,
    source_current: bool,
    epoch_current: bool,
    entry_current: bool,
    frame_current: bool,
    lifecycle_current: bool,
    geometry_current: bool,
    readback_current: bool,
}
impl HlsCacheCorrectionGate {
    fn allows(self, sample: &hls_readback::Sample, target: u64) -> bool {
        !self.considered
            && self.deadline_live
            && self.owner_current
            && self.source_current
            && self.epoch_current
            && self.entry_current
            && self.frame_current
            && self.lifecycle_current
            && self.geometry_current
            && self.readback_current
            && sample.paused == Some(true)
            && sample.seeking == Some(false)
            && sample
                .position
                .is_some_and(|pos| pos.abs_diff(target) > hls_frame::FRAME_TOLERANCE_MS)
    }

    fn allows_lost(
        self,
        sample: &hls_readback::Sample,
        target: u64,
        drop_baseline: Option<u64>,
        queue_empty: bool,
    ) -> bool {
        !self.considered
            && self.deadline_live
            && self.owner_current
            && self.source_current
            && self.epoch_current
            && self.entry_current
            && !self.frame_current
            && self.lifecycle_current
            && self.geometry_current
            && self.readback_current
            && queue_empty
            && sample.entry.is_some()
            && sample.paused == Some(true)
            && sample.seeking == Some(false)
            && sample
                .position
                .is_some_and(|pos| pos.abs_diff(target) <= hls_frame::FRAME_TOLERANCE_MS)
            && drop_baseline
                .zip(sample.drop_count)
                .is_some_and(|(before, now)| now > before)
    }
}
fn cache_covers_hls_correction(ranges: Option<&[(f64, f64)]>, actual: u64, target: u64) -> bool {
    let target = target as f64 / 1000.0;
    [actual, actual.saturating_add(1)]
        .into_iter()
        .all(|ms| cache_seek::contiguous(ranges, Some(ms as f64 / 1000.0), target))
}

// Owned by the original pending operation, never a player-global retry.
struct HlsCacheCorrection {
    source: Arc<DirectMedia>,
    handle: MpvHandle,
    entry: i64,
    epoch: u64,
    target: u64,
    deadline: Instant,
    // Only a safely sampled earlier native VO count may witness drop growth.
    // No baseline disables only missing-frame recovery, not wrong-frame correction.
    drop_baseline: Option<u64>,
    lost_eligibility_requested: bool,
}

pub struct MpvPlayer {
    handle: Option<MpvHandle>,
    fns: Option<MpvFns>,
    loaded_path: Option<std::path::PathBuf>,
    direct: Option<Box<DirectRegistration>>,
    hls_reopen: hls_reopen::State,
    hls_frame: hls_frame::State,
    hls_readback: hls_readback::Readback,
    hls_geometry_verified: bool,
    first_direct_frame: bool,
    frame_decoded: bool,
    #[cfg(test)]
    hls_cached_seeks: u64,
    #[cfg(test)]
    hls_fresh_seeks: u64,
    #[cfg(test)]
    w2_cache_correction_receipt: Option<W2SameCacheCorrectionReceipt>,
    #[cfg(test)]
    w2_disable_cache_correction_control: bool,
    #[cfg(all(test, target_os = "macos"))]
    w2_play_calls: u64,
    #[cfg(any(test, debug_assertions))]
    decoder_generation: u64,
    snapshot: PlayerSnapshot,
    surface_handle: Option<usize>,
    unavailable: bool,
    render_ctx: Option<*mut c_void>,
    render_w: usize,
    render_h: usize,
    render_stride: usize,
    render_buf: Vec<u8>,
}

impl MpvPlayer {
    pub fn new() -> Self {
        Self {
            handle: None,
            fns: None,
            loaded_path: None,
            direct: None,
            hls_reopen: hls_reopen::State::default(),
            hls_frame: hls_frame::State::default(),
            hls_readback: hls_readback::Readback::default(),
            hls_geometry_verified: false,
            first_direct_frame: false,
            frame_decoded: false,
            #[cfg(test)]
            hls_cached_seeks: 0,
            #[cfg(test)]
            hls_fresh_seeks: 0,
            #[cfg(test)]
            w2_cache_correction_receipt: None,
            #[cfg(test)]
            w2_disable_cache_correction_control: false,
            #[cfg(all(test, target_os = "macos"))]
            w2_play_calls: 0,
            #[cfg(any(test, debug_assertions))]
            decoder_generation: 0,
            snapshot: PlayerSnapshot::default(),
            surface_handle: None,
            unavailable: false,
            render_ctx: None,
            render_w: 640,
            render_h: 480,
            render_stride: 0,
            render_buf: Vec::new(),
        }
    }

    fn load_library(
        surface_handle: usize,
    ) -> Result<(MpvHandle, MpvFns, *mut c_void), PlayerError> {
        Self::load_library_for_source(surface_handle, None, None)
    }

    fn load_library_for_source(
        _surface_handle: usize,
        source: Option<&DirectMedia>,
        deadline: Option<Instant>,
    ) -> Result<(MpvHandle, MpvFns, *mut c_void), PlayerError> {
        // Narrow v7 selected master must use the precise already-verified
        // bundled native runtime, not any generic loader fallback. Every
        // existing local/MP4/WebM/v5/v6 path keeps the ordinary candidate list.
        let pinned = source
            .map(|s| s.hls_master_runtime_path())
            .transpose()
            .map_err(|_| PlayerError::InitFailed {
                reason: "Verified selected HLS native runtime unavailable".into(),
            })?
            .flatten();
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(PlayerError::NotReady);
        }
        let lib = if let Some(path) = &pinned {
            unsafe { libloading::Library::new(path) }.map_err(|_| PlayerError::LibMpvUnavailable)?
        } else {
            Self::open_mpv_library()?
        };
        let fns = MpvFns {
            mpv_create: unsafe {
                *lib.get::<unsafe extern "C" fn() -> MpvHandle>(b"mpv_create\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_create symbol: {e}"),
                    })?
            },
            mpv_initialize: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle) -> c_int>(b"mpv_initialize\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_initialize symbol: {e}"),
                    })?
            },
            mpv_terminate_destroy: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle)>(b"mpv_terminate_destroy\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_terminate_destroy symbol: {e}"),
                    })?
            },
            mpv_command: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, *const *const c_char) -> c_int>(
                    b"mpv_command\0",
                )
                .map_err(|e| PlayerError::InitFailed {
                    reason: format!("mpv_command symbol: {e}"),
                })?
            },
            mpv_command_async: unsafe {
                lib.get::<unsafe extern "C" fn(MpvHandle, u64, *const *const c_char) -> c_int>(
                    b"mpv_command_async\0",
                )
                .ok()
                .map(|v| *v)
            },
            mpv_command_ret: unsafe {
                lib.get::<unsafe extern "C" fn(
                    MpvHandle,
                    *const *const c_char,
                    *mut cache_seek::Node,
                ) -> c_int>(b"mpv_command_ret\0")
                    .ok()
                    .map(|v| *v)
            },
            mpv_get_property: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, *const c_char, u64, *mut c_void) -> c_int>(b"mpv_get_property\0").map_err(|e| PlayerError::InitFailed { reason: format!("mpv_get_property symbol: {e}") })?
            },
            mpv_get_property_async: unsafe {
                lib.get::<unsafe extern "C" fn(MpvHandle, u64, *const c_char, c_int) -> c_int>(
                    b"mpv_get_property_async\0",
                )
                .ok()
                .map(|v| *v)
            },
            mpv_set_property: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, *const c_char, u64, *const c_void) -> c_int>(b"mpv_set_property\0").map_err(|e| PlayerError::InitFailed { reason: format!("mpv_set_property symbol: {e}") })?
            },
            mpv_set_option_string: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, *const c_char, *const c_char) -> c_int>(
                    b"mpv_set_option_string\0",
                )
                .map_err(|e| PlayerError::InitFailed {
                    reason: format!("mpv_set_option_string symbol: {e}"),
                })?
            },
            mpv_set_property_string: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, *const c_char, *const c_char) -> c_int>(
                    b"mpv_set_property_string\0",
                )
                .map_err(|e| PlayerError::InitFailed {
                    reason: format!("mpv_set_property_string symbol: {e}"),
                })?
            },
            mpv_get_property_string: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, *const c_char) -> *mut c_char>(
                    b"mpv_get_property_string\0",
                )
                .map_err(|e| PlayerError::InitFailed {
                    reason: format!("mpv_get_property_string symbol: {e}"),
                })?
            },
            mpv_free: unsafe {
                *lib.get::<unsafe extern "C" fn(*mut c_void)>(b"mpv_free\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_free symbol: {e}"),
                    })?
            },
            mpv_free_node_contents: unsafe {
                lib.get::<unsafe extern "C" fn(*mut cache_seek::Node)>(b"mpv_free_node_contents\0")
                    .ok()
                    .map(|symbol| *symbol)
            },
            mpv_wait_event: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, f64) -> MpvEvent>(b"mpv_wait_event\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_wait_event symbol: {e}"),
                    })?
            },
            mpv_error_string: unsafe {
                *lib.get::<unsafe extern "C" fn(c_int) -> *const c_char>(b"mpv_error_string\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_error_string symbol: {e}"),
                    })?
            },
            mpv_render_context_create: unsafe {
                *lib.get::<unsafe extern "C" fn(
                    *mut *mut c_void,
                    MpvHandle,
                    *const MpvRenderParam,
                ) -> c_int>(b"mpv_render_context_create\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_render_context_create symbol: {e}"),
                    })?
            },
            mpv_render_context_render: unsafe {
                *lib.get::<unsafe extern "C" fn(*mut c_void, *const MpvRenderParam) -> c_int>(
                    b"mpv_render_context_render\0",
                )
                .map_err(|e| PlayerError::InitFailed {
                    reason: format!("mpv_render_context_render symbol: {e}"),
                })?
            },
            mpv_render_context_update: unsafe {
                lib.get::<unsafe extern "C" fn(*mut c_void) -> u64>(b"mpv_render_context_update\0")
                    .ok()
                    .map(|symbol| *symbol)
            },
            mpv_render_context_get_info: unsafe {
                lib.get::<unsafe extern "C" fn(*mut c_void, MpvRenderParam) -> c_int>(
                    b"mpv_render_context_get_info\0",
                )
                .ok()
                .map(|symbol| *symbol)
            },
            mpv_render_context_free: unsafe {
                *lib.get::<unsafe extern "C" fn(*mut c_void)>(b"mpv_render_context_free\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_render_context_free symbol: {e}"),
                    })?
            },
        };
        if let Some(source) = source.filter(|_| pinned.is_some()) {
            source
                .verify_hls_master_runtime_symbol(fns.mpv_create as *const c_void)
                .map_err(|_| PlayerError::InitFailed {
                    reason: "Selected HLS native runtime image mismatch".into(),
                })?;
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(PlayerError::NotReady);
        }
        let mpv = unsafe { (fns.mpv_create)() };
        if mpv.is_null() {
            return Err(PlayerError::InitFailed {
                reason: "mpv_create returned null".to_string(),
            });
        }
        // Every early return below destroys the handle it created. This loop
        // used to `?` straight out of the function and leak it.
        for (name, value) in player_init_options() {
            if let Err(error) = unsafe { mpv_set_option(mpv, &fns, name, value) } {
                unsafe { (fns.mpv_terminate_destroy)(mpv) };
                return Err(error);
            }
        }
        let result = unsafe { (fns.mpv_initialize)(mpv) };
        if result != MPV_ERROR_SUCCESS {
            let err_str = unsafe { (fns.mpv_error_string)(result) };
            let msg = if err_str.is_null() {
                "mpv_initialize failed".to_string()
            } else {
                unsafe { CStr::from_ptr(err_str).to_string_lossy().into_owned() }
            };
            unsafe { (fns.mpv_terminate_destroy)(mpv) };
            return Err(PlayerError::InitFailed { reason: msg });
        }
        let sw_api = CString::new("sw").unwrap();
        let mut render_ctx: *mut c_void = ptr::null_mut();
        let create_params = [
            MpvRenderParam {
                type_: 1,
                data: sw_api.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                type_: 0,
                data: ptr::null_mut(),
            },
        ];
        let rc_create = unsafe {
            (fns.mpv_render_context_create)(&mut render_ctx, mpv, create_params.as_ptr())
        };
        if rc_create != 0 {
            let err_str = unsafe { (fns.mpv_error_string)(rc_create) };
            unsafe { (fns.mpv_terminate_destroy)(mpv) };
            return Err(PlayerError::InitFailed {
                reason: if err_str.is_null() {
                    "render context creation failed".to_string()
                } else {
                    unsafe { CStr::from_ptr(err_str).to_string_lossy().into_owned() }
                },
            });
        }
        if render_ctx.is_null() {
            unsafe { (fns.mpv_terminate_destroy)(mpv) };
            return Err(PlayerError::InitFailed {
                reason: "render context is null".to_string(),
            });
        }
        let _lib = std::mem::ManuallyDrop::new(lib);
        Ok((mpv, fns, render_ctx))
    }

    /// Register a file-like source, not a URL supplied to the decoder. mpv
    /// sees only our fixed internal URI; it cannot address any other origin.
    fn register_direct(&mut self) -> Result<(), PlayerError> {
        let (handle, fns) = self.ensure_ready()?;
        let registration = self.direct.as_mut().ok_or(PlayerError::NotReady)?;
        let library = Self::open_mpv_library()?;
        unsafe {
            let version = library
                .get::<unsafe extern "C" fn() -> std::ffi::c_ulong>(b"mpv_client_api_version\0")
                .map_err(|_| PlayerError::LibMpvUnavailable)?;
            let api = version();
            registration.cancellable = api >= ((1 << 16) | 106);
            registration.reopen_events = api >= ((1 << 16) | 108);
            #[cfg(test)]
            if registration.source.is_hls() {
                w2_seek_diagnostic::request(&library, handle);
            }
            let add = library.get::<unsafe extern "C" fn(
                MpvHandle, *const c_char, *mut c_void, StreamOpen
            ) -> c_int>(b"mpv_stream_cb_add_ro\0").map_err(|_| PlayerError::LibMpvUnavailable)?;
            mpv_result(
                add(
                    handle,
                    DIRECT_PROTOCOL.as_ptr(),
                    (&mut **registration as *mut DirectRegistration).cast(),
                    direct_open,
                ),
                &fns,
                "direct stream registration failed",
            )?;
            // Apply before load and fail if mpv refuses any isolation setting.
            // Bundled macOS disables the ytdl script at build time (its
            // property is absent). Compatible builds that include it must
            // switch it off for this route.
            if mpv_get_string(handle, &fns, "ytdl").is_some() {
                mpv_set_string(handle, &fns, "ytdl", "no")
                    .map_err(|message| PlayerError::InitFailed { reason: message })?;
            }
            let (demuxer, options) =
                direct_caption::direct_demux_profile(registration.source.format());
            for (name, value) in [
                ("demuxer-lavf-format", demuxer),
                ("demuxer-lavf-o", options),
                ("load-unsafe-playlists", "no"),
                // Never resolve neighboring segments, captions, audio or
                // cover art on behalf of a remote source.
                ("ordered-chapters", "no"),
                ("autoload-files", "no"),
                ("cache", "yes"),
                ("demuxer-max-bytes", "16MiB"),
                ("demuxer-max-back-bytes", "8MiB"),
            ] {
                mpv_set_string(handle, &fns, name, value).map_err(|message| {
                    PlayerError::InitFailed {
                        reason: format!("direct player option {name}: {message}"),
                    }
                })?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn w2_begin_ring_for_test() {
        hls_frame::ring_begin();
    }
    #[cfg(test)]
    pub(crate) fn w2_dump_ring_for_test() {
        hls_frame::ring_dump();
    }
    // No source identity or frame surrogate: the currently owned native
    // registration must still refer to this exact immutable local lease.
    pub(crate) fn proves_current_direct_source(&self, source: &Arc<DirectMedia>) -> bool {
        self.direct
            .as_ref()
            .is_some_and(|d| Arc::ptr_eq(&d.source, source) && d.source.failure().is_none())
            && self.native_frame_proven()
    }

    #[cfg(test)]
    pub fn prepare_direct(source: Arc<DirectMedia>) -> Result<Self, DirectError> {
        Self::prepare_direct_cancellable(source, &AtomicBool::new(false))
    }

    pub fn prepare_direct_cancellable(
        source: Arc<DirectMedia>,
        cancelled: &AtomicBool,
    ) -> Result<Self, DirectError> {
        Self::prepare_direct_cancellable_until(source, cancelled, None)
    }

    pub(crate) fn prepare_direct_cancellable_until(
        source: Arc<DirectMedia>,
        cancelled: &AtomicBool,
        master_deadline: Option<Instant>,
    ) -> Result<Self, DirectError> {
        if master_deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(DirectError::NotSeekable);
        }
        if cancelled.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        let mut player = Self::new();
        player.direct = Some(Box::new(DirectRegistration {
            source: source.clone(),
            cancellable: false,
            reopen_events: false,
            #[cfg(test)]
            callbacks: Arc::new(W2CallbackCounts::default()),
        }));
        player.snapshot.state = PlayerState::Ready;
        let (handle, fns, render) =
            Self::load_library_for_source(0, Some(&source), master_deadline)
                .map_err(direct_player_error)?;
        player.handle = Some(handle);
        #[cfg(any(test, debug_assertions))]
        {
            player.decoder_generation += 1;
        }
        player.fns = Some(fns);
        player.render_ctx = Some(render);
        if source.is_hls()
            && (fns.mpv_get_property_async.is_none()
                || fns.mpv_render_context_get_info.is_none()
                || fns.mpv_command_async.is_none())
        {
            return Err(DirectError::Unsupported);
        }
        if master_deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(DirectError::NotSeekable);
        }
        if master_deadline.is_some() && cancelled.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        player.register_direct().map_err(direct_player_error)?;
        // This consumer must own the first paused frame, including a silent MP4.
        // Do not drain initial native events in a different observer first.
        player.queue_current_media().map_err(direct_player_error)?;
        // Unlike local placeholder readiness, a direct URL must have opened,
        // discovered its actual timeline, and decoded a picture while paused.
        let began = Instant::now();
        let mut sought_first_frame = false;
        let deadline = master_deadline.unwrap_or(began + Duration::from_secs(12));
        loop {
            if master_deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(DirectError::NotSeekable);
            }
            if cancelled.load(Ordering::Relaxed) {
                return Err(DirectError::Superseded);
            }
            if let Some(error) = source.failure() {
                return Err(error);
            }
            if source.is_hls() {
                player.render_next_frame();
                if let Some(error) = source.failure() {
                    return Err(error);
                }
                if player.hls_readback.invalid {
                    return Err(DirectError::Unsupported);
                }
                if player.native_frame_proven() {
                    let duration = player
                        .snapshot
                        .duration_ms
                        .filter(|v| *v > 0 && source.timeline_matches(*v));
                    if let Some(duration) = duration {
                        if player
                            .hls_readback
                            .last
                            .as_ref()
                            .is_some_and(|s| s.paused == Some(true))
                        {
                            player.snapshot.duration_ms = Some(duration);
                            player.snapshot.state = PlayerState::Paused;
                            player.first_direct_frame = true;
                            return Ok(player);
                        }
                    }
                }
                if !sought_first_frame
                    && !player.frame_decoded
                    && player.hls_frame.pending.is_none()
                    && !player.hls_readback.has_frame()
                    && player.hls_readback.loaded
                    && began.elapsed() > Duration::from_millis(250)
                {
                    // Metadata-only async probe for the existing single
                    // origin request when an initialized file has not emitted
                    // a frame. This is never public readiness.
                    use hls_readback::Purpose::Preload;
                    if let Some(Ok((sample, true))) = player.hls_readback.take(Preload) {
                        if player.hls_source_metadata(&sample, true) {
                            let duration = sample.duration.ok_or(DirectError::Unsupported)?;
                            player.snapshot.duration_ms = Some(duration);
                            player.hls_readback.entry = sample.entry;
                            player.hls_readback.retire(true);
                            player.hls_geometry_verified = false;
                            player.hls_frame.begin(0);
                            let args = [
                                c"seek".as_ptr(),
                                c"0".as_ptr(),
                                c"absolute+exact".as_ptr(),
                                ptr::null(),
                            ];
                            unsafe {
                                mpv_result(
                                    (fns.mpv_command)(handle, args.as_ptr()),
                                    &fns,
                                    "failed to seek initialized HLS origin",
                                )
                                .map_err(direct_player_error)?;
                            }
                            sought_first_frame = true;
                        } else if source.failure().is_none() {
                            player.hls_readback.retry_current(Preload);
                        }
                    } else {
                        player.hls_readback.request(handle, &fns, Preload, true);
                    }
                }
            } else {
                let snapshot = player.snapshot();
                let seekable = unsafe { mpv_get_flag(handle, &fns, "seekable") == Some(true) };
                if let Some(duration) = snapshot.duration_ms.filter(|value| *value > 0) {
                    if seekable
                        && player.video_height().is_some()
                        && player.render_next_frame().is_some()
                    {
                        player.snapshot.duration_ms = Some(duration);
                        player.snapshot.state = PlayerState::Paused;
                        player.first_direct_frame = true;
                        return Ok(player);
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err(DirectError::Unsupported);
            }
            unsafe {
                let event = (fns.mpv_wait_event)(handle, 0.05);
                if source.is_hls() {
                    player.pump_hls_events(handle, &fns, event);
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn hls_seek_paths_for_test(&self) -> (u64, u64) {
        (self.hls_cached_seeks, self.hls_fresh_seeks)
    }
    #[cfg(test)]
    pub(crate) fn hls_cache_ranges_for_test(&self) -> Option<Vec<(f64, f64)>> {
        cache_seek::seekable_ranges(self.handle?, &self.fns?)
    }
    #[cfg(test)]
    pub(crate) fn w2_callback_counts_for_test(&self) -> Option<Arc<W2CallbackCounts>> {
        self.direct.as_ref().map(|d| d.callbacks.clone())
    }
    #[cfg(test)]
    pub(crate) fn w2_playlist_entry_for_test(&self) -> Option<i64> {
        let (handle, fns) = self.handle.zip(self.fns)?;
        unsafe { mpv_get_int64(handle, &fns, "playlist/0/id") }
    }
    #[cfg(test)]
    pub(crate) fn w2_same_owner_reopen_for_test(
        &mut self,
        source: &Arc<DirectMedia>,
        position_ms: u64,
    ) -> Result<Arc<W2CallbackCounts>, DirectError> {
        w2_seek_diagnostic::same_owner_reopen(self, source, position_ms)
    }

    #[cfg(test)]
    pub(crate) fn w2_legacy_fractional_explicit_reopen_for_test(
        &mut self,
        source: &Arc<DirectMedia>,
        position_ms: u64,
    ) -> Result<(), PlayerError> {
        // Diagnostic only: compare an already admitted identical legacy
        // source's existing normal seek and existing replacement lifecycle.
        // No new player, URI, room operation, authority, or playback intent.
        if !self.direct.as_ref().is_some_and(|d| {
            Arc::ptr_eq(&d.source, source) && d.source.is_hls() && d.source.failure().is_none()
        }) || self.hls_reopen.pending.is_some()
            || !self.native_frame_proven()
            || self.property_text("pause").as_deref() != Some("yes")
        {
            return Err(PlayerError::NotReady);
        }
        self.hls_frame.retire();
        hls_reopen::begin(self, position_ms)
    }

    #[cfg(test)]
    pub(crate) fn w2_legacy_fractional_offset_seek_for_test(
        &mut self,
        source: &Arc<DirectMedia>,
        position_ms: u64,
    ) -> Result<Result<(), DirectError>, PlayerError> {
        // Pinned v0.41 native demuxer-only preroll, scoped to the owned
        // legacy fixture's 0.998s independent fragment, rounded up to 1s.
        // The public requested target/precision remains untouched.
        const OPTION: &str = "options/hr-seek-demuxer-offset";
        if !self.direct.as_ref().is_some_and(|d| {
            Arc::ptr_eq(&d.source, source) && d.source.is_hls() && d.source.failure().is_none()
        }) || self.hls_reopen.pending.is_some()
            || !self.native_frame_proven()
            || self.property_text("pause").as_deref() != Some("yes")
        {
            return Err(PlayerError::NotReady);
        }
        let (handle, fns) = self.ensure_ready()?;
        let old = self.property_text(OPTION).ok_or(PlayerError::NotReady)?;
        let restore = |p: &mut Self| {
            let restored = p.handle == Some(handle)
                && p.direct
                    .as_ref()
                    .is_some_and(|d| Arc::ptr_eq(&d.source, source))
                && unsafe { mpv_set_string(handle, &fns, OPTION, &old) }.is_ok()
                && p.property_text(OPTION).as_deref() == Some(old.as_str());
            eprintln!("W2 legacy test-only native preroll restored={restored} old={old}");
            if !restored {
                // No modified/ambiguous owner may escape this diagnostic.
                p.close();
                return Err(PlayerError::NotReady);
            }
            Ok(())
        };
        let installed = unsafe { mpv_set_string(handle, &fns, OPTION, "1.0") }.is_ok();
        let readback = self.property_text(OPTION);
        eprintln!("W2 legacy test-only native preroll installed={installed} old={old} readback={readback:?} requestedExact={position_ms}");
        if !installed
            || readback
                .as_deref()
                .and_then(|value| value.parse::<f64>().ok())
                != Some(1.0)
        {
            restore(self)?;
            return Err(PlayerError::NotReady);
        }
        let result = self.verify_direct_seek(position_ms);
        // Terminal read only. If native fresh output is still queued, don't
        // block it with a synchronous option write: retire this exact test
        // owner instead and explicitly fail the diagnostic.
        let queued = self
            .render_ctx
            .and_then(|ctx| hls_frame::critical_trace_flags(&fns, ctx));
        if queued.is_none_or(|(mask, _)| mask & 1 != 0) {
            eprintln!("W2 legacy test-only native preroll terminal queue={queued:?}; closing exact owner rather than retain modified option");
            self.close();
            return Err(PlayerError::NotReady);
        }
        restore(self)?;
        Ok(result)
    }

    #[cfg(test)]
    pub(crate) fn w2_legacy_fractional_no_framedrop_seek_for_test(
        &mut self,
        source: &Arc<DirectMedia>,
        position_ms: u64,
    ) -> Result<Result<(), DirectError>, PlayerError> {
        // Isolated diagnostic only: the existing pinned seek decoder's
        // documented pre-target discard option, not normal VO framedrop.
        // No source/command/position/network authority or default changes.
        const OPTION: &str = "options/hr-seek-framedrop";
        if !self.direct.as_ref().is_some_and(|d| {
            Arc::ptr_eq(&d.source, source) && d.source.is_hls() && d.source.failure().is_none()
        }) || self.hls_reopen.pending.is_some()
            || !self.native_frame_proven()
            || self.property_text("pause").as_deref() != Some("yes")
        {
            return Err(PlayerError::NotReady);
        }
        let (handle, fns) = self.ensure_ready()?;
        let old = self
            .property_text(OPTION)
            .filter(|v| v == "yes")
            .ok_or(PlayerError::NotReady)?;
        let restore = |p: &mut Self| {
            let restored = p.handle == Some(handle)
                && p.direct
                    .as_ref()
                    .is_some_and(|d| Arc::ptr_eq(&d.source, source))
                && unsafe { mpv_set_string(handle, &fns, OPTION, &old) }.is_ok()
                && p.property_text(OPTION).as_deref() == Some(old.as_str());
            if !restored {
                p.close();
                return Err(PlayerError::NotReady);
            }
            Ok(())
        };
        let installed = unsafe { mpv_set_string(handle, &fns, OPTION, "no") }.is_ok();
        let readback = self.property_text(OPTION);
        if !installed || readback.as_deref() != Some("no") {
            restore(self)?;
            return Err(PlayerError::NotReady);
        }
        let result = self.w2_verify_without_cache_correction_for_test(position_ms);
        let queued = self
            .render_ctx
            .and_then(|ctx| hls_frame::critical_trace_flags(&fns, ctx));
        if queued.is_none_or(|(mask, _)| mask & 1 != 0) {
            self.close();
            return Err(PlayerError::NotReady);
        }
        let decoder_drops = self.property_text("decoder-frame-drop-count");
        let vo_drops = self.property_text("frame-drop-count");
        restore(self)?;
        eprintln!("W2 framedrop causal option prior={old} effective={readback:?} restored=yes exactRequested={position_ms} decoderDrops={decoder_drops:?} voDrops={vo_drops:?}");
        Ok(result)
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn w2_varied_operation_counts_for_test(&self) -> (u64, u64, u64, u64) {
        (
            self.hls_frame.epoch,
            self.hls_cached_seeks,
            self.hls_fresh_seeks,
            self.w2_play_calls,
        )
    }

    #[cfg(test)]
    pub(crate) fn w2_same_cache_correction_for_test(
        &mut self,
        source: &Arc<DirectMedia>,
        position_ms: u64,
    ) -> Result<(Result<(), DirectError>, W2SameCacheCorrectionReceipt), PlayerError> {
        // Observe the shipping seek path; no diagnostic arming or retry.
        if self.w2_cache_correction_receipt.is_some()
            || self.w2_disable_cache_correction_control
            || !self.direct.as_ref().is_some_and(|d| {
                Arc::ptr_eq(&d.source, source) && d.source.is_hls() && d.source.failure().is_none()
            })
            || self.hls_reopen.pending.is_some()
            || !self.native_frame_proven()
        {
            return Err(PlayerError::NotReady);
        }
        self.w2_cache_correction_receipt = Some(W2SameCacheCorrectionReceipt::default());
        let outcome = self.verify_direct_seek(position_ms);
        let receipt = self
            .w2_cache_correction_receipt
            .take()
            .ok_or(PlayerError::NotReady)?;
        Ok((outcome, receipt))
    }

    #[cfg(test)]
    pub(crate) fn w2_verify_without_cache_correction_for_test(
        &mut self,
        position_ms: u64,
    ) -> Result<(), DirectError> {
        // Exact historical control, unavailable in shipping builds.
        assert!(!self.w2_disable_cache_correction_control);
        self.w2_disable_cache_correction_control = true;
        let outcome = self.verify_direct_seek(position_ms);
        self.w2_disable_cache_correction_control = false;
        outcome
    }

    #[cfg(test)]
    fn record_cache_correction_for_test(
        &mut self,
        update: impl FnOnce(&mut W2SameCacheCorrectionReceipt),
    ) {
        if let Some(receipt) = self.w2_cache_correction_receipt.as_mut() {
            update(receipt);
        }
    }

    fn try_hls_cache_correction(
        &mut self,
        handle: MpvHandle,
        fns: &MpvFns,
        sample: &hls_readback::Sample,
        current_frame: bool,
    ) {
        // Only after a genuine current PRESENT and typed restart/entry
        // sample failed strict settle. Do not publish the wrong frame.
        let Some(pending) = self.hls_frame.pending.as_ref() else {
            return;
        };
        let Some(probe) = pending.cache_correction.as_ref() else {
            return;
        };
        let Some(actual) = sample.position else {
            return;
        };
        let gate = HlsCacheCorrectionGate {
            considered: false,
            deadline_live: Instant::now() < probe.deadline,
            owner_current: probe.handle == handle && self.handle == Some(handle),
            source_current: self.direct.as_ref().is_some_and(|d| {
                Arc::ptr_eq(&d.source, &probe.source)
                    && d.source.is_hls()
                    && d.source.failure().is_none()
            }),
            epoch_current: self.hls_frame.epoch == probe.epoch,
            entry_current: self.hls_readback.entry == Some(probe.entry)
                && sample.entry == Some(probe.entry),
            frame_current: current_frame,
            lifecycle_current: self.hls_reopen.pending.is_none()
                && pending.ready_to_sample()
                && pending.target_ms() == probe.target,
            geometry_current: self.hls_geometry_verified,
            readback_current: !self.hls_readback.invalid,
        };
        if !gate.allows(sample, probe.target) {
            return;
        }

        self.submit_hls_cache_correction(handle, fns, actual, false);
    }

    // Called only after libmpv itself reports zero queued update bits.
    // A raw settled native clock and VO drop count only admit a corrective
    // command. They NEVER produce a frame, snapshot, typed proof or Ready.
    fn try_hls_lost_output_correction(&mut self, handle: MpvHandle, fns: &MpvFns) {
        use hls_readback::Purpose;
        let Some(ctx) = self.render_ctx else { return };
        let Some(pending) = self.hls_frame.pending.as_ref() else {
            return;
        };
        let Some(probe) = pending.cache_correction.as_ref() else {
            return;
        };
        let Some(baseline) = probe.drop_baseline else {
            return;
        };
        let gate = HlsCacheCorrectionGate {
            considered: false,
            deadline_live: Instant::now() < probe.deadline,
            owner_current: probe.handle == handle && self.handle == Some(handle),
            source_current: self.direct.as_ref().is_some_and(|d| {
                Arc::ptr_eq(&d.source, &probe.source)
                    && d.source.is_hls()
                    && d.source.failure().is_none()
            }),
            epoch_current: self.hls_frame.epoch == probe.epoch,
            entry_current: self.hls_readback.entry == Some(probe.entry),
            frame_current: self.frame_decoded || self.hls_readback.has_frame(),
            lifecycle_current: self.hls_reopen.pending.is_none()
                && pending.missing_current_render()
                && pending.target_ms() == probe.target,
            geometry_current: self.hls_geometry_verified,
            readback_current: !self.hls_readback.invalid,
        };
        if !(gate.deadline_live
            && gate.owner_current
            && gate.source_current
            && gate.epoch_current
            && gate.entry_current
            && !gate.frame_current
            && gate.lifecycle_current
            && gate.geometry_current
            && gate.readback_current
            && hls_frame::queue_empty(fns, ctx) == Some(true))
        {
            return;
        }
        if !probe.lost_eligibility_requested {
            // Only one eligibility batch can be considered on this original
            // token, even when the optional native property is unavailable.
            // A genuine frame that arrives during it still wins normally.
            let requested = self.hls_readback.request_lost_eligibility(handle, fns);
            if let Some(probe) = self
                .hls_frame
                .pending
                .as_mut()
                .and_then(|p| p.cache_correction.as_mut())
                .filter(|_| requested)
            {
                probe.lost_eligibility_requested = true;
            }
            return;
        }
        let Some(Ok((sample, current_batch))) =
            self.hls_readback.take(Purpose::LostOutputEligibility)
        else {
            return;
        };
        let raw_gate = HlsCacheCorrectionGate {
            entry_current: gate.entry_current && sample.entry == Some(probe.entry),
            deadline_live: Instant::now() < probe.deadline,
            ..gate
        };
        if !current_batch
            || !raw_gate.allows_lost(
                &sample,
                probe.target,
                Some(baseline),
                hls_frame::queue_empty(fns, ctx) == Some(true),
            )
        {
            return;
        }
        let Some(actual) = sample.position else {
            return;
        };
        self.submit_hls_cache_correction(handle, fns, actual, true);
    }

    fn submit_hls_cache_correction(
        &mut self,
        handle: MpvHandle,
        fns: &MpvFns,
        actual: u64,
        lost_output: bool,
    ) {
        // Irreversibly consume before the cache query. Never repeat on
        // missing/ambiguous ranges, a new output or expired deadline.
        let Some(probe) = self
            .hls_frame
            .pending
            .as_mut()
            .and_then(|p| p.cache_correction.take())
        else {
            return;
        };
        #[cfg(test)]
        {
            let epoch = self.hls_frame.epoch;
            self.record_cache_correction_for_test(|r| {
                r.considered = true;
                r.lost_output = lost_output;
                r.observed = Some(actual);
                r.before_epoch = Some(epoch);
                r.reason = "current output not drained";
            });
        }
        let Some(ctx) = self.render_ctx else { return };
        let output_drained = || {
            if lost_output {
                hls_frame::queue_empty(fns, ctx) == Some(true)
            } else {
                hls_frame::fresh_queued(fns, ctx) == Some(false)
            }
        };
        if !output_drained() {
            return;
        }
        // Only query AFTER actual paused output is consumed; this bounded
        // native range reader proves cache coverage, not readiness.
        let ranges = cache_seek::seekable_ranges(handle, fns);
        let within = cache_covers_hls_correction(ranges.as_deref(), actual, probe.target);
        #[cfg(test)]
        self.record_cache_correction_for_test(|r| {
            r.reason = "cache interval absent or ambiguous";
            r.ranges = ranges.clone();
        });
        if !within {
            return;
        }
        #[cfg(test)]
        self.record_cache_correction_for_test(|r| r.reason = "deadline or new native output");
        if Instant::now() >= probe.deadline || !output_drained() {
            return;
        }
        // A newer lifecycle or geometry event invalidates the sampled
        // evidence rather than becoming part of this corrective seek.
        self.hls_readback.retire(true);
        if !hls_frame::drain_before_cache_correction(handle, fns, &mut self.hls_readback) {
            self.hls_readback.invalid = true;
            #[cfg(test)]
            self.record_cache_correction_for_test(|r| r.reason = "new lifecycle during old drain");
            return;
        }
        // Any newly queued genuine frame wins over an optional missing-
        // output correction. Retiring the frame-less probe must not poison it.
        if lost_output && !output_drained() {
            return;
        }
        if Instant::now() >= probe.deadline
            || (!lost_output && !output_drained())
            || self.hls_readback.invalid
            || self.hls_readback.entry != Some(probe.entry)
            || self.handle != Some(probe.handle)
            || self.hls_frame.epoch != probe.epoch
            || !self.direct.as_ref().is_some_and(|d| {
                Arc::ptr_eq(&d.source, &probe.source) && d.source.failure().is_none()
            })
        {
            self.hls_readback.invalid = true;
            return;
        }
        if lost_output && !output_drained() {
            return;
        }
        // Original deadline, fresh epoch and NO new correction permit.
        self.hls_frame.begin_corrected(probe.target, probe.deadline);
        self.first_direct_frame = false;
        self.frame_decoded = false;
        let seconds = probe.target as f64 / 1000.0;
        let pos = CString::new(format!("{seconds:.3}")).expect("finite numeric seek");
        let args = [
            c"seek".as_ptr(),
            pos.as_ptr(),
            c"absolute+exact".as_ptr(),
            ptr::null(),
        ];
        if Instant::now() >= probe.deadline {
            self.hls_readback.invalid = true;
            return;
        }
        let code = unsafe { (fns.mpv_command)(handle, args.as_ptr()) };
        if code < 0 {
            self.hls_readback.invalid = true;
        }
        #[cfg(test)]
        {
            let epoch = self.hls_frame.epoch;
            self.record_cache_correction_for_test(|r| {
                r.after_epoch = Some(epoch);
                r.command_result = Some(code);
                r.reason = if code < 0 {
                    "native cache seek refused"
                } else {
                    "native cache seek submitted once"
                };
            });
            if code >= 0 {
                self.hls_cached_seeks += 1;
            }
            hls_frame::ring(hls_frame::Record::new(
                "same-cache-correction-issued",
                epoch,
                probe.target,
                actual,
                code as u64,
            ));
        }
    }

    #[cfg(test)]
    pub(crate) fn w2_terminal_no_queued_output_for_test(&self) -> bool {
        self.fns
            .zip(self.render_ctx)
            .and_then(|(fns, ctx)| hls_frame::critical_trace_flags(&fns, ctx))
            .is_some_and(|(mask, _)| mask & 1 == 0)
    }
    #[cfg(test)]
    pub(crate) fn w2_legacy_fractional_terminal_probe_for_test(&self) -> Option<String> {
        let flags = hls_frame::critical_trace_flags(&self.fns?, self.render_ctx?);
        // The test's own render loop is finished or the target genuinely
        // settled. Do not issue sync queries if new output is still queued.
        if flags.is_none_or(|(mask, _)| mask & 1 != 0) {
            return Some(format!("queued={flags:?}; no core queries"));
        }
        let props = [
            "time-pos",
            "video-pts",
            "audio-pts",
            "pause",
            "seeking",
            "frame-drop-count",
            "decoder-frame-drop-count",
            "vo-delayed-frame-count",
            "playlist/0/id",
            "stream-pos",
            "demuxer-cache-state/debug-low-level-seeks",
            "demuxer-cache-state/debug-byte-level-seeks",
        ]
        .map(|key| (key, self.property_text(key)));
        Some(format!(
            "queue={flags:?} props={props:?} ranges={:?} paths={:?} phase={:?}",
            self.hls_cache_ranges_for_test(),
            self.hls_seek_paths_for_test(),
            self.w2_frame_phase_for_test()
        ))
    }

    fn hls_exact_current_paused(&self, position_ms: u64) -> bool {
        self.direct
            .as_ref()
            .is_some_and(|d| d.source.is_hls() && d.source.failure().is_none())
            && self.native_frame_proven()
            && self.handle.zip(self.fns).is_some_and(|(h, f)| {
                (unsafe { mpv_get_flag(h, &f, "pause") }) == Some(true)
                    && unsafe { mpv_get_flag(h, &f, "eof-reached") } != Some(true)
                    && hls_frame::clock_ms(h, &f) == Some(position_ms)
            })
    }

    /// Confirm a saved/recovery position against the live seekable decoder
    /// before publishing a room at that time. Keeps the preview frame too.
    pub fn verify_direct_seek(&mut self, position_ms: u64) -> Result<(), DirectError> {
        if self.hls_exact_current_paused(position_ms) {
            // Explicit already-current no-op, not a fresh seek or frame.
            self.first_direct_frame = true;
            return Ok(());
        }
        self.first_direct_frame = false;
        if let Some(error) = self
            .direct
            .as_ref()
            .filter(|d| d.source.is_hls())
            .and_then(|d| d.source.failure())
        {
            return Err(error);
        }
        #[cfg(test)]
        let began = Instant::now();
        #[cfg(test)]
        w2_seek_diagnostic::state(self, position_ms, 0, false, "before");
        self.seek(position_ms).map_err(|_failure| {
            #[cfg(test)]
            hls_frame::trace(|| {
                format!(
                    "seek admission refused target={position_ms} error={_failure:?} epoch={}",
                    self.hls_frame.epoch
                )
            });
            self.direct
                .as_ref()
                .filter(|d| d.source.is_hls())
                .and_then(|d| d.source.failure())
                .unwrap_or(DirectError::NotSeekable)
        })?;
        if let Some(pending) = self.hls_reopen.pending.as_mut() {
            pending.play_when_ready = false;
        }
        let deadline = Instant::now() + hls_frame::SEEK_LIMIT;
        let mut frame_seen = false;
        #[cfg(test)]
        let mut trace_next = 0;
        while Instant::now() < deadline {
            if let Some(error) = self
                .direct
                .as_ref()
                .and_then(|direct| direct.source.failure())
            {
                return Err(error);
            }
            frame_seen |= self.render_next_frame().is_some();
            let hls = self.direct.as_ref().is_some_and(|d| d.source.is_hls());
            let snapshot = if hls && self.native_frame_proven() {
                self.snapshot.clone()
            } else {
                self.snapshot()
            };
            #[cfg(test)]
            if w2_seek_diagnostic::enabled() && began.elapsed().as_millis() >= trace_next {
                w2_seek_diagnostic::state(
                    self,
                    position_ms,
                    began.elapsed().as_millis(),
                    frame_seen,
                    "waiting",
                );
                trace_next = began.elapsed().as_millis() + 250;
            }
            #[cfg(test)]
            if hls_frame::trace_enabled() && began.elapsed().as_millis() >= trace_next {
                hls_frame::trace(|| {
                    format!("wait target={position_ms} elapsed={} frameSeen={frame_seen} epoch={} snapshot={:?}/{} geometryVerified={} pending={}",began.elapsed().as_millis(),self.hls_frame.epoch,snapshot.state,snapshot.position_ms,self.hls_geometry_verified,self.hls_frame.pending.is_some())
                });
                trace_next = began.elapsed().as_millis() + 250;
            }
            let observed = if self.direct.as_ref().is_some_and(|d| d.source.is_hls()) {
                if !frame_seen || !self.native_frame_proven() {
                    std::thread::sleep(Duration::from_millis(15));
                    continue;
                }
                self.hls_readback.last.and_then(|sample| sample.position)
            } else {
                Some(snapshot.position_ms)
            };
            if frame_seen
                && (!self.direct.as_ref().is_some_and(|d| d.source.is_hls())
                    || self.native_frame_proven())
                && snapshot.state != PlayerState::Seeking
                && observed.is_some_and(|actual| actual.abs_diff(position_ms) <= 150)
            {
                #[cfg(test)]
                w2_seek_diagnostic::state(
                    self,
                    position_ms,
                    began.elapsed().as_millis(),
                    frame_seen,
                    "observed",
                );
                #[cfg(test)]
                hls_frame::trace(|| {
                    format!(
                        "verified target={position_ms} observed={observed:?} epoch={} elapsed={}",
                        self.hls_frame.epoch,
                        began.elapsed().as_millis()
                    )
                });
                if !hls || self.hls_readback.last.and_then(|s| s.paused) != Some(true) {
                    self.pause().map_err(|_| DirectError::NotSeekable)?;
                }
                #[cfg(test)]
                hls_frame::trace(|| {
                    format!("settled actual paused target={position_ms} epoch={} observed={observed:?} nativeDrops={:?} rawPause={:?} rawSeeking={:?} nativeFrameType={:?}",self.hls_frame.epoch,self.property_text("frame-drop-count"),self.property_text("pause"),self.property_text("seeking"),self.property_text("video-frame-info/picture-type"))
                });
                self.first_direct_frame = true;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        #[cfg(test)]
        w2_seek_diagnostic::state(
            self,
            position_ms,
            began.elapsed().as_millis(),
            frame_seen,
            "timeout",
        );
        #[cfg(test)]
        if hls_frame::ring_enabled() {
            hls_frame::ring(hls_frame::Record::new(
                "terminal-seek-timeout-epoch-target-frame-seen",
                self.hls_frame.epoch,
                position_ms,
                frame_seen as u64,
                0,
            ));
            if let Some((handle, fns)) = self.handle.zip(self.fns) {
                // Diagnostic only after the original timeout. Never query a
                // live outstanding frame just to record terminal state.
                if self
                    .render_ctx
                    .and_then(|ctx| hls_frame::critical_trace_flags(&fns, ctx))
                    .is_some_and(|(mask, _)| mask & 1 == 0)
                {
                    let sample = hls_readback::Sample {
                        position: hls_frame::clock_ms(handle, &fns),
                        seeking: unsafe { mpv_get_flag(handle, &fns, "seeking") },
                        paused: unsafe { mpv_get_flag(handle, &fns, "pause") },
                        ..Default::default()
                    };
                    let drops = self
                        .property_text("frame-drop-count")
                        .and_then(|v| v.parse::<u64>().ok())
                        .unwrap_or(u64::MAX);
                    hls_frame::ring(
                        hls_frame::Record::new(
                            "terminal-actual-native-clock-and-drops",
                            drops,
                            0,
                            0,
                            0,
                        )
                        .sample(sample),
                    );
                }
            }
        }
        #[cfg(test)]
        hls_frame::trace(|| {
            format!("timeout target={position_ms} epoch={} frameSeen={frame_seen} nativeClock={:?} seeking={:?} seekable={:?} pending={}",self.hls_frame.epoch,self.property_text("time-pos"),self.property_text("seeking"),self.property_text("seekable"),self.hls_frame.pending.is_some())
        });
        Err(DirectError::NotSeekable)
    }

    fn open_mpv_library() -> Result<libloading::Library, PlayerError> {
        let candidates = super::candidate_libmpv_paths();
        for candidate in &candidates {
            if let Ok(lib) = unsafe { libloading::Library::new(candidate) } {
                return Ok(lib);
            }
        }
        Err(PlayerError::LibMpvUnavailable)
    }

    fn ensure_ready(&self) -> Result<(MpvHandle, MpvFns), PlayerError> {
        match (self.handle, self.fns) {
            (Some(h), Some(fns)) => Ok((h, fns)),
            _ => Err(PlayerError::LibMpvUnavailable),
        }
    }

    fn queue_current_media(&mut self) -> Result<(), PlayerError> {
        self.frame_decoded = false;
        let hls = self.direct.as_ref().is_some_and(|d| d.source.is_hls());
        if hls {
            self.hls_frame.retire();
            self.hls_readback.load();
            self.hls_geometry_verified = false;
            self.prepare_hls_output_geometry()?;
        }
        let (handle, fns) = self.ensure_ready()?;
        let c_path = if self.direct.is_some() {
            DIRECT_RESOURCE.to_owned()
        } else {
            let local_path = self.loaded_path.as_ref().ok_or(PlayerError::NotReady)?;
            let path_str = local_path.to_str().ok_or_else(|| PlayerError::LoadFailed {
                reason: "path contains invalid UTF-8".to_string(),
            })?;
            CString::new(path_str).map_err(|_| PlayerError::LoadFailed {
                reason: "path contains null byte".to_string(),
            })?
        };
        // A remembered position set before a reload must be applied by mpv
        // itself (`start` option): a separate `seek` command races the demuxer
        // while the file is still loading, and ranged/network sources fail it.
        if self.snapshot.position_ms > 0 {
            let start_name = CString::new("start").unwrap();
            let start_value =
                CString::new(format!("{:.3}", self.snapshot.position_ms as f64 / 1_000.0)).unwrap();
            unsafe {
                (fns.mpv_set_property_string)(handle, start_name.as_ptr(), start_value.as_ptr());
            }
        }
        let pause_true: i32 = 1;
        let pause_name = CString::new("pause").unwrap();
        unsafe {
            mpv_result(
                (fns.mpv_set_property)(
                    handle,
                    pause_name.as_ptr(),
                    MPV_FORMAT_FLAG,
                    &pause_true as *const i32 as *const c_void,
                ),
                &fns,
                "failed to prepare media paused",
            )?;
        }
        let loadfile_cmd = CString::new("loadfile").unwrap();
        let replace_arg = CString::new("replace").unwrap();
        let args = [
            loadfile_cmd.as_ptr(),
            c_path.as_ptr(),
            replace_arg.as_ptr(),
            ptr::null(),
        ];
        let result = unsafe { (fns.mpv_command)(handle, args.as_ptr()) };
        if result != MPV_ERROR_SUCCESS {
            let err_str = unsafe { (fns.mpv_error_string)(result) };
            let reason = if err_str.is_null() {
                "loadfile failed".to_string()
            } else {
                unsafe { CStr::from_ptr(err_str).to_string_lossy().into_owned() }
            };
            return Err(PlayerError::LoadFailed { reason });
        }
        Ok(())
    }

    fn load_current_media(&mut self) -> Result<(), PlayerError> {
        self.queue_current_media()?;
        if self.direct.as_ref().is_some_and(|d| d.source.is_hls()) {
            // The HLS preroll/render worker handles native load events and
            // actual output without waiting on the core while VO is queued.
            return Ok(());
        }
        let (handle, fns) = self.ensure_ready()?;
        for _ in 0..10 {
            unsafe { (fns.mpv_wait_event)(handle, 0.1) };
        }
        if let Some(duration) = unsafe { mpv_get_double(handle, &fns, "duration") } {
            self.snapshot.duration_ms = Some((duration * 1000.0) as u64);
        }
        if let Some(w) = unsafe { mpv_get_int64(handle, &fns, "video-params/w") } {
            if let Some(h) = unsafe { mpv_get_int64(handle, &fns, "video-params/h") } {
                self.render_w = w as usize;
                self.render_h = h as usize;
            }
        }
        Ok(())
    }

    /// Set the bounded HLS software target from the admitted single-track
    /// init, before native load/frame queueing. The renderer is never asked
    /// to write beyond this buffer; actual native dimensions must agree
    /// before a fresh frame can become readiness evidence.
    fn prepare_hls_output_geometry(&mut self) -> Result<(), PlayerError> {
        let (w, h) = self
            .direct
            .as_ref()
            .and_then(|d| d.source.hls_render_dimensions())
            .ok_or(PlayerError::NotReady)?;
        if !(1..=3840).contains(&w) || !(1..=2160).contains(&h) {
            return Err(PlayerError::NotReady);
        }
        self.render_w = w.max(16);
        self.render_h = h.max(16);
        self.render_stride = (self.render_w * 4).div_ceil(64) * 64;
        self.render_buf
            .resize(self.render_stride * self.render_h, 0);
        Ok(())
    }

    /// Only after genuinely current software output (or previously retained
    /// output now awaiting a metadata recheck), verify native geometry. No
    /// ordinary core property is queried between update and rendering.
    fn verify_hls_output_geometry(&mut self, sample: &hls_readback::Sample) -> bool {
        if self.hls_geometry_verified {
            return true;
        }
        let Some(source) = self
            .direct
            .as_ref()
            .filter(|d| d.source.is_hls())
            .map(|d| d.source.clone())
        else {
            return false;
        };
        let Some(expected) = source.hls_render_dimensions() else {
            return false;
        };
        let Some((w, h)) = sample.width.zip(sample.height) else {
            return false;
        };
        if (w, h) != (expected.0 as i64, expected.1 as i64) {
            source.reject_hls_geometry();
            self.frame_decoded = false;
            self.first_direct_frame = false;
            self.hls_frame.retire();
            self.hls_reopen.retire();
            self.hls_readback.retire(true);
            self.hls_readback.invalid = true;
            self.snapshot.state = PlayerState::Error;
            self.snapshot.error_message = Some(
                source
                    .failure()
                    .unwrap_or(DirectError::HlsGeometry)
                    .to_string(),
            );
            // Stop only this failed owner's native decoder, without
            // blocking while the incompatible picture may be queued.
            let args = [c"stop".as_ptr(), ptr::null()];
            let _queued = self.handle.zip(self.fns).is_some_and(|(handle, fns)| {
                fns.mpv_command_async.is_some_and(|stop| {
                    (unsafe { stop(handle, hls_readback::STOP_REQUEST, args.as_ptr()) }) >= 0
                })
            });
            let terminal = self.snapshot.clone();
            // Destroy the exact failed owner even if the asynchronous stop
            // reply cannot be observed; no incompatible playback can remain.
            self.close();
            self.snapshot = terminal;
            return false;
        }
        self.hls_geometry_verified = true;
        true
    }

    fn hls_source_metadata(&mut self, sample: &hls_readback::Sample, initial: bool) -> bool {
        let Some(source) = self
            .direct
            .as_ref()
            .filter(|d| d.source.is_hls())
            .map(|d| d.source.clone())
        else {
            return false;
        };
        let valid = sample.owned_path == Some(true)
            && sample.seekable == Some(true)
            && sample.duration.is_some_and(|v| source.timeline_matches(v))
            && sample.entry.is_some_and(|id| {
                Some(id)
                    == if initial {
                        self.hls_readback.loading_entry
                    } else {
                        self.hls_readback.entry
                    }
            });
        valid && self.verify_hls_output_geometry(sample)
    }

    fn pump_hls_events(&mut self, handle: MpvHandle, fns: &MpvFns, first: MpvEvent) {
        let mut event = first;
        for i in 0..64 {
            let kind = unsafe { hls_frame::event_kind(event) };
            self.hls_readback.consume(event);
            #[cfg(test)]
            unsafe {
                w2_seek_diagnostic::record_one(event);
            }
            let Some(kind) = kind else { break };
            #[cfg(test)]
            if matches!(kind, 3 | 6 | 7 | 8 | 17 | 20 | 21 | 24) {
                hls_frame::ring(hls_frame::Record::new(
                    "native-event-epoch-kind",
                    self.hls_frame.epoch,
                    kind as u64,
                    0,
                    0,
                ));
            }
            if kind == 0 {
                break;
            }
            if let Some(pending) = self.hls_reopen.pending.as_mut() {
                if kind == 6 || kind == 20 {
                    self.hls_readback.retire(true);
                }
                unsafe {
                    hls_reopen::observe(pending, event);
                }
            } else if let Some(pending) = self.hls_frame.pending.as_mut() {
                if matches!(kind, 6 | 7 | 20) {
                    self.hls_readback.retire(true);
                }
                pending.observe(kind);
            } else {
                match kind {
                    6 => {
                        self.hls_readback.load();
                        self.hls_readback.loading_entry = hls_readback::start_entry(event);
                        self.hls_geometry_verified = false;
                        self.frame_decoded = false;
                    }
                    8 => self.hls_readback.loaded = true,
                    21 => self.hls_readback.restarted = true,
                    20 => {
                        self.hls_readback.retire(true);
                        self.hls_readback.restarted = false;
                        self.frame_decoded = false;
                    }
                    7 if !self.frame_decoded => self.hls_readback.invalid = true,
                    _ => {}
                }
            }
            if kind == 17 {
                if let Some(pending) = self.hls_frame.pending.as_mut() {
                    pending.invalidate_sample();
                }
                self.hls_geometry_verified = false;
                let needs_new = self.frame_decoded
                    && self.hls_frame.pending.is_none()
                    && self.hls_reopen.pending.is_none();
                self.hls_readback.retire(needs_new);
                self.frame_decoded = false;
            }
            if kind == 24 {
                self.hls_readback.invalid = true;
                self.frame_decoded = false;
                self.hls_geometry_verified = false;
            }
            if i < 63 {
                event = unsafe { (fns.mpv_wait_event)(handle, 0.0) };
            }
        }
        self.hls_readback.drain_retired();
    }

    // Collect only genuine latest current software output. The actual
    // native clock, dimensions and state arrive by independently typed
    // replies after the matching native restart, never as a blocking query.
    fn note_hls_render(&mut self) {
        if self.hls_readback.invalid {
            return;
        }
        let current = if let Some(pending) = self.hls_reopen.pending.as_mut() {
            if pending.active() && !pending.failed() {
                pending.rendered();
                true
            } else {
                false
            }
        } else if let Some(pending) = self.hls_frame.pending.as_mut() {
            if pending.started && !pending.invalid {
                pending.rendered();
                true
            } else {
                false
            }
        } else {
            !self.frame_decoded && self.hls_readback.loading_entry.is_some()
        };
        if current {
            self.hls_readback.frame();
        }
    }

    fn qualify_hls_render(&mut self, handle: MpvHandle, fns: &MpvFns) -> bool {
        use hls_readback::Purpose;
        // Native may queue another fresh PRESENT just after the previous
        // software render. Drain it before qualifying any retained sample.
        if self
            .render_ctx
            .and_then(|ctx| hls_frame::fresh_queued(fns, ctx))
            != Some(false)
        {
            return false;
        }
        if self
            .hls_reopen
            .pending
            .as_ref()
            .is_some_and(hls_reopen::Pending::failed)
        {
            hls_reopen::settle(self, None);
            return false;
        }
        if self.hls_readback.invalid || !self.hls_readback.has_frame() {
            return false;
        }
        let purpose = if let Some(pending) = self.hls_reopen.pending.as_ref() {
            if !pending.ready_to_sample() {
                return false;
            }
            Purpose::Reopen
        } else if let Some(pending) = self.hls_frame.pending.as_ref() {
            if !pending.ready_to_sample() {
                return false;
            }
            Purpose::Seek
        } else {
            if self.frame_decoded || !self.hls_readback.loaded || !self.hls_readback.restarted {
                return false;
            }
            if self.hls_readback.entry.is_none() {
                Purpose::Initial
            } else {
                Purpose::Reconfigure
            }
        };
        if let Some(result) = self.hls_readback.take(purpose) {
            let Ok((sample, current_frame)) = result else {
                return false;
            };
            if sample.seeking != Some(false) || sample.paused.is_none() {
                self.hls_readback.retry_current(purpose);
                return false;
            }
            match purpose {
                Purpose::Seek => {
                    if !current_frame {
                        // Previous real current-generation output may have
                        // supplied a genuinely near playing clock; retain
                        // only as an earlier observation, never readiness.
                        if self.hls_geometry_verified && sample.entry == self.hls_readback.entry {
                            if let Some(pending) = self.hls_frame.pending.as_mut() {
                                pending.settled(&sample, false);
                            }
                        }
                        return false;
                    }
                    if sample.entry != self.hls_readback.entry
                        || !self.verify_hls_output_geometry(&sample)
                    {
                        self.hls_readback.invalid = true;
                        return false;
                    }
                    if !self
                        .hls_frame
                        .pending
                        .as_mut()
                        .is_some_and(|v| v.settled(&sample, true))
                    {
                        self.try_hls_cache_correction(handle, fns, &sample, current_frame);
                        return false;
                    }
                    self.hls_frame.pending = None;
                }
                Purpose::Reopen => {
                    if !self
                        .hls_reopen
                        .pending
                        .as_ref()
                        .is_some_and(|pending| pending.accepts_entry(sample.entry))
                    {
                        return hls_reopen::settle(self, Some(&sample));
                    }
                    if !self.verify_hls_output_geometry(&sample) {
                        return false;
                    }
                    return hls_reopen::settle(self, Some(&sample));
                }
                Purpose::Initial | Purpose::Reconfigure => {
                    if !self.hls_source_metadata(&sample, purpose == Purpose::Initial) {
                        self.hls_readback.invalid = true;
                        return false;
                    }
                    self.snapshot.duration_ms = sample.duration;
                }
                Purpose::Preload | Purpose::LostOutputEligibility => return false,
            }
            let Some(pos) = sample.position else {
                return false;
            };
            self.snapshot.position_ms = pos;
            self.snapshot.state = if sample.paused == Some(true) {
                PlayerState::Paused
            } else {
                PlayerState::Playing
            };
            self.hls_readback.confirm(sample);
            self.frame_decoded = true;
            return true;
        }
        self.hls_readback
            .request(handle, fns, purpose, !self.hls_geometry_verified);
        false
    }

    fn current_hls_frame(&self) -> Option<(usize, Vec<u8>, usize, usize, usize)> {
        (self.native_frame_proven() && !self.render_buf.is_empty()).then(|| {
            (
                self.surface_handle.unwrap_or(0),
                self.render_buf.clone(),
                self.render_w,
                self.render_h,
                self.render_stride,
            )
        })
    }

    /// Size the software render buffer from the *live* video parameters.
    ///
    /// This used to run only when the buffer was empty, so a resolution change
    /// (or the first parameters arriving after a file open) left a buffer that
    /// no longer matched `video-params`. Reading it every frame costs two
    /// property lookups and keeps the buffer the same size the renderer is told
    /// to write.
    fn ensure_render_buf(&mut self, handle: MpvHandle, fns: &MpvFns) {
        unsafe {
            let w = mpv_get_int64(handle, fns, "video-params/w").unwrap_or(self.render_w as i64);
            let h = mpv_get_int64(handle, fns, "video-params/h").unwrap_or(self.render_h as i64);
            let w = w.max(16) as usize;
            let h = h.max(16) as usize;
            let stride = (w * 4).div_ceil(64) * 64;
            if w != self.render_w || h != self.render_h || stride * h != self.render_buf.len() {
                self.render_w = w;
                self.render_h = h;
                self.render_stride = stride;
                self.render_buf.resize(stride * h, 0);
            }
        }
    }

    /// Read one libmpv property as text.
    ///
    /// Diagnostics and the real-player tests use this to confirm that a value
    /// actually reached libmpv instead of only being built into a map.
    pub fn property_text(&self, name: &str) -> Option<String> {
        let (Some(handle), Some(fns)) = (self.handle, self.fns) else {
            return None;
        };
        unsafe { mpv_get_string(handle, &fns, name) }
    }
}

impl Default for MpvPlayer {
    fn default() -> Self {
        Self::new()
    }
}

unsafe impl Send for MpvPlayer {}
unsafe impl Sync for MpvPlayer {}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        if let Some(ctx) = self.render_ctx.take() {
            if let Some(fns) = &self.fns {
                unsafe { (fns.mpv_render_context_free)(ctx) };
            }
        }
        if let (Some(handle), Some(fns)) = (self.handle.take(), self.fns.take()) {
            unsafe { (fns.mpv_terminate_destroy)(handle) };
        }
    }
}

impl LocalPlayer for MpvPlayer {
    fn prepare_native_decoder(&mut self, cancel: &AtomicBool) -> Result<(), PlayerError> {
        if self.loaded_path.is_none() {
            return Err(PlayerError::NotReady);
        }
        if cancel.load(Ordering::Acquire) {
            return Err(PlayerError::NotReady);
        }
        let remembered = self.snapshot().position_ms;
        let was_headless = self.handle.is_none();
        let result = (|| {
            if was_headless {
                // Exactly the same software context Cinema later adopts;
                // no native window, no second video or audio authority.
                let (handle, fns, render) = Self::load_library(0)?;
                self.handle = Some(handle);
                #[cfg(any(test, debug_assertions))]
                {
                    self.decoder_generation += 1;
                }
                self.fns = Some(fns);
                self.render_ctx = Some(render);
                self.unavailable = false;
                self.snapshot.error_message = None;
                self.load_current_media()?;
            }
            let deadline = Instant::now() + Duration::from_secs(7);
            let mut seeked = false;
            let mut rendered = self.frame_decoded;
            while Instant::now() < deadline && !cancel.load(Ordering::Acquire) {
                let snap = self.snapshot();
                rendered |= self.render_next_frame().is_some();
                if rendered
                    && self.video_height().is_some()
                    && snap.duration_ms.is_some_and(|duration| duration > 0)
                    && snap.position_ms.abs_diff(remembered) <= 150
                    && matches!(snap.state, PlayerState::Ready | PlayerState::Paused)
                {
                    self.snapshot.duration_ms = snap.duration_ms;
                    self.snapshot.position_ms = snap.position_ms;
                    self.snapshot.state = PlayerState::Paused;
                    self.first_direct_frame = true; // retained software frame for attach
                    return Ok(());
                }
                if !seeked
                    && snap.duration_ms.is_some()
                    && self.video_height().is_some()
                    && !rendered
                {
                    // The paused decoder may require one accurate frame
                    // request, particularly after resuming at a nonzero time.
                    self.seek(remembered)?;
                    seeked = true;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(PlayerError::NotReady)
        })();
        if result.is_err() && was_headless {
            self.detach_native_surface();
            self.snapshot.position_ms = remembered;
            self.snapshot.state = PlayerState::Ready;
        }
        result
    }

    fn native_frame_proven(&self) -> bool {
        let proven =
            self.handle.is_some() && self.frame_decoded && self.hls_reopen.pending.is_none();
        if self.direct.as_ref().is_some_and(|d| d.source.is_hls()) {
            proven
                && self.hls_geometry_verified
                && self
                    .direct
                    .as_ref()
                    .is_some_and(|d| d.source.failure().is_none())
                && self.hls_frame.pending.is_none()
                && !self.hls_readback.invalid
                && self
                    .hls_readback
                    .last
                    .as_ref()
                    .is_some_and(|s| s.seeking == Some(false))
        } else {
            proven
        }
    }

    fn native_frame_epoch(&self) -> u64 {
        self.hls_frame.epoch
    }

    fn native_presentation_epoch(&self) -> u64 {
        self.hls_reopen.epoch
    }

    #[cfg(test)]
    fn w2_set_synthetic_frame_trace_label(&mut self, label: &'static str) {
        self.hls_frame.trace_label = label;
    }
    #[cfg(test)]
    fn w2_frame_phase_for_test(&self) -> Option<String> {
        Some(format!(
            "owner={} epoch={} geometry={} frameDecoded={} reopenPending={} ordinaryPending={:?}",
            self.hls_frame.trace_label,
            self.hls_frame.epoch,
            self.hls_geometry_verified,
            self.frame_decoded,
            self.hls_reopen.pending.is_some(),
            self.hls_frame
                .pending
                .as_ref()
                .map(hls_frame::Pending::trace_phase)
        ))
    }
    #[cfg(test)]
    fn w2_terminal_frame_probe_for_test(&self) -> Option<String> {
        let (handle, fns) = self.handle.zip(self.fns)?;
        let flags = hls_frame::critical_trace_flags(&fns, self.render_ctx?);
        // Only a terminal fixture after its own render worker is stopped.
        // If output is queued, do not issue ordinary core probes at all.
        if flags.is_none_or(|(mask, _)| mask & 1 != 0) {
            return Some(format!(
                "owner={} queued={flags:?}; no core queries",
                self.hls_frame.trace_label
            ));
        }
        Some(format!(
            "owner={} terminalQueue={flags:?} dropCount={:?} rawClock={:?} pause={:?} seeking={:?}",
            self.hls_frame.trace_label,
            self.property_text("frame-drop-count"),
            hls_frame::clock_ms(handle, &fns),
            self.property_text("pause"),
            self.property_text("seeking")
        ))
    }

    fn release_surface_preserving_decoder(&mut self) {
        self.surface_handle = None;
        self.first_direct_frame = self.frame_decoded && !self.render_buf.is_empty();
    }

    #[cfg(any(test, debug_assertions))]
    fn native_decoder_generation_for_test(&self) -> Option<u64> {
        self.handle.map(|_| self.decoder_generation)
    }

    fn set_remembered_position(&mut self, position_ms: u64) {
        self.snapshot.position_ms = position_ms;
    }

    fn open(&mut self, path: &Path) -> Result<(), PlayerError> {
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        if self.direct.is_some() {
            // Destroy the core before releasing its registered userdata.
            self.close();
        }
        if !is_streaming_media_source(path) && !path.exists() {
            return Err(PlayerError::MissingMedia {
                path: path.display().to_string(),
            });
        }
        self.loaded_path = Some(path.to_path_buf());
        self.snapshot.state = PlayerState::Ready;
        self.snapshot.error_message = None;
        if self.handle.is_some() {
            self.load_current_media()?;
        }
        Ok(())
    }

    fn play(&mut self) -> Result<(), PlayerError> {
        #[cfg(all(test, target_os = "macos"))]
        {
            self.w2_play_calls += 1;
        }
        // Explicit new play intent retires any unused paused-seek permit.
        self.hls_frame.cancel_cache_correction();
        if let Some(result) = hls_reopen::defer_intent(self, true) {
            return result;
        }
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        if self.handle.is_none() && self.loaded_path.is_some() {
            // Simulation window before the native surface attaches: libmpv
            // has not been loaded yet, so no real decode can start here.
            // Real production playback always attaches the surface first
            // (which loads libmpv and opens the media); the play protocol
            // gates on attach failure through the player error state.
            self.snapshot.state = PlayerState::Playing;
            return Ok(());
        }
        let (handle, fns) = self.ensure_ready()?;
        let pause_false: i32 = 0;
        let pause_name = CString::new("pause").unwrap();
        unsafe {
            mpv_result(
                (fns.mpv_set_property)(
                    handle,
                    pause_name.as_ptr(),
                    MPV_FORMAT_FLAG,
                    &pause_false as *const i32 as *const c_void,
                ),
                &fns,
                "failed to start playback",
            )?;
        }
        self.snapshot.state = PlayerState::Playing;
        Ok(())
    }

    fn pause(&mut self) -> Result<(), PlayerError> {
        if let Some(result) = hls_reopen::defer_intent(self, false) {
            return result;
        }
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        if self.handle.is_none() && self.loaded_path.is_some() {
            self.snapshot.state = PlayerState::Paused;
            return Ok(());
        }
        let (handle, fns) = self.ensure_ready()?;
        let pause_true: i32 = 1;
        let pause_name = CString::new("pause").unwrap();
        unsafe {
            mpv_result(
                (fns.mpv_set_property)(
                    handle,
                    pause_name.as_ptr(),
                    MPV_FORMAT_FLAG,
                    &pause_true as *const i32 as *const c_void,
                ),
                &fns,
                "failed to pause playback",
            )?;
        }
        self.snapshot.state = PlayerState::Paused;
        Ok(())
    }

    fn seek(&mut self, position_ms: u64) -> Result<(), PlayerError> {
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        if self.handle.is_none() && self.loaded_path.is_some() {
            self.snapshot.position_ms = position_ms;
            return Ok(());
        }
        let (handle, fns) = self.ensure_ready()?;
        let seek_cmd = CString::new("seek").unwrap();
        let position_seconds = position_ms as f64 / 1_000.0;
        let hls = self.direct.as_ref().is_some_and(|d| d.source.is_hls());
        let mut correction = None;
        if hls {
            if self
                .direct
                .as_ref()
                .is_some_and(|d| d.source.failure().is_some())
            {
                return Err(PlayerError::NotReady);
            }
            if self.hls_exact_current_paused(position_ms) {
                return Ok(());
            }
            // A newer seek during a same-owner native file replacement
            // owns the only remaining target; do not address the old demux.
            if self.hls_reopen.pending.is_some() {
                self.hls_frame.retire();
                return hls_reopen::begin(self, position_ms);
            }
            let current_was_proven = self.native_frame_proven();
            let current = if current_was_proven {
                unsafe { mpv_get_double(handle, &fns, "time-pos") }
            } else {
                None
            };
            let ranges = if current_was_proven {
                cache_seek::seekable_ranges(handle, &fns)
            } else {
                None
            };
            let same = cache_seek::contiguous(ranges.as_deref(), current, position_seconds);
            // Only the pinned MOV demuxer's final-fragment revisit across a
            // discontinuity needs a fresh file-local demux. Initial tail
            // seek, other disjoint seeks, contiguous tail seeks and all
            // ordinary sources keep their existing path. History of an
            // observed or submitted tail is not a claim of native readiness.
            if let Some(tail) = self
                .direct
                .as_ref()
                .and_then(|d| d.source.hls_tail_start_seconds())
            {
                if current.is_some_and(|actual| actual.is_finite() && actual >= tail) {
                    self.hls_reopen.tail_seen = true;
                }
                if position_seconds >= tail {
                    let revisit = self.hls_reopen.tail_seen;
                    self.hls_reopen.tail_seen = true;
                    if revisit && !same {
                        self.hls_frame.retire();
                        return hls_reopen::begin(self, position_ms);
                    }
                }
            }
            #[cfg(test)]
            if std::env::var_os("MP_W2_READ_TRACE").is_some() {
                eprintln!("W2 owned HLS cached-range decision current={current:?} target={position_seconds} same={same} ranges={ranges:?}");
            }
            self.hls_readback.retire(true);
            let geometry_changed = hls_frame::drain_old(handle, &fns, &mut self.hls_readback)
                .ok_or(PlayerError::NotReady)?;
            if geometry_changed {
                self.hls_geometry_verified = false;
            }

            // Both cached and disjoint admitted actual seeks retire the old
            // rendered-frame epoch. The cache fast path remains a plain seek.
            let original_deadline = Instant::now() + hls_frame::SEEK_LIMIT;
            self.hls_frame.begin(position_ms);
            self.first_direct_frame = false;
            self.frame_decoded = false;
            // Exact same native file keeps its already verified static
            // geometry until actual VIDEO_RECONFIG, not every seek.
            if same {
                #[cfg(test)]
                {
                    self.hls_cached_seeks += 1;
                }
            } else {
                // Pinned mpv 0.41.0 drop-buffers synchronously resets its
                // disjoint audio/video/demux queues. Without this a cached
                // terminal-frame seek can leave the real reader fetching an
                // unrelated early range. Hold user pause intent unchanged.
                let pause = if current_was_proven {
                    Some(
                        unsafe { mpv_get_flag(handle, &fns, "pause") }
                            .ok_or(PlayerError::NotReady)?,
                    )
                } else {
                    None
                };
                // Only a proven paused original DISJOINT HLS seek may
                // own this permit. Same-cache, playing and reopen keep
                // their existing paths. An optional VO count is read only
                // before the existing reset and with absolutely no queued
                // native PRESENT; failure simply disables missing-frame repair.
                let admit_correction = pause == Some(true);
                #[cfg(test)]
                let admit_correction =
                    admit_correction && !self.w2_disable_cache_correction_control;
                let drop_baseline = if admit_correction {
                    self.render_ctx.and_then(|ctx| {
                        if hls_frame::queue_empty(&fns, ctx) != Some(true) {
                            return None;
                        }
                        let count = unsafe { mpv_get_int64(handle, &fns, "frame-drop-count") }
                            .and_then(|value| u64::try_from(value).ok());
                        if hls_frame::queue_empty(&fns, ctx) == Some(true) {
                            count
                        } else {
                            None
                        }
                    })
                } else {
                    None
                };
                let args = [c"drop-buffers".as_ptr(), ptr::null()];
                unsafe {
                    mpv_result(
                        (fns.mpv_command)(handle, args.as_ptr()),
                        &fns,
                        "failed to reset disjoint HLS seek buffers",
                    )?;
                }
                if pause.is_some_and(|v| unsafe { mpv_get_flag(handle, &fns, "pause") } != Some(v))
                {
                    return Err(PlayerError::NotReady);
                }
                #[cfg(test)]
                {
                    self.hls_fresh_seeks += 1;
                }
                if admit_correction {
                    if let (Some(direct), Some(entry)) =
                        (self.direct.as_ref(), self.hls_readback.entry)
                    {
                        correction = Some(HlsCacheCorrection {
                            source: direct.source.clone(),
                            handle,
                            entry,
                            epoch: self.hls_frame.epoch,
                            target: position_ms,
                            deadline: original_deadline,
                            drop_baseline,
                            lost_eligibility_requested: false,
                        });
                    }
                }
            }
            // Never replace the fallback position with a requested HLS time:
            // the post-seek native frame and time-pos must actually arrive.
            if current_was_proven {
                if let Some(actual) = current.filter(|v| v.is_finite() && *v >= 0.0) {
                    self.snapshot.position_ms = (actual * 1000.0) as u64;
                }
            }
        }
        let pos_str = CString::new(format!("{position_seconds:.3}")).unwrap();
        // A keyframe-only seek can be seconds away from the requested
        // distributed timeline. Native PlayPrepare must observe the target
        // frame, not merely the preceding keyframe.
        let absolute = c"absolute+exact";
        let args = [
            seek_cmd.as_ptr(),
            pos_str.as_ptr(),
            absolute.as_ptr(),
            ptr::null(),
        ];
        unsafe {
            mpv_result(
                (fns.mpv_command)(handle, args.as_ptr()),
                &fns,
                "failed to seek playback",
            )?;
        }
        // No permit on a refused original command.
        if let Some(correction) = correction {
            if Instant::now() < correction.deadline {
                if let Some(pending) = self.hls_frame.pending.as_mut() {
                    pending.cache_correction = Some(correction);
                }
            }
        }
        if !hls {
            self.snapshot.position_ms = position_ms;
        }
        Ok(())
    }

    fn set_volume(&mut self, volume: f32) -> Result<(), PlayerError> {
        let (handle, fns) = self.ensure_ready()?;
        let clamped_volume = volume.clamp(0.0, 1.0);
        let vol_value: f64 = (clamped_volume * 100.0) as f64;
        let vol_name = CString::new("volume").unwrap();
        unsafe {
            mpv_result(
                (fns.mpv_set_property)(
                    handle,
                    vol_name.as_ptr(),
                    MPV_FORMAT_DOUBLE,
                    &vol_value as *const f64 as *const c_void,
                ),
                &fns,
                "failed to set volume",
            )?;
        }
        self.snapshot.volume = clamped_volume;
        Ok(())
    }

    fn set_playback_rate(&mut self, rate: f32) -> Result<(), PlayerError> {
        let (handle, fns) = self.ensure_ready()?;
        let rate = rate.clamp(0.25, 4.0);
        let rate_value: f64 = rate as f64;
        let speed_name = CString::new("speed").unwrap();
        unsafe {
            mpv_result(
                (fns.mpv_set_property)(
                    handle,
                    speed_name.as_ptr(),
                    MPV_FORMAT_DOUBLE,
                    &rate_value as *const f64 as *const c_void,
                ),
                &fns,
                "failed to set rate",
            )?;
        }
        self.snapshot.playback_rate = rate;
        Ok(())
    }

    fn snapshot(&self) -> PlayerSnapshot {
        if let Some(pending) = hls_reopen::projected(self) {
            return pending;
        }
        let mut snap = self.snapshot.clone();
        if let Some(direct) = self.direct.as_ref().filter(|d| d.source.is_hls()) {
            if let Some(error) = direct.source.failure() {
                snap.state = PlayerState::Error;
                snap.error_message = Some(error.to_string());
                return snap;
            }
            if self.hls_frame.pending.is_some()
                || !self.frame_decoded
                || !self.hls_geometry_verified
                || self.hls_readback.invalid
            {
                // Raw time-pos may already be the commanded position, and
                // querying it can stall libmpv's VO until its new frame is
                // discarded. Keep the last real observed native position.
                snap.state = PlayerState::Seeking;
                snap.buffered_ahead_ms = Some(0);
                return snap;
            }
        }
        if let (Some(handle), Some(fns)) = (self.handle, &self.fns) {
            unsafe {
                if let Some(pos) = mpv_get_double(handle, fns, "time-pos") {
                    snap.position_ms = (pos * 1000.0) as u64;
                }
                if let Some(dur) = mpv_get_double(handle, fns, "duration") {
                    snap.duration_ms = Some((dur * 1000.0) as u64);
                }
                // AUD-03: end of file. `eof-reached` is mpv's own end-of-media
                // signal and the only reliable one — the last frame being held
                // (see `keep-open`) means position alone cannot distinguish
                // "finished" from "stalled". Report the terminal state and pin
                // the position to the duration so the clock reads the end
                // rather than stalling wherever the last poll happened to land.
                if mpv_get_flag(handle, fns, "eof-reached") == Some(true) {
                    snap.state = PlayerState::Completed;
                    if let Some(duration) = snap.duration_ms {
                        snap.position_ms = duration;
                    }
                }
                // This applies to every native decoder, including sparse
                // filesystem/range-server guests. A submitted seek is not a
                // frame observation and a cache stall is not actual playback.
                if snap.state != PlayerState::Completed {
                    if mpv_get_flag(handle, fns, "seeking") == Some(true) {
                        snap.state = PlayerState::Seeking;
                    } else if mpv_get_flag(handle, fns, "paused-for-cache") == Some(true)
                        && mpv_get_flag(handle, fns, "pause") != Some(true)
                    {
                        snap.state = PlayerState::Buffering;
                    }
                }
                // A freshly reopened player loads with mpv's own pause flag
                // set, but its snapshot still reports Ready. Read the flag so
                // callers (playback readiness, resume protocol) see the true
                // paused state instead of a permanently Ready player.
                if snap.state == PlayerState::Ready {
                    match mpv_get_flag(handle, fns, "pause") {
                        Some(true) => snap.state = PlayerState::Paused,
                        Some(false) => snap.state = PlayerState::Playing,
                        None => {}
                    }
                }
            }
        }
        if let Some(direct) = &self.direct {
            if let Some(error) = direct.source.failure() {
                snap.state = PlayerState::Error;
                snap.error_message = Some(error.to_string());
            } else if let (Some(handle), Some(fns)) = (self.handle, &self.fns) {
                unsafe {
                    snap.buffered_ahead_ms = mpv_get_double(handle, fns, "demuxer-cache-duration")
                        .filter(|duration| duration.is_finite() && *duration >= 0.0)
                        .map(|duration| (duration * 1000.0) as u64);
                }
                if direct.source.is_hls()
                    && !self.native_frame_proven()
                    && matches!(
                        snap.state,
                        PlayerState::Ready | PlayerState::Paused | PlayerState::Playing
                    )
                {
                    // The raw native clock may already equal the commanded
                    // cue while the actual current epoch has no shown frame.
                    snap.state = PlayerState::Seeking;
                }
            }
        }
        snap
    }

    fn duration(&self) -> Option<u64> {
        if self.direct.as_ref().is_some_and(|d| d.source.is_hls()) {
            return self.snapshot.duration_ms;
        }
        if let (Some(handle), Some(fns)) = (self.handle, &self.fns) {
            unsafe {
                if let Some(dur) = mpv_get_double(handle, fns, "duration") {
                    return Some((dur * 1000.0) as u64);
                }
            }
        }
        self.snapshot.duration_ms
    }

    fn video_height(&self) -> Option<u32> {
        if let Some(d) = self.direct.as_ref().filter(|d| d.source.is_hls()) {
            // The current native dimensions were genuinely read back
            // against the immutable init. Passive metrics must not block
            // the renderer with a synchronous query during a new seek.
            return (self.hls_geometry_verified
                && self.frame_decoded
                && self.hls_reopen.pending.is_none()
                && self.hls_frame.pending.is_none()
                && d.source.failure().is_none())
            .then(|| d.source.hls_render_dimensions().map(|(_, h)| h as u32))
            .flatten();
        }
        self.property_text("height")
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|height| *height > 0)
    }

    fn dropped_frames(&self) -> Option<u64> {
        if self.hls_reopen.pending.is_some()
            || self.hls_frame.pending.is_some()
            || (self.direct.as_ref().is_some_and(|d| d.source.is_hls())
                && !self.native_frame_proven())
        {
            return None;
        }
        self.property_text("frame-drop-count")
            .and_then(|value| value.trim().parse::<u64>().ok())
    }

    fn buffered_ahead_ms(&self) -> Option<u64> {
        if self.direct.is_some() {
            self.snapshot().buffered_ahead_ms
        } else {
            None
        }
    }
    fn error_message(&self) -> Option<String> {
        self.snapshot.error_message.clone()
    }

    fn close(&mut self) {
        self.hls_reopen.retire();
        self.hls_frame.retire();
        self.hls_readback = hls_readback::Readback::default();
        self.hls_geometry_verified = false;
        if let (Some(handle), Some(fns)) = (self.handle, &self.fns) {
            let stop_cmd = CString::new("stop").unwrap();
            let null_term = ptr::null();
            let args = [stop_cmd.as_ptr(), null_term];
            if !self
                .direct
                .as_ref()
                .is_some_and(|d| d.source.failure() == Some(DirectError::HlsGeometry))
            {
                unsafe {
                    (fns.mpv_command)(handle, args.as_ptr());
                }
            }
        }
        if let Some(ctx) = self.render_ctx.take() {
            if let Some(fns) = &self.fns {
                unsafe { (fns.mpv_render_context_free)(ctx) };
            }
        }
        if let (Some(handle), Some(fns)) = (self.handle.take(), self.fns.take()) {
            unsafe { (fns.mpv_terminate_destroy)(handle) };
        }
        self.loaded_path = None;
        self.direct = None;
        self.first_direct_frame = false;
        self.frame_decoded = false;
        self.snapshot = PlayerSnapshot::default();
        self.surface_handle = None;
        self.render_w = 640;
        self.render_h = 480;
    }

    /// Detach from the native surface while REMEMBERING the media (see the
    /// trait docs). The mpv/render contexts are destroyed so the surface's
    /// NSView can be released; `loaded_path` and the snapshot (position,
    /// paused/playing state) survive for a clean re-attach.
    fn detach_native_surface(&mut self) {
        // Cancel any file-local reopen with the destroyed native core and
        // preserve only the last actual observed position, never its target.
        if self.hls_reopen.pending.is_some() {
            if let Some(snap) = hls_reopen::projected(self) {
                self.snapshot.position_ms = snap.position_ms;
                self.snapshot.duration_ms = snap.duration_ms;
                self.snapshot.state = PlayerState::Paused;
            }
        }
        self.hls_reopen.retire();
        self.hls_frame.retire();
        self.hls_readback = hls_readback::Readback::default();
        self.hls_geometry_verified = false;
        if let (Some(handle), Some(fns)) = (self.handle, &self.fns) {
            let stop_cmd = CString::new("stop").unwrap();
            let null_term = ptr::null();
            let args = [stop_cmd.as_ptr(), null_term];
            unsafe {
                (fns.mpv_command)(handle, args.as_ptr());
            }
        }
        if let Some(ctx) = self.render_ctx.take() {
            if let Some(fns) = &self.fns {
                unsafe { (fns.mpv_render_context_free)(ctx) };
            }
        }
        if let (Some(handle), Some(fns)) = (self.handle.take(), self.fns.take()) {
            unsafe { (fns.mpv_terminate_destroy)(handle) };
        }
        self.surface_handle = None;
        self.first_direct_frame = false;
        self.frame_decoded = false;
        self.render_w = 640;
        self.render_h = 480;
        self.render_stride = 0;
        self.render_buf.clear();
        // loaded_path + snapshot intentionally survive.
    }

    fn attach_native_surface(&mut self, surface_handle: usize) -> Result<(), PlayerError> {
        if surface_handle == 0 {
            return Err(PlayerError::NativeSurfaceUnavailable {
                reason: "native surface handle is null".to_string(),
            });
        }
        if self.surface_handle == Some(surface_handle) && self.handle.is_some() {
            return Ok(());
        }
        if self.surface_handle.is_none() && self.handle.is_some() {
            // ReadyCheck/direct preparation already opened the exact
            // software context. Adopt the surface with no reload or second
            // timeline, including after a genuine offscreen Play commit.
            self.surface_handle = Some(surface_handle);
            return Ok(());
        }
        if self.handle.is_some() {
            // Move semantics: an attach to a NEW surface while mpv is live
            // (React StrictMode remount racing the unmount detach, or a
            // window rebuild) tears down the old contexts first and reattaches
            // — the media reloads at the remembered position. The previous
            // hard error here surfaced as a sticky "MP-MEDIA-003 playback
            // command failed" the moment Cinema was entered twice.
            self.detach_native_surface();
        }
        let desired = self.snapshot.clone();
        let direct_source = self
            .direct
            .as_ref()
            .map(|registration| registration.source.clone());
        let (handle, fns, render_ctx) =
            match Self::load_library_for_source(surface_handle, direct_source.as_deref(), None) {
                Ok(loaded) => loaded,
                Err(error) => {
                    self.unavailable = true;
                    self.snapshot.state = PlayerState::Error;
                    self.snapshot.error_message = Some(error.to_string());
                    return Err(error);
                }
            };
        self.handle = Some(handle);
        #[cfg(any(test, debug_assertions))]
        {
            self.decoder_generation += 1;
        }
        self.fns = Some(fns);
        self.surface_handle = Some(surface_handle);
        self.render_ctx = Some(render_ctx);
        // F34: a successful load clears the sticky unavailability. The flag was
        // only ever set, so ONE transient dylib failure made every later
        // open/play/pause/seek early-return `LibMpvUnavailable` for the rest of
        // the process — recovery was impossible even once libmpv was available
        // again. Clearing the recorded Error state with it lets the player
        // actually be used rather than sitting in a permanent failure.
        if self.unavailable {
            self.unavailable = false;
            if self.snapshot.state == PlayerState::Error {
                self.snapshot.state = PlayerState::Stopped;
                self.snapshot.error_message = None;
            }
        }
        let empty_stride = (self.render_w * 4).div_ceil(64) * 64;
        self.render_stride = empty_stride;
        self.render_buf.resize(empty_stride * self.render_h, 0);
        if self.loaded_path.is_some() || self.direct.is_some() {
            if self.direct.is_some() {
                self.register_direct()?;
            }
            self.load_current_media()?;
            if desired.state == PlayerState::Playing {
                self.play()?;
            }
        }
        Ok(())
    }

    fn presentation_status(&self) -> presentation::PlayerPresentationStatus {
        if self.handle.is_some() && self.surface_handle.is_some() {
            presentation::PlayerPresentationStatus::embedded_native(
                presentation::embedded_native_bridge(),
            )
        } else if self.handle.is_some() {
            presentation::PlayerPresentationStatus::native_render_host_required()
        } else {
            presentation::PlayerPresentationStatus::unavailable("libmpv is not initialized.")
        }
    }

    fn render_next_frame(&mut self) -> Option<(usize, Vec<u8>, usize, usize, usize)> {
        let (handle, fns) = match (self.handle, self.fns) {
            (Some(h), Some(f)) => (h, f),
            _ => return None,
        };
        let ctx = self.render_ctx?;
        let hls = self.direct.as_ref().is_some_and(|d| d.source.is_hls());
        if hls
            && self
                .direct
                .as_ref()
                .is_some_and(|d| d.source.failure().is_some())
        {
            return None;
        }
        if !hls {
            if let Some(surface) = self.surface_handle {
                if std::mem::take(&mut self.first_direct_frame) && !self.render_buf.is_empty() {
                    return Some((
                        surface,
                        self.render_buf.clone(),
                        self.render_w,
                        self.render_h,
                        self.render_stride,
                    ));
                }
            }
        }
        // Drain current lifecycle and typed replies; render any actual
        // queued output first. No synchronous core query during HLS proof.
        unsafe {
            let event = (fns.mpv_wait_event)(handle, 0.0);
            if hls {
                self.pump_hls_events(handle, &fns, event);
            }
        }
        if hls
            && self.surface_handle.is_some()
            && std::mem::take(&mut self.first_direct_frame)
            && hls_frame::fresh_queued(&fns, ctx) == Some(false)
            && self.native_frame_proven()
        {
            return self.current_hls_frame();
        }
        if let Some(update) = fns.mpv_render_context_update {
            let update_flags = unsafe { update(ctx) };
            #[cfg(test)]
            if hls {
                hls_frame::ring(hls_frame::Record::new(
                    "native-update-epoch-flags",
                    self.hls_frame.epoch,
                    update_flags,
                    0,
                    0,
                ));
            }
            if update_flags & 1 == 0 {
                if hls && self.qualify_hls_render(handle, &fns) {
                    self.first_direct_frame = false;
                    return self.current_hls_frame();
                }
                if hls && update_flags == 0 {
                    self.try_hls_lost_output_correction(handle, &fns);
                }
                return None;
            }
        }
        #[cfg(test)]
        let critical_trace = (self.direct.as_ref().is_some_and(|d| d.source.is_hls())
            && hls_frame::trace_enabled())
        .then(|| (Instant::now(), hls_frame::critical_trace_flags(&fns, ctx)));
        #[cfg(test)]
        let dimensions_started = Instant::now();
        if !hls {
            self.ensure_render_buf(handle, &fns);
        }
        // HLS has the bounded checked initialization target already
        // allocated. In particular no width/height or other synchronous
        // ordinary native property queries between update/info/render.
        #[cfg(test)]
        let dimensions_elapsed = dimensions_started.elapsed();
        let w = self.render_w;
        let h = self.render_h;
        let stride = self.render_stride;
        if stride == 0 || w == 0 || h == 0 || self.render_buf.is_empty() {
            return None;
        }
        let mut sw_size = [w as i32, h as i32];
        let mut stride_val = stride;
        let block_for_target: i32 = 0;
        let params = [
            MpvRenderParam {
                type_: 17,
                data: sw_size.as_mut_ptr() as *mut c_void,
            }, // SW_SIZE
            MpvRenderParam {
                type_: 18,
                data: c"bgr0".as_ptr() as *mut c_void,
            }, // SW_FORMAT
            MpvRenderParam {
                type_: 19,
                data: (&mut stride_val) as *mut usize as *mut c_void,
            }, // SW_STRIDE
            MpvRenderParam {
                type_: 20,
                data: self.render_buf.as_mut_ptr() as *mut c_void,
            }, // SW_POINTER
            MpvRenderParam {
                type_: 12,
                data: &block_for_target as *const i32 as *mut c_void,
            }, // BLOCK_FOR_TARGET_TIME=0
            MpvRenderParam {
                type_: 0,
                data: ptr::null_mut(),
            },
        ];
        #[cfg(test)]
        let critical_second_flags = critical_trace
            .as_ref()
            .and_then(|_| hls_frame::critical_trace_flags(&fns, ctx));
        #[cfg(test)]
        let info_started = Instant::now();
        let new_hls_frame = !hls || hls_frame::new_render_frame(&fns, ctx);
        #[cfg(test)]
        let info_elapsed = info_started.elapsed();
        #[cfg(test)]
        let render_started = Instant::now();
        let rc = unsafe { (fns.mpv_render_context_render)(ctx, params.as_ptr()) };
        #[cfg(test)]
        if hls {
            hls_frame::ring(hls_frame::Record::new(
                "native-render-epoch-fresh-result",
                self.hls_frame.epoch,
                new_hls_frame as u64,
                rc as u64,
                0,
            ));
        }
        #[cfg(test)]
        let render_elapsed = render_started.elapsed();
        #[cfg(test)]
        let critical_post_flags = critical_trace
            .as_ref()
            .and_then(|_| hls_frame::critical_trace_flags(&fns, ctx));
        #[cfg(test)]
        if hls && hls_frame::trace_enabled() {
            hls_frame::trace(|| {
                format!(
                    "owner={} actual render result={rc} epoch={} fresh={new_hls_frame} pending={}",
                    self.hls_frame.trace_label,
                    self.hls_frame.epoch,
                    self.hls_frame.pending.is_some()
                )
            });
        }
        if rc != 0 {
            return None;
        }
        // SW_SIZE/SW_STRIDE are in/out: the renderer may only shrink them, and
        // this code asks for exactly what the live `video-params` say the
        // buffer holds. Verify that rather than trust it — a renderer that
        // reported a larger surface than it was given would have written out of
        // bounds, and the correct response is to discard the frame and resize
        // instead of copying from an unknown region.
        let (reported_w, reported_stride) = (sw_size[0].max(0) as usize, stride_val);
        if reported_w > w || reported_stride > stride {
            self.render_buf.clear();
            self.render_stride = 0;
            return None;
        }
        #[cfg(test)]
        if let Some((started, immediately_after_update)) = critical_trace {
            // No new core calls before render; only this test-only
            // observation of actual returned pixels/native properties after.
            let elapsed_before_metadata = started.elapsed();
            let digest =
                hls_frame::synthetic_bgr_digest(&self.render_buf, reported_w, h, reported_stride);
            hls_frame::trace(|| {
                format!("owner={} critical epoch={} initialFlags={immediately_after_update:?} dimensions_us={} secondFlags={critical_second_flags:?} info_us={} render_us={} postFlags={critical_post_flags:?} elapsedCritical_us={} bgrSHA={digest:?}",self.hls_frame.trace_label,self.hls_frame.epoch,dimensions_elapsed.as_micros(),info_elapsed.as_micros(),render_elapsed.as_micros(),elapsed_before_metadata.as_micros())
            });
        }
        if hls {
            if new_hls_frame {
                self.note_hls_render();
            }
            if self.qualify_hls_render(handle, &fns) {
                self.first_direct_frame = false;
                return self.current_hls_frame();
            }
            // Redraws may be shown only after the current owner's actual
            // frame and sampled native state were admitted.
            return self.current_hls_frame();
        }
        if !self.frame_decoded && self.video_height().is_some() {
            self.frame_decoded = true;
        }
        let surface = self.surface_handle.unwrap_or(0);
        let data = self.render_buf.clone();
        Some((surface, data, w, h, stride))
    }

    // Trait-object runtime callers must query the actual libmpv property,
    // not LocalPlayer's deliberately unsupported default.
    fn property_text(&self, name: &str) -> Option<String> {
        MpvPlayer::property_text(self, name)
    }

    fn tracks(&mut self) -> Result<PlayerTracks, PlayerError> {
        if self.hls_reopen.pending.is_some() {
            // A file-local track operation must never consume or address
            // the old native entry's events while its successor is loading.
            return Err(PlayerError::NotReady);
        }
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        let (Some(handle), Some(fns)) = (self.handle, self.fns) else {
            return Err(PlayerError::NotReady);
        };
        Ok(unsafe { read_tracks(handle, &fns) })
    }

    fn set_properties(&mut self, properties: &[(String, String)]) -> Result<(), PlayerError> {
        if self.hls_reopen.pending.is_some() {
            // A file-local track operation must never consume or address
            // the old native entry's events while its successor is loading.
            return Err(PlayerError::NotReady);
        }
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        let (Some(handle), Some(fns)) = (self.handle, self.fns) else {
            return Err(PlayerError::NotReady);
        };
        // Apply in order and stop at the first refusal: a partially styled
        // subtitle is better reported as a failure than silently kept.
        for (name, value) in properties {
            unsafe { mpv_set_string(handle, &fns, name, value) }
                .map_err(|message| PlayerError::PlaybackError { message })?;
        }
        Ok(())
    }

    /// `sub-add <path> select|cached` — the one libmpv command that turns a
    /// file the participant chose into a real subtitle track.
    fn add_subtitle_file(&mut self, path: &Path, select: bool) -> Result<(), PlayerError> {
        if self.hls_reopen.pending.is_some() {
            // A file-local track operation must never consume or address
            // the old native entry's events while its successor is loading.
            return Err(PlayerError::NotReady);
        }
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        let (Some(handle), Some(fns)) = (self.handle, self.fns) else {
            return Err(PlayerError::NotReady);
        };
        let path_str = path.to_str().ok_or_else(|| PlayerError::ExternalSubtitle {
            reason: "path contains invalid UTF-8".to_string(),
        })?;
        let command = CString::new("sub-add").expect("literal");
        let c_path = CString::new(path_str).map_err(|_| PlayerError::ExternalSubtitle {
            reason: "path contains a null byte".to_string(),
        })?;
        let flags = CString::new(external_subtitle_flags(select)).expect("literal");
        let before_tracks = unsafe { read_tracks(handle, &fns) };
        let selected_before = before_tracks.selected_subtitle;
        let before: Vec<i64> = before_tracks
            .subtitles
            .iter()
            .map(|track| track.id)
            .collect();
        let args = [
            command.as_ptr(),
            c_path.as_ptr(),
            flags.as_ptr(),
            ptr::null(),
        ];
        let direct = self.direct.is_some();
        let result = if direct {
            // Exact current direct owner and explicit local caption only.
            // Restore the main demux format before any event/track read.
            direct_caption::add(self, path, &c_path, &flags)?
        } else {
            unsafe { (fns.mpv_command)(handle, args.as_ptr()) }
        };
        let result = if !direct && result == MPV_ERROR_COMMAND {
            // Some libmpv builds reject the flags argument even for commands
            // they support; the bare form still adds the file, and the
            // explicit `sid` write below makes the user's choice stick.
            let args = [command.as_ptr(), c_path.as_ptr(), ptr::null()];
            unsafe { (fns.mpv_command)(handle, args.as_ptr()) }
        } else {
            result
        };
        if result != MPV_ERROR_SUCCESS {
            let err_str = unsafe { (fns.mpv_error_string)(result) };
            let reason = if err_str.is_null() {
                "sub-add failed".to_string()
            } else {
                unsafe { CStr::from_ptr(err_str).to_string_lossy().into_owned() }
            };
            return Err(PlayerError::ExternalSubtitle {
                reason: format!("{reason} (mpv code {result})"),
            });
        }
        // Let the demuxer finish registering the file before the caller reads
        // the track list; a sub-add is asynchronous in libmpv.
        for _ in 0..10 {
            unsafe { (fns.mpv_wait_event)(handle, 0.05) };
        }
        let after = unsafe { read_tracks(handle, &fns) };
        let added = after
            .subtitles
            .iter()
            .find(|track| !before.contains(&track.id));
        if direct && added.is_none() {
            return Err(PlayerError::ExternalSubtitle {
                reason: "The decoder did not register a new local subtitle.".into(),
            });
        }
        if select {
            // Select the track that appeared, by id, so the choice does not
            // depend on the flags argument having been understood.
            if let Some(added) = added {
                unsafe { mpv_set_string(handle, &fns, "sid", &added.id.to_string()) }
                    .map_err(|message| PlayerError::ExternalSubtitle { reason: message })?;
            }
        } else {
            // `cached` is documented as "load the file without touching the
            // current selection", but the bundled libmpv still selects the
            // track it just added (measured in
            // `real_native_surface_e2e::bundled_libmpv_accepts_every_documented_subtitle_container`
            // before this write existed). Restore the previous choice by id
            // so the documented behaviour holds on every libmpv build.
            let previous = match selected_before {
                Some(id) => id.to_string(),
                None => "no".to_string(),
            };
            unsafe { mpv_set_string(handle, &fns, "sid", &previous) }
                .map_err(|message| PlayerError::ExternalSubtitle { reason: message })?;
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod initial_direct_tests;

#[cfg(test)]
mod tests {
    use super::{MpvPlayer, PlayerError, PlayerState};
    use crate::media::player::LocalPlayer;
    // `Path` is only used by the macOS-gated test below. Without the gate this
    // is an unused import on Windows, which `clippy -D warnings` rejects — and
    // that failure happens BEFORE the test step, so Windows would run no tests
    // at all. macOS clippy cannot see it.
    #[cfg(target_os = "macos")]
    use std::path::Path;

    #[test]
    fn w2_lost_output_gate_never_uses_raw_clock_or_drop_count_as_frame_proof() {
        use super::{hls_readback::Sample, HlsCacheCorrectionGate, W2SameCacheCorrectionReceipt};
        assert!(!W2SameCacheCorrectionReceipt::default().lost_output);
        let valid = HlsCacheCorrectionGate {
            considered: false,
            deadline_live: true,
            owner_current: true,
            source_current: true,
            epoch_current: true,
            entry_current: true,
            frame_current: false,
            lifecycle_current: true,
            geometry_current: true,
            readback_current: true,
        };
        let target = 3_598_000;
        let sample = Sample {
            position: Some(target),
            paused: Some(true),
            seeking: Some(false),
            entry: Some(1),
            drop_count: Some(2),
            ..Sample::default()
        };
        assert!(valid.allows_lost(&sample, target, Some(0), true));
        assert!(!valid.allows(&sample, target));
        for (name, gate) in [
            (
                "already-considered",
                HlsCacheCorrectionGate {
                    considered: true,
                    ..valid
                },
            ),
            (
                "expired",
                HlsCacheCorrectionGate {
                    deadline_live: false,
                    ..valid
                },
            ),
            (
                "stopped-or-replaced",
                HlsCacheCorrectionGate {
                    owner_current: false,
                    ..valid
                },
            ),
            (
                "stale-source",
                HlsCacheCorrectionGate {
                    source_current: false,
                    ..valid
                },
            ),
            (
                "stale-epoch",
                HlsCacheCorrectionGate {
                    epoch_current: false,
                    ..valid
                },
            ),
            (
                "stale-entry",
                HlsCacheCorrectionGate {
                    entry_current: false,
                    ..valid
                },
            ),
            (
                "real-frame-wins",
                HlsCacheCorrectionGate {
                    frame_current: true,
                    ..valid
                },
            ),
            (
                "no-seek-restart",
                HlsCacheCorrectionGate {
                    lifecycle_current: false,
                    ..valid
                },
            ),
            (
                "no-geometry",
                HlsCacheCorrectionGate {
                    geometry_current: false,
                    ..valid
                },
            ),
            (
                "invalid-readback",
                HlsCacheCorrectionGate {
                    readback_current: false,
                    ..valid
                },
            ),
        ] {
            assert!(!gate.allows_lost(&sample, target, Some(0), true), "{name}");
        }
        for invalid in [
            Sample {
                position: None,
                ..sample
            },
            Sample {
                position: Some(target + 151),
                ..sample
            },
            Sample {
                position: Some(target - 151),
                ..sample
            },
            Sample {
                paused: None,
                ..sample
            },
            Sample {
                paused: Some(false),
                ..sample
            },
            Sample {
                seeking: Some(true),
                ..sample
            },
            Sample {
                seeking: None,
                ..sample
            },
            Sample {
                entry: None,
                ..sample
            },
            Sample {
                drop_count: None,
                ..sample
            },
            Sample {
                drop_count: Some(0),
                ..sample
            },
        ] {
            assert!(!valid.allows_lost(&invalid, target, Some(0), true));
        }
        assert!(!valid.allows_lost(&sample, target, None, true));
        assert!(!valid.allows_lost(&sample, target, Some(2), true));
        assert!(!valid.allows_lost(&sample, target, Some(3), true));
        assert!(!valid.allows_lost(&sample, target, Some(0), false));
    }

    // Owned synthetic native HLS only. Deliberate renderer hold creates
    // the actual libmpv queued output loss. Recovery below uses exclusively
    // the ordinary production render loop; the test never issues a repair.
    #[cfg(target_os = "macos")]
    #[test]
    fn w2_actual_owned_lost_present_recovers_via_shipping_renderer_once() {
        use super::{
            cache_covers_hls_correction, cache_seek, hls_frame, mpv_get_flag, mpv_get_int64, Arc,
            Duration, Instant, W2SameCacheCorrectionReceipt,
        };
        use crate::media::direct::{DirectMedia, W2OwnedOrigin};
        use std::thread::sleep;
        const TARGET: u64 = 3_598_000;
        let origin = W2OwnedOrigin::new(1200, false, 0, None, None);
        let media = DirectMedia::probe(&origin.url(), origin.route()).unwrap();
        let mut p = MpvPlayer::prepare_direct(media.clone()).unwrap();
        p.w2_set_synthetic_frame_trace_label("shipping-lost-output");
        p.set_volume(0.0).unwrap();
        p.set_properties(&[("ao".into(), "null".into())]).unwrap();
        p.w2_cache_correction_receipt = Some(W2SameCacheCorrectionReceipt::default());
        p.verify_direct_seek(998).unwrap();
        assert!(p.native_frame_proven());
        assert!(!p.w2_cache_correction_receipt.take().unwrap().considered);
        let (handle, fns) = p.ensure_ready().unwrap();
        let ctx = p.render_ctx.unwrap();
        let no_output = || hls_frame::queue_empty(&fns, ctx) == Some(true);
        let drop_count = |p: &MpvPlayer| {
            p.property_text("frame-drop-count")
                .unwrap()
                .parse::<u64>()
                .unwrap()
        };
        assert!(no_output());
        assert_eq!(unsafe { mpv_get_flag(handle, &fns, "pause") }, Some(true));
        let entry = p.hls_readback.entry.unwrap();
        let generation = p.native_decoder_generation_for_test();
        let presentation = p.native_presentation_epoch();
        let callbacks = p.w2_callback_counts_for_test().unwrap();
        let counts = p.w2_varied_operation_counts_for_test();
        assert_eq!(callbacks.snapshot(), (1, 0, 1, 1));
        let prior_drops = drop_count(&p);
        p.w2_cache_correction_receipt = Some(W2SameCacheCorrectionReceipt::default());
        let began = Instant::now();
        p.seek(TARGET).unwrap();
        let (epoch, deadline) = {
            let token = p
                .hls_frame
                .pending
                .as_ref()
                .unwrap()
                .cache_correction
                .as_ref()
                .expect("actual prior-proven paused disjoint native seek");
            assert_eq!(token.handle, handle);
            assert_eq!(token.entry, entry);
            assert_eq!(token.epoch, counts.0.wrapping_add(1));
            assert_eq!(token.target, TARGET);
            assert_eq!(token.drop_baseline, Some(prior_drops));
            assert!(!token.lost_eligibility_requested);
            assert!(Arc::ptr_eq(&token.source, &media));
            assert!(token.deadline <= Instant::now() + hls_frame::SEEK_LIMIT);
            (token.epoch, token.deadline)
        };
        assert_eq!(p.hls_fresh_seeks, counts.2 + 1);
        assert!(!p.native_frame_proven());
        // Observe actual lifecycle while deliberately withholding the
        // renderer. A precursor restart/output (drop-buffers) is NOT
        // evidence of the current SEEK. Correlate queue transitions to
        // the latest real SEEK serial, never render or query core while
        // output is queued. Hold through the matching PLAYBACK_RESTART.
        let mut observed_serial = 0;
        let mut precursor_polls = 0u64;
        let mut current_transitions = 0u64;
        let mut current_losses = 0u64;
        let mut queued = None;
        let mut lost = None;
        let (actual, drops, queued_info, terminal_queue, queue_loss) = loop {
            assert!(
                Instant::now() < deadline,
                "current SEEK-correlated lost-output eligibility expired"
            );
            let event = unsafe { (fns.mpv_wait_event)(handle, 0.0) };
            p.pump_hls_events(handle, &fns, event);
            assert!(!p.native_frame_proven() && !p.hls_readback.has_frame());
            let pending = p.hls_frame.pending.as_ref().unwrap();
            assert!(!pending.invalid);
            let serial = pending.observed_seek_starts_for_test();
            if serial != observed_serial {
                observed_serial = serial;
                queued = None;
                lost = None;
                current_transitions = 0;
                current_losses = 0;
            }
            let info = hls_frame::critical_trace_flags(&fns, ctx).unwrap();
            let fresh = info.0 & 1 != 0 && info.0 & 6 == 0;
            if serial == 0 {
                if fresh {
                    precursor_polls += 1;
                }
            } else if fresh {
                if queued
                    .as_ref()
                    .is_none_or(|(old, _): &((u64, i64), Instant)| *old != info)
                {
                    queued = Some((info, Instant::now()));
                    lost = None;
                    current_transitions += 1;
                }
            } else if info.0 & 1 == 0 {
                if let Some((witness, at)) = queued.take() {
                    lost = Some((witness, info, at.elapsed()));
                    current_losses += 1;
                }
                if let Some((witness, empty, duration)) = lost {
                    if pending.missing_current_render()
                        && p.hls_geometry_verified
                        && !p.hls_readback.invalid
                        && p.hls_readback.entry == Some(entry)
                        && p.hls_reopen.pending.is_none()
                        && p.handle == Some(handle)
                        && p.render_ctx == Some(ctx)
                        && p.hls_frame.epoch == epoch
                        && p.direct.as_ref().is_some_and(|d| {
                            Arc::ptr_eq(&d.source, &media) && d.source.failure().is_none()
                        })
                        && no_output()
                        && unsafe { mpv_get_flag(handle, &fns, "pause") } == Some(true)
                        && no_output()
                        && unsafe { mpv_get_flag(handle, &fns, "seeking") } == Some(false)
                        && no_output()
                        && unsafe { mpv_get_int64(handle, &fns, "playlist/0/id") } == Some(entry)
                        && no_output()
                    {
                        let drops = drop_count(&p);
                        let actual = no_output()
                            .then(|| hls_frame::clock_ms(handle, &fns))
                            .flatten();
                        if let Some(actual) = actual.filter(|actual| {
                            no_output()
                                && drops > prior_drops
                                && actual.abs_diff(TARGET) <= hls_frame::FRAME_TOLERANCE_MS
                        }) {
                            break (actual, drops, witness, empty, duration);
                        }
                    }
                }
            }
            sleep(Duration::from_millis(1));
        };
        assert!(observed_serial > 0 && current_transitions > 0 && current_losses > 0);
        assert!(no_output() && !p.native_frame_proven() && !p.hls_readback.has_frame());
        let ranges = cache_seek::seekable_ranges(handle, &fns);
        assert!(cache_covers_hls_correction(
            ranges.as_deref(),
            actual,
            TARGET
        ));
        eprintln!("W2 shipping lost-PRESENT target={TARGET} raw={actual} epoch={epoch} queuedBefore={queued_info:?} queueAfter={terminal_queue:?} queueLossMs={} priorDrops={prior_drops} actualDrops={drops} seekSerial={observed_serial} matchedRestart=true precursorPolls={precursor_polls} transitions={current_transitions} losses={current_losses} elapsedMs={}",queue_loss.as_millis(),began.elapsed().as_millis());
        let quiet = loop {
            assert!(Instant::now() < deadline);
            let stats = origin.stats();
            sleep(Duration::from_millis(15));
            let after = origin.stats();
            assert!(no_output());
            if stats == after && stats.5 == 0 {
                break stats;
            }
        };
        // Resume the actual shipping renderer, no manually submitted seek.
        // No raw getter or diagnostic injection produces or updates proof.
        let mut genuine_frame = false;
        while Instant::now() < deadline && !p.native_frame_proven() {
            genuine_frame |= p.render_next_frame().is_some();
            sleep(Duration::from_millis(2));
        }
        assert!(
            p.native_frame_proven() && genuine_frame && Instant::now() < deadline,
            "shipping missing-output recovery did not produce genuine current proof: {:?}",
            p.w2_frame_phase_for_test()
        );
        let r = p.w2_cache_correction_receipt.take().unwrap();
        assert!(
            r.considered && r.lost_output && r.command_result.is_some_and(|code| code >= 0),
            "{r:?}"
        );
        assert_eq!(r.before_epoch, Some(epoch));
        assert_eq!(r.after_epoch, Some(epoch.wrapping_add(1)));
        assert!(r
            .observed
            .is_some_and(|q| q.abs_diff(TARGET) <= hls_frame::FRAME_TOLERANCE_MS));
        assert!(cache_covers_hls_correction(
            r.ranges.as_deref(),
            r.observed.unwrap(),
            TARGET
        ));
        assert!(p.hls_frame.pending.is_none());
        assert_eq!(p.snapshot.state, PlayerState::Paused);
        let sample = p.hls_readback.last.unwrap();
        assert_eq!(sample.entry, Some(entry));
        assert_eq!(sample.paused, Some(true));
        assert_eq!(sample.seeking, Some(false));
        assert!(
            sample.drop_count.is_none(),
            "eligibility is not current-frame proof"
        );
        let exact = sample.position.unwrap();
        assert!(exact.abs_diff(TARGET) <= hls_frame::FRAME_TOLERANCE_MS);
        assert_eq!(p.snapshot.position_ms, exact);
        assert_eq!(
            p.w2_varied_operation_counts_for_test(),
            (epoch.wrapping_add(1), counts.1 + 1, counts.2 + 1, counts.3)
        );
        assert!(no_output());
        let after = origin.stats();
        assert_eq!(
            (after.0, after.1, after.2, after.5),
            (quiet.0, quiet.1, quiet.2, quiet.5),
            "correction must not create owned-origin network work"
        );
        assert_eq!(p.native_decoder_generation_for_test(), generation);
        assert_eq!(p.native_presentation_epoch(), presentation);
        assert_eq!(p.handle, Some(handle));
        assert_eq!(p.render_ctx, Some(ctx));
        assert_eq!(p.hls_readback.entry, Some(entry));
        assert_eq!(
            unsafe { mpv_get_int64(handle, &fns, "playlist/0/id") },
            Some(entry)
        );
        assert_eq!(callbacks.snapshot(), (1, 0, 1, 1));
        eprintln!("W2 shipping lost-output recovered exact={exact} nativeFresh=true ownerUnchanged=true originalDeadline=true oneRequest=true zeroNetwork=true noExtraPlay=true elapsedMs={} receipt={r:?}",began.elapsed().as_millis());
        p.close();
        assert_eq!(callbacks.snapshot(), (1, 1, 0, 1));
    }

    #[test]
    fn w2_same_cache_gate_rejects_untrusted_expired_and_ambiguous_ranges() {
        use super::{cache_covers_hls_correction, hls_readback::Sample, HlsCacheCorrectionGate};
        let valid = HlsCacheCorrectionGate {
            considered: false,
            deadline_live: true,
            owner_current: true,
            source_current: true,
            epoch_current: true,
            entry_current: true,
            frame_current: true,
            lifecycle_current: true,
            geometry_current: true,
            readback_current: true,
        };
        let sample = Sample {
            position: Some(128_826),
            paused: Some(true),
            seeking: Some(false),
            entry: Some(1),
            ..Sample::default()
        };
        let target = 127_787;
        assert!(valid.allows(&sample, target));
        for (name, gate) in [
            (
                "already-considered",
                HlsCacheCorrectionGate {
                    considered: true,
                    ..valid
                },
            ),
            (
                "expired-deadline",
                HlsCacheCorrectionGate {
                    deadline_live: false,
                    ..valid
                },
            ),
            (
                "stopped-or-replaced-owner",
                HlsCacheCorrectionGate {
                    owner_current: false,
                    ..valid
                },
            ),
            (
                "changed-or-released-source",
                HlsCacheCorrectionGate {
                    source_current: false,
                    ..valid
                },
            ),
            (
                "stale-epoch",
                HlsCacheCorrectionGate {
                    epoch_current: false,
                    ..valid
                },
            ),
            (
                "stale-entry",
                HlsCacheCorrectionGate {
                    entry_current: false,
                    ..valid
                },
            ),
            (
                "stale-frame",
                HlsCacheCorrectionGate {
                    frame_current: false,
                    ..valid
                },
            ),
            (
                "not-restarted-or-other-operation",
                HlsCacheCorrectionGate {
                    lifecycle_current: false,
                    ..valid
                },
            ),
            (
                "unknown-geometry",
                HlsCacheCorrectionGate {
                    geometry_current: false,
                    ..valid
                },
            ),
            (
                "invalid-readback",
                HlsCacheCorrectionGate {
                    readback_current: false,
                    ..valid
                },
            ),
        ] {
            assert!(!gate.allows(&sample, target), "{name} admitted");
        }
        for invalid in [
            Sample {
                position: None,
                ..sample
            },
            Sample {
                position: Some(target),
                ..sample
            },
            Sample {
                position: Some(target + 150),
                ..sample
            },
            Sample {
                position: Some(target - 150),
                ..sample
            },
            Sample {
                paused: None,
                ..sample
            },
            Sample {
                paused: Some(false),
                ..sample
            },
            Sample {
                seeking: None,
                ..sample
            },
            Sample {
                seeking: Some(true),
                ..sample
            },
        ] {
            assert!(!valid.allows(&invalid, target));
        }
        assert!(valid.allows(
            &Sample {
                position: Some(target + 151),
                ..sample
            },
            target
        ));
        assert!(cache_covers_hls_correction(
            Some(&[(126.871, 207.632), (56.0, 73.0)]),
            128_826,
            target
        ));
        for ranges in [
            None,
            Some(&[][..]),
            Some(&[(126.0, 127.9)][..]),
            Some(&[(126.0, 128.8265)][..]),
            Some(&[(126.0, 207.0), (127.0, 128.0)][..]),
            Some(&[(126.0, 207.0), (128.0, 129.0)][..]),
            Some(&[(129.0, 200.0), (125.0, 128.0)][..]),
            Some(&[(129.0, 127.0)][..]),
            Some(&[(f64::NAN, 207.0)][..]),
        ] {
            assert!(
                !cache_covers_hls_correction(ranges, 128_826, target),
                "{ranges:?}"
            );
        }
        eprintln!("W2 pure correction eligibility: 10 stale/expiry/lifecycle gates + 8 clock/pause/seek negatives + 9 absent/invalid/ambiguous native-range negatives; unchanged inclusive150ms and strict +151ms boundary. No native command in pure test.");
    }

    #[test]
    fn mpv_player_creation_does_not_panic() {
        let _player = MpvPlayer::new();
        // Creation should never panic even if mpv is unavailable
    }

    /// AUD-06 regression: the player must ask for audio, explicitly.
    ///
    /// The finding was that audio was enabled only by *omission* — mpv's
    /// default — so no reviewer and no test could see the decision. This pins
    /// the intent. It is a configuration test: it proves the player requests
    /// audio output, and says nothing about whether a sound is produced. The
    /// end-to-end audio check needs a real movie with a real audio track on
    /// two real devices, and is still outstanding.
    #[test]
    fn player_requests_audio_output_explicitly() {
        let options = super::player_init_options();
        let get = |name: &str| {
            options
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| *value)
        };
        assert_eq!(
            get("audio"),
            Some("auto"),
            "audio decoding must be requested explicitly, not left to mpv's default"
        );
        assert_eq!(
            get("aid"),
            Some("auto"),
            "the audio track must be selected explicitly"
        );
        assert_eq!(
            get("ao"),
            Some("auto"),
            "an audio output must be selected explicitly (platform default)"
        );
        // AUD-03 depends on this: without `keep-open` the file is unloaded at
        // EOF and `eof-reached` can never be observed.
        assert_eq!(
            get("keep-open"),
            Some("yes"),
            "the end-of-file hold is what makes end-of-media detectable (AUD-03)"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bundled_libmpv_path_resolves_correctly_inside_app_bundle() {
        let exe_dir = Path::new("/Applications/Movie Party.app/Contents/MacOS");
        let bundled = crate::media::player::bundled_libmpv_path(exe_dir);
        // Normalize the `..` component so the comparison reflects what the
        // filesystem resolves to at runtime.
        let normalized: std::path::PathBuf =
            bundled
                .components()
                .fold(std::path::PathBuf::new(), |mut acc, comp| {
                    match comp {
                        std::path::Component::ParentDir => {
                            acc.pop();
                        }
                        _ => acc.push(comp.as_os_str()),
                    }
                    acc
                });
        assert_eq!(
            normalized,
            Path::new("/Applications/Movie Party.app/Contents/Resources/mpv_runtime/libmpv.dylib"),
            "bundled path must resolve to Contents/Resources/mpv_runtime/"
        );
    }

    #[test]
    fn candidate_paths_include_bundled_before_homebrew() {
        let candidates = crate::media::player::candidate_libmpv_paths();
        let bundled_idx = candidates
            .iter()
            .position(|c| c.to_string_lossy().contains("mpv_runtime"));
        let homebrew_idx = candidates
            .iter()
            .position(|c| c.to_string_lossy().contains("/opt/homebrew/"));
        let usrlocal_idx = candidates
            .iter()
            .position(|c| c.to_string_lossy().contains("/usr/local/"));
        if let (Some(b), Some(h)) = (bundled_idx, homebrew_idx) {
            assert!(b < h, "bundled path must be checked before Homebrew path");
        }
        if let (Some(b), Some(u)) = (bundled_idx, usrlocal_idx) {
            assert!(b < u, "bundled path must be checked before /usr/local path");
        }
    }

    // macOS-only: it loads `mpv_runtime/libmpv.dylib` by name. On Windows the
    // test simply does not exist (reported as zero tests) rather than
    // "passing" — the same treatment the macOS-only integration tests get.
    #[cfg(target_os = "macos")]
    #[test]
    fn bundled_runtime_is_loadable() {
        // Verifies that the BUNDLED runtime (staged by the build script into
        // src-tauri/mpv_runtime/) opens via libloading and resolves the mpv
        // client API symbols.
        //
        // This used to `return` when the runtime was absent, which `cargo test`
        // reported as `ok` — a pass that asserted nothing. It now fails loudly,
        // matching the policy in `tests/common/mod.rs` (BATCH5_REPORT.md). CI
        // cannot stage the runtime, so CI skips this test explicitly by name.
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let bundled_path = manifest_dir.join("mpv_runtime/libmpv.dylib");
        assert!(
            bundled_path.exists(),
            "PREREQUISITE MISSING: the bundled libmpv runtime is absent at {bundled_path:?}.\n\
             It is a gitignored build artifact; stage it with\n\
             \n    ./scripts/stage-libmpv-macos.sh\n\
             \n\
             which needs a local libmpv build first (scripts/build-libmpv-macos.sh).\n\
             CI cannot do this, so CI skips this test explicitly rather than\n\
             letting it pass without executing."
        );
        let lib = unsafe { libloading::Library::new(&bundled_path) }
            .expect("bundled libmpv.dylib must be loadable via dlopen");
        let _fn: unsafe extern "C" fn() -> *mut std::ffi::c_void = unsafe {
            *lib.get::<unsafe extern "C" fn() -> *mut std::ffi::c_void>(b"mpv_create\0")
                .expect("mpv_create symbol must resolve from bundled libmpv")
        };
        // If we reach here, the library loaded and the symbol resolved.
        // (mpv_create itself requires a real process — we just verify the
        //  dylib object resolves correctly.)
    }

    #[test]
    fn unavailable_player_cannot_claim_playing() {
        // Simulate a failed native-surface attach: the player is marked
        // unavailable because libmpv could not be loaded. Every playback
        // command must fail loudly instead of silently claiming success.
        let mut player = MpvPlayer::new();
        player.unavailable = true;
        player.snapshot.state = PlayerState::Error;
        player.snapshot.error_message = Some("libmpv could not be loaded".to_string());
        player.loaded_path = Some(std::path::PathBuf::from("/fake/movie.mp4"));

        assert!(matches!(player.play(), Err(PlayerError::LibMpvUnavailable)));
        assert!(matches!(
            player.pause(),
            Err(PlayerError::LibMpvUnavailable)
        ));
        assert!(matches!(
            player.seek(10_000),
            Err(PlayerError::LibMpvUnavailable)
        ));
        assert!(matches!(
            player.open(std::path::Path::new("/fake/movie.mp4")),
            Err(PlayerError::LibMpvUnavailable)
        ));
        assert_eq!(player.snapshot().state, PlayerState::Error);
        assert_eq!(
            player.snapshot().error_message.as_deref(),
            Some("libmpv could not be loaded")
        );
    }
}
