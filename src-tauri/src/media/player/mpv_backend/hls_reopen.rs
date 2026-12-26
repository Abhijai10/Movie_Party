//! Owned HLS final-fragment revisit recovery for the pinned native MOV
//! demuxer. One replacement demux on the same libmpv handle, fixed byte
//! callback registration and admitted source. No blocking seek loop, peer
//! authority, new URL/player, or optimistic readiness.
use super::hls_readback::Sample;
use super::LocalPlayer;
use super::{
    mpv_get_double, mpv_get_flag, mpv_result, DirectMedia, MpvEvent, MpvHandle, MpvPlayer,
    PlayerError, PlayerSnapshot, PlayerState, DIRECT_RESOURCE, MPV_FORMAT_FLAG,
};
use std::ffi::{c_int, c_void, CString};
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};
const LIMIT: Duration = Duration::from_secs(5);
const FAILED: &str = "HLS decoder could not confirm the new seek. Retry the current source.";
const STALE: &str = "HLS decoder seek was superseded.";
const LOST: &str = "HLS decoder lost its new file observation.";

#[derive(Default)]
pub(super) struct State {
    // History of this owned source, not a successful seek/readiness claim.
    pub tail_seen: bool,
    pub pending: Option<Pending>,
    pub epoch: u64,
}

impl State {
    pub(super) fn retire(&mut self) {
        self.pending = None;
        self.tail_seen = false;
    }
    pub(super) fn presentation_changed(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
    }
}

pub(super) struct Pending {
    source: Arc<DirectMedia>,
    handle: MpvHandle,
    expected: i64,
    active_entry: Option<i64>,
    started: bool,
    loaded: bool,
    restarted: bool,
    frame: bool,
    pub(super) play_when_ready: bool,
    target: u64,
    confirmed_position: u64,
    duration: u64,
    began: Instant,
    failure: Option<&'static str>,
    stop_sent: bool,
}

impl Pending {
    pub(super) fn accepts_entry(&self, entry: Option<i64>) -> bool {
        entry == Some(self.expected)
    }
    pub(super) fn rendered(&mut self) {
        if self.active() && !self.failed() {
            self.frame = true;
        }
    }
    pub(super) fn ready_to_sample(&self) -> bool {
        self.active() && self.restarted && self.frame && !self.failed()
    }
    pub(super) fn failed(&self) -> bool {
        self.failure.is_some() || self.began.elapsed() >= LIMIT || self.source.failure().is_some()
    }
    fn observed_entry(&mut self, id: i64) {
        if id > self.expected {
            self.failure = Some(STALE);
        }
        self.active_entry = Some(id);
        if id == self.expected {
            self.started = true;
            self.loaded = false;
            self.restarted = false;
            self.frame = false;
        }
    }
    fn observe_loaded(&mut self) {
        if self.started && self.active_entry == Some(self.expected) {
            self.loaded = true;
        }
    }
    fn observe_restart(&mut self) {
        if self.loaded && self.active_entry == Some(self.expected) {
            self.restarted = true;
        }
    }
    pub(super) fn active(&self) -> bool {
        self.started && self.loaded && self.active_entry == Some(self.expected)
    }
}

// Pinned libmpv v0.41 client.h ABI. START_FILE has a unique playlist entry
// ID; FILE_LOADED/PLAYBACK_RESTART are scoped to that ordered start. Old
// starts/ends can arrive after replace; they must never grant readiness.
#[repr(C)]
struct Event {
    kind: c_int,
    _error: c_int,
    _reply_userdata: u64,
    data: *mut c_void,
}
#[repr(C)]
struct EndFile {
    _reason: c_int,
    _error: c_int,
    playlist_entry_id: i64,
}
pub(super) unsafe fn observe(p: &mut Pending, ptr: MpvEvent) -> bool {
    let Some(e) = ptr.cast::<Event>().as_ref() else {
        p.failure = Some(LOST);
        return false;
    };
    match e.kind {
        0 => return false,
        6 => match e.data.cast::<i64>().as_ref() {
            Some(&id) => p.observed_entry(id),
            None => p.failure = Some(LOST),
        },
        7 => match e.data.cast::<EndFile>().as_ref() {
            Some(e) if e.playlist_entry_id == p.expected => p.failure = Some(FAILED),
            Some(_) => {} // an older replaced entry completed/unloaded
            None => p.failure = Some(LOST),
        },
        8 => p.observe_loaded(),
        20 if p.active() => {
            p.restarted = false;
            p.frame = false;
        }
        21 => p.observe_restart(),
        24 => p.failure = Some(LOST), // dropped lifecycle evidence
        _ => {}
    }
    true
}

pub(super) fn defer_intent(p: &mut MpvPlayer, playing: bool) -> Option<Result<(), PlayerError>> {
    let pending = p.hls_reopen.pending.as_mut()?;
    if pending.failed() && playing {
        return Some(Err(PlayerError::NotReady));
    }
    pending.play_when_ready = playing;
    Some(Ok(()))
}

pub(super) fn projected(p: &MpvPlayer) -> Option<PlayerSnapshot> {
    let pending = p.hls_reopen.pending.as_ref()?;
    if p.handle != Some(pending.handle)
        || !p
            .direct
            .as_ref()
            .is_some_and(|d| Arc::ptr_eq(&d.source, &pending.source))
    {
        return None;
    }
    let mut snap = p.snapshot.clone();
    // mpv's time-pos can report last_seek_pts before decoding. Never expose
    // that projected target or a retired frame as a confirmed room position.
    snap.position_ms = pending.confirmed_position;
    snap.duration_ms = Some(pending.duration);
    snap.buffered_ahead_ms = Some(0);
    if pending.failed() {
        snap.state = PlayerState::Error;
        snap.error_message = Some(pending.source.failure().map_or_else(
            || pending.failure.unwrap_or(FAILED).to_string(),
            |e| e.to_string(),
        ));
    } else {
        snap.state = PlayerState::Seeking;
        snap.error_message = None;
    }
    Some(snap)
}

/// Keep only one latest native playlist entry. The owner's exact source and
/// prior confirmed position survive a replacement; an older queued START or
/// restart cannot satisfy the new ID. The mpv command only schedules its
/// native file load; no packet I/O or waiting here.
pub(super) fn begin(p: &mut MpvPlayer, target: u64) -> Result<(), PlayerError> {
    let (handle, fns) = p.ensure_ready()?;
    if fns.mpv_command_ret.is_none() || fns.mpv_free_node_contents.is_none() {
        return Err(PlayerError::NotReady);
    }
    let source = p
        .direct
        .as_ref()
        .filter(|d| d.reopen_events && d.source.is_hls() && d.source.failure().is_none())
        .ok_or(PlayerError::NotReady)?
        .source
        .clone();
    let previous = p.hls_reopen.pending.as_ref();
    if previous.is_some_and(|old| old.handle != handle || !Arc::ptr_eq(&old.source, &source)) {
        return Err(PlayerError::NotReady);
    }
    let duration = previous
        .map(|old| old.duration)
        .or_else(|| p.duration())
        .filter(|d| source.timeline_matches(*d) && target <= *d)
        .ok_or(PlayerError::NotReady)?;
    let play_when_ready = match previous {
        Some(old) => !old.failed() && old.play_when_ready,
        None if p.native_frame_proven() => {
            !unsafe { mpv_get_flag(handle, &fns, "pause") }.ok_or(PlayerError::NotReady)?
        }
        None => matches!(p.snapshot.state, PlayerState::Playing),
    };
    let shown = previous.map_or_else(
        || {
            if p.native_frame_proven() {
                if let Some(actual) = unsafe { mpv_get_double(handle, &fns, "time-pos") }
                    .filter(|v| v.is_finite() && *v >= 0.0)
                {
                    return (actual * 1000.0) as u64;
                }
            }
            p.snapshot.position_ms
        },
        |old| old.confirmed_position,
    );
    // The previous exact command-return ID or verified async current ID
    // is authoritative; never synchronously address a queued successor.
    let before = previous
        .map(|old| old.expected)
        .or(p.hls_readback.entry)
        .filter(|id| *id >= 0)
        .ok_or(PlayerError::NotReady)?;

    let began = Instant::now();
    let pause: i32 = 1;
    unsafe {
        mpv_result(
            (fns.mpv_set_property)(
                handle,
                c"pause".as_ptr(),
                MPV_FORMAT_FLAG,
                (&pause as *const i32).cast(),
            ),
            &fns,
            "failed to pause owned HLS for a new seek",
        )?;
    }
    p.first_direct_frame = false;
    p.frame_decoded = false;
    p.hls_readback.retire(true);
    p.hls_geometry_verified = false;
    p.snapshot.position_ms = shown;
    p.snapshot.state = PlayerState::Seeking;
    p.snapshot.error_message = None;
    p.snapshot.buffered_ahead_ms = Some(0);

    // Pinned mpv 0.41: loadfile URL replace -1 per-file options. This is
    // the same source registration and URI; no new network endpoint or
    // source identity. File-local start and pause must not persist onto a
    // later unrelated entry.
    let options = CString::new(format!(
        "start={:.3},pause=yes,hr-seek=yes",
        target as f64 / 1000.0
    ))
    .expect("numeric start and fixed flags");
    let args = [
        c"loadfile".as_ptr(),
        DIRECT_RESOURCE.as_ptr(),
        c"replace".as_ptr(),
        c"-1".as_ptr(),
        options.as_ptr(),
        ptr::null(),
    ];
    let id = super::cache_seek::loadfile_entry(handle, &fns, &args).filter(|id| *id > before);
    let failure = if id.is_none() { Some(FAILED) } else { None };
    p.hls_reopen.presentation_changed();
    p.hls_reopen.pending = Some(Pending {
        source,
        handle,
        expected: id.unwrap_or(before),
        active_entry: None,
        started: false,
        loaded: false,
        restarted: false,
        frame: false,
        play_when_ready,
        target,
        confirmed_position: shown,
        duration,
        began,
        failure,
        stop_sent: false,
    });
    if failure.is_some() {
        return Err(PlayerError::NotReady);
    }
    Ok(())
}

fn fail(p: &mut MpvPlayer, mut pending: Pending, why: &'static str) -> bool {
    pending.failure = Some(why);
    pending.play_when_ready = false;
    p.frame_decoded = false;
    p.first_direct_frame = false;
    p.snapshot.state = PlayerState::Error;
    // Stop only the currently owned replacement, once. Never let a failed
    // entry start hidden audio or mutate a successor source.
    if !pending.stop_sent
        && p.handle == Some(pending.handle)
        && p.direct
            .as_ref()
            .is_some_and(|d| Arc::ptr_eq(&d.source, &pending.source))
    {
        if let (Some(handle), Some(fns)) = (p.handle, p.fns) {
            let args = [c"stop".as_ptr(), ptr::null()];
            unsafe {
                (fns.mpv_command)(handle, args.as_ptr());
            }
        }
        pending.stop_sent = true;
    }
    p.hls_reopen.pending = Some(pending);
    false
}

/// Advance only from the existing render tick. The target can render before
/// restart; retain that candidate frame, but publish nothing until the exact
/// new entry's lifecycle and settled decoder clock agree. No new window or
/// duplicate playback adapter.
pub(super) fn settle(p: &mut MpvPlayer, sample: Option<&Sample>) -> bool {
    let Some(pending) = p.hls_reopen.pending.take() else {
        return false;
    };
    if p.handle != Some(pending.handle)
        || !p
            .direct
            .as_ref()
            .is_some_and(|d| Arc::ptr_eq(&d.source, &pending.source))
    {
        // This could only be a retired owner's observation. It cannot
        // mutate a successor player, even to mark it failed or stop it.
        return false;
    }
    if pending.failed() {
        let why = pending.failure.unwrap_or(FAILED);
        return fail(p, pending, why);
    }
    let Some((handle, fns)) = p.handle.zip(p.fns) else {
        return fail(p, pending, STALE);
    };
    // A reply batch is only submitted after genuine current output and
    // the exact new entry's START/LOAD/RESTART lifecycle. No property call
    // blocks the current software renderer while that output is pending.
    let Some(sample) = sample else {
        p.hls_reopen.pending = Some(pending);
        return false;
    };
    let paused = sample.paused;
    if paused == Some(false) {
        return fail(p, pending, LOST);
    }
    if sample.entry.is_some_and(|id| id > pending.expected) {
        return fail(p, pending, STALE);
    }
    let actual = sample.position;
    let duration = sample.duration;
    let near = actual.is_some_and(|v| v.abs_diff(pending.target) <= 150);
    if pending.ready_to_sample()
        && sample.entry == Some(pending.expected)
        && near
        && p.hls_geometry_verified
        && paused == Some(true)
        && sample.seeking == Some(false)
        && duration == Some(pending.duration)
        && sample.owned_path == Some(true)
        && sample.seekable == Some(true)
    {
        if pending.source.failure().is_some() {
            return fail(p, pending, FAILED);
        }
        // Resume only the already-authorized intent of the current seek.
        // A later pause updates that intent; no new canonical command.
        if pending.play_when_ready {
            let pause: i32 = 0;
            let rc = unsafe {
                (fns.mpv_set_property)(
                    handle,
                    c"pause".as_ptr(),
                    MPV_FORMAT_FLAG,
                    (&pause as *const i32).cast(),
                )
            };
            if rc != 0 {
                return fail(p, pending, FAILED);
            }
        }
        p.snapshot.state = if pending.play_when_ready {
            PlayerState::Playing
        } else {
            PlayerState::Paused
        };
        p.snapshot.position_ms = actual.expect("exact settled clock");
        p.snapshot.duration_ms = duration;
        p.snapshot.error_message = None;
        p.hls_readback.confirm(*sample);
        p.frame_decoded = true;
        p.first_direct_frame = true;
        // Clear any presentation readback from the unloaded demux, including
        // an attempted early apply while this seek was still pending. The
        // existing device-local ledger revalidates the same preferences.
        p.hls_reopen.presentation_changed();
        return true;
    }
    p.hls_reopen.pending = Some(pending);
    false
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    #[test]
    fn w2_reopen_lifecycle_rejects_old_duplicate_and_lost_events() {
        // Only an admitted generated source; no native handle or seek is
        // involved in this narrow deterministic event-order oracle.
        let origin = crate::media::direct::W2OwnedOrigin::new(1, false, 0, None, None);
        let source = DirectMedia::probe(&origin.url(), origin.route()).unwrap();
        let mut p = Pending {
            source,
            handle: ptr::null_mut(),
            expected: 42,
            active_entry: None,
            started: false,
            loaded: false,
            restarted: false,
            frame: false,
            play_when_ready: false,
            target: 1200,
            confirmed_position: 0,
            duration: 6000,
            began: Instant::now(),
            failure: None,
            stop_sent: false,
        };
        p.observed_entry(41);
        p.observe_loaded();
        p.observe_restart();
        assert!(!p.active() && !p.restarted);
        p.observed_entry(42);
        p.observe_restart(); // no loaded event yet
        assert!(!p.active() && !p.restarted);
        p.observe_loaded();
        p.observe_restart();
        assert!(p.active() && p.restarted);
        p.frame = true;
        p.observed_entry(42); // duplicate start requires fresh loaded/restart/frame
        assert!(!p.active() && !p.restarted && !p.frame);
        p.observed_entry(41);
        p.observe_loaded();
        p.observe_restart();
        assert!(!p.active() && !p.restarted);
        p.observed_entry(42);
        p.observe_loaded();
        let mut old = EndFile {
            _reason: 2,
            _error: 0,
            playlist_entry_id: 41,
        };
        let mut event = Event {
            kind: 7,
            _error: 0,
            _reply_userdata: 0,
            data: (&mut old as *mut EndFile).cast(),
        };
        unsafe {
            observe(&mut p, (&event as *const Event).cast());
        }
        assert!(!p.failed());
        event.kind = 24;
        unsafe {
            observe(&mut p, (&event as *const Event).cast());
        }
        assert_eq!(p.failure, Some(LOST));
        p.failure = None;
        p.observed_entry(43);
        assert_eq!(p.failure, Some(STALE));
    }
}
