//! Ordinary finite-HLS seek frame evidence, independent of room commands.
//! Pinned mpv v0.41 resets its video output queue before emitting SEEK;
//! PLAYBACK_RESTART and raw seeking=false identify decoder settlement, not
//! software-render success. Never qualify a redraw or an older frame.
use super::hls_readback::{Readback, Sample};
use super::{mpv_get_double, MpvEvent, MpvFns, MpvHandle, MpvRenderParam};
use std::ffi::{c_int, c_void};
use std::time::{Duration, Instant};

pub(super) const FRAME_TOLERANCE_MS: u64 = 150;
pub(super) const SEEK_LIMIT: Duration = Duration::from_secs(5);
const MAX_EVENTS: usize = 64;

// Isolated generated-fixture diagnostics only. Never subscribe to native
// verbose logs or disclose media, source addresses or user state.
#[cfg(test)]
pub(super) fn trace_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("MP_W2_CURRENT_FRAME_TRACE").is_some())
}
#[cfg(test)]
pub(super) fn trace(message: impl FnOnce() -> String) {
    static RECORDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    if trace_enabled() && RECORDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 1024 {
        eprintln!("W2 current frame trace {}", message());
    }
}

// Isolated fixture-only low-overhead causal ring. No formatting, logging,
// pixel digest, or synchronous native properties while output is live.
#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) struct Record {
    kind: &'static str,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    flags: Option<(u64, i64)>,
    sample: Option<Sample>,
    purpose: Option<super::hls_readback::Purpose>,
}
#[cfg(test)]
impl Record {
    pub fn new(kind: &'static str, a: u64, b: u64, c: u64, d: u64) -> Self {
        Self {
            kind,
            a,
            b,
            c,
            d,
            flags: None,
            sample: None,
            purpose: None,
        }
    }
    fn flags(mut self, flags: Option<(u64, i64)>) -> Self {
        self.flags = flags;
        self
    }
    pub fn sample(mut self, sample: Sample) -> Self {
        self.sample = Some(sample);
        self
    }
    pub fn purpose(mut self, purpose: super::hls_readback::Purpose) -> Self {
        self.purpose = Some(purpose);
        self
    }
}
#[cfg(test)]
type RingBuffer = std::sync::Mutex<(std::collections::VecDeque<Record>, u64)>;
#[cfg(test)]
static RING_CONTENDED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
fn ring_data() -> Option<&'static RingBuffer> {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static BUFFER: std::sync::OnceLock<RingBuffer> = std::sync::OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var_os("MP_W2_CURRENT_FRAME_RING").is_some()) {
        return None;
    }
    Some(BUFFER.get_or_init(|| {
        std::sync::Mutex::new((std::collections::VecDeque::with_capacity(2048), 0))
    }))
}
#[cfg(test)]
pub(super) fn ring_begin() {
    let _ = ring_data();
}
#[cfg(test)]
pub(super) fn ring_enabled() -> bool {
    ring_data().is_some()
}
#[cfg(test)]
pub(super) fn ring(record: Record) {
    if let Some(buffer) = ring_data() {
        if let Ok(mut data) = buffer.try_lock() {
            if data.0.len() == 2048 {
                data.0.pop_front();
                data.1 += 1;
            }
            data.0.push_back(record);
        } else {
            RING_CONTENDED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}
#[cfg(test)]
pub(super) fn ring_dump() {
    if let Some(buffer) = ring_data() {
        if let Ok(mut data) = buffer.lock() {
            eprintln!(
                "W2 low-overhead ring terminal records={} displaced={} contention={}",
                data.0.len(),
                data.1,
                RING_CONTENDED.load(std::sync::atomic::Ordering::Relaxed)
            );
            for r in data.0.drain(..) {
                eprintln!(
                    "W2 ring {} a={} b={} c={} d={} flags={:?} sample={:?} purpose={:?}",
                    r.kind, r.a, r.b, r.c, r.d, r.flags, r.sample, r.purpose
                );
            }
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    pub epoch: u64,
    pub pending: Option<Pending>,
    #[cfg(test)]
    pub trace_label: &'static str,
}
impl State {
    pub(super) fn retire(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.pending = None;
    }
    pub(super) fn begin(&mut self, target_ms: u64) {
        self.retire();
        #[cfg(test)]
        ring(Record::new(
            "seek-begin-epoch-target",
            self.epoch,
            target_ms,
            0,
            0,
        ));
        #[cfg(test)]
        trace(|| {
            format!(
                "owner={} begin epoch={} target={target_ms}",
                self.trace_label, self.epoch
            )
        });
        self.pending = Some(Pending {
            target_ms,
            started: false,
            restarted: false,
            invalid: false,
            rendered: None,
            near_playing: None,
            cache_correction: None,
            corrected_deadline: None,
            #[cfg(test)]
            label: self.trace_label,
            #[cfg(all(test, target_os = "macos"))]
            observed_seek_starts_for_test: 0,
        });
    }
    pub(super) fn cancel_cache_correction(&mut self) {
        if let Some(pending) = self.pending.as_mut() {
            pending.cache_correction = None;
        }
    }
    pub(super) fn begin_corrected(&mut self, target_ms: u64, original_deadline: Instant) {
        self.begin(target_ms);
        if let Some(pending) = self.pending.as_mut() {
            pending.corrected_deadline = Some(original_deadline);
        }
    }
}

pub(super) struct Pending {
    target_ms: u64,
    pub started: bool,
    restarted: bool,
    pub invalid: bool,
    rendered: Option<Instant>,
    near_playing: Option<(u64, Instant)>,
    pub(super) cache_correction: Option<super::HlsCacheCorrection>,
    corrected_deadline: Option<Instant>,
    #[cfg(test)]
    label: &'static str,
    #[cfg(all(test, target_os = "macos"))]
    observed_seek_starts_for_test: u64,
}
impl Pending {
    pub(super) fn observe(&mut self, kind: c_int) {
        #[cfg(test)]
        if matches!(kind, 6 | 7 | 8 | 17 | 20 | 21 | 24) {
            ring(Record::new(
                "seek-event-target-kind-started-restarted",
                self.target_ms,
                kind as u64,
                self.started as u64,
                self.restarted as u64,
            ));
        }
        #[cfg(test)]
        if matches!(kind, 6 | 7 | 8 | 20 | 21 | 24) {
            trace(|| {
                format!(
                    "owner={} event={kind} target={} started={} restarted={} invalid={} retained={:?}",
                    self.label,
                    self.target_ms,
                    self.started,
                    self.restarted,
                    self.invalid,
                    self.rendered.is_some()
                )
            });
        }
        match kind {
            // Each newer actual reset invalidates all earlier frame evidence,
            // even if libmpv coalesced absolute seek commands.
            20 => {
                #[cfg(all(test, target_os = "macos"))]
                {
                    self.observed_seek_starts_for_test =
                        self.observed_seek_starts_for_test.saturating_add(1);
                }
                self.started = true;
                self.restarted = false;
                self.rendered = None;
                self.near_playing = None;
            }
            21 if self.started => self.restarted = true,
            // A file change or dropped event cannot prove the ordinary
            // current-entry seek. The same-owner reopen has its own exact
            // playlist entry lifecycle and never uses this witness.
            6 | 7 | 24 => {
                self.invalid = true;
                self.cache_correction = None;
            }
            _ => {}
        }
    }
    pub(super) fn rendered(&mut self) {
        if self.started && !self.invalid {
            self.rendered = Some(Instant::now());
        }
    }
    pub(super) fn target_ms(&self) -> u64 {
        self.target_ms
    }

    // A native matched reset/restart may settle the clock after its
    // queued video output was discarded. This is eligibility, NEVER proof.
    pub(super) fn missing_current_render(&self) -> bool {
        self.started
            && self.restarted
            && !self.invalid
            && self.rendered.is_none()
            && self.corrected_deadline.is_none()
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn observed_seek_starts_for_test(&self) -> u64 {
        self.observed_seek_starts_for_test
    }

    pub(super) fn ready_to_sample(&self) -> bool {
        self.started
            && self.restarted
            && !self.invalid
            && self.rendered.is_some()
            && self
                .corrected_deadline
                .is_none_or(|deadline| Instant::now() < deadline)
    }

    #[cfg(test)]
    pub(super) fn trace_phase(&self) -> String {
        format!(
            "target={} started={} restarted={} invalid={} retained={:?}",
            self.target_ms,
            self.started,
            self.restarted,
            self.invalid,
            self.rendered.is_some()
        )
    }
    pub(super) fn invalidate_sample(&mut self) {
        self.near_playing = None;
    }
    pub(super) fn settled(&mut self, sample: &Sample, current: bool) -> bool {
        if !self.ready_to_sample() || sample.seeking != Some(false) || sample.paused.is_none() {
            return false;
        }
        let Some(pos) = sample.position else {
            return false;
        };
        let near = pos.abs_diff(self.target_ms) <= FRAME_TOLERANCE_MS;
        // The corrected frame must be current and near within the
        // ORIGINAL budget; no extrapolation from a previous sample.
        if self.corrected_deadline.is_some() || sample.paused == Some(true) {
            return current && near;
        }
        // Actual previous current-generation rendered output can establish
        // a near playing clock, never qualify by itself after new output.
        if near {
            self.near_playing = Some((pos, Instant::now()));
        }
        if !current {
            return false;
        }
        near || self.near_playing.is_some_and(|(old, at)| {
            pos >= old.saturating_sub(FRAME_TOLERANCE_MS)
                && pos.saturating_sub(old)
                    <= ((at.elapsed().as_millis().min(u64::MAX as u128)) as u64)
                        .saturating_add(FRAME_TOLERANCE_MS)
        })
    }
}

pub(super) fn clock_ms(handle: MpvHandle, fns: &MpvFns) -> Option<u64> {
    unsafe { mpv_get_double(handle, fns, "time-pos") }
        .filter(|p| p.is_finite() && *p >= 0.0)
        .map(|p| (p * 1000.0) as u64)
}

// The first field of the pinned C mpv_event is its integer event ID. The
// value is valid only until the next native wait on this same handle.
pub(super) unsafe fn event_kind(event: MpvEvent) -> Option<c_int> {
    event.cast::<c_int>().as_ref().copied()
}

// Bound the old event drain before submission. No queued pre-admission
// restart may become evidence of a newly requested frame.
pub(super) fn drain_old(handle: MpvHandle, fns: &MpvFns, readback: &mut Readback) -> Option<bool> {
    let mut geometry_changed = false;
    for _ in 0..MAX_EVENTS {
        let event = unsafe { (fns.mpv_wait_event)(handle, 0.0) };
        readback.consume(event);
        #[cfg(test)]
        unsafe {
            super::w2_seek_diagnostic::record_one(event);
        }
        #[cfg(test)]
        if let Some(k @ (6 | 7 | 8 | 20 | 21 | 24)) = unsafe { event_kind(event) } {
            trace(|| format!("pre-admission drained event={k}"));
        }
        match unsafe { event_kind(event) } {
            Some(0) => return Some(geometry_changed),
            Some(17) => geometry_changed = true,
            Some(6) if super::hls_readback::start_entry(event) != readback.entry => return None,
            Some(24) | None => return None,
            _ => {}
        }
    }
    None
}

// Already sampled a settled current paused frame. A newly queued
// lifecycle or geometry event invalidates that exact cache witness.
pub(super) fn drain_before_cache_correction(
    handle: MpvHandle,
    fns: &MpvFns,
    readback: &mut Readback,
) -> bool {
    for _ in 0..MAX_EVENTS {
        let event = unsafe { (fns.mpv_wait_event)(handle, 0.0) };
        readback.consume(event);
        match unsafe { event_kind(event) } {
            Some(0) => return !readback.invalid,
            Some(6 | 7 | 17 | 20 | 21 | 24) | None => return false,
            _ => {}
        }
    }
    false
}

#[repr(C)]
struct FrameInfo {
    flags: u64,
    target_time: i64,
}

// Additional test-only read of the public render ABI. No core property
// call, no logging or mutation until after the actual software render.
#[cfg(test)]
pub(super) fn critical_trace_flags(fns: &MpvFns, ctx: *mut c_void) -> Option<(u64, i64)> {
    let mut info = FrameInfo {
        flags: 0,
        target_time: 0,
    };
    let rc = unsafe {
        fns.mpv_render_context_get_info?(
            ctx,
            MpvRenderParam {
                type_: 11,
                data: (&mut info as *mut FrameInfo).cast(),
            },
        )
    };
    (rc == 0).then_some((info.flags, info.target_time))
}

#[cfg(test)]
pub(super) fn synthetic_bgr_digest(
    buf: &[u8],
    w: usize,
    h: usize,
    stride: usize,
) -> Option<String> {
    use sha2::{Digest, Sha256};
    // This diagnostic is only for the small, owned generated fixture.
    // Ignore undefined BGR0 padding and do not export image contents.
    if w == 0
        || h == 0
        || w > 640
        || h > 480
        || stride < w * 4
        || buf.len() < stride.checked_mul(h)?
    {
        return None;
    }
    let mut visible = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        let (pixels, remainder) = buf[y * stride..y * stride + w * 4].as_chunks::<4>();
        if !remainder.is_empty() {
            return None;
        }
        for px in pixels {
            visible.extend_from_slice(&px[..3]);
        }
    }
    Some(format!("{:x}", Sha256::digest(visible)))
}

// render_context_render can redraw its prior image. Require the pinned
// next-frame info to identify actual new video output, not redraw/repeat.
// Optional symbol lookup preserves all ordinary-format backends unchanged;
// its absence on an HLS path cannot be called a verified frame.
pub(super) fn fresh_queued(fns: &MpvFns, ctx: *mut c_void) -> Option<bool> {
    let get_info = fns.mpv_render_context_get_info?;
    let mut info = FrameInfo {
        flags: 0,
        target_time: 0,
    };
    let rc = unsafe {
        get_info(
            ctx,
            MpvRenderParam {
                type_: 11,
                data: (&mut info as *mut FrameInfo).cast(),
            },
        )
    };
    #[cfg(test)]
    ring(
        Record::new("fresh-queued-get-info", rc as u64, 0, 0, 0)
            .flags(Some((info.flags, info.target_time))),
    );
    (rc == 0).then(|| new_frame_flags(info.flags))
}

// The lost-output recovery path must not query any synchronous native
// property when ANY PRESENT (including REDRAW or REPEAT) is queued.
pub(super) fn queue_empty(fns: &MpvFns, ctx: *mut c_void) -> Option<bool> {
    let get_info = fns.mpv_render_context_get_info?;
    let mut info = FrameInfo {
        flags: 0,
        target_time: 0,
    };
    let rc = unsafe {
        get_info(
            ctx,
            MpvRenderParam {
                type_: 11,
                data: (&mut info as *mut FrameInfo).cast(),
            },
        )
    };
    (rc == 0).then_some(info.flags & 1 == 0)
}

pub(super) fn new_render_frame(fns: &MpvFns, ctx: *mut c_void) -> bool {
    let Some(get_info) = fns.mpv_render_context_get_info else {
        return false;
    };
    let mut info = FrameInfo {
        flags: 0,
        target_time: 0,
    };
    let rc = unsafe {
        get_info(
            ctx,
            MpvRenderParam {
                type_: 11,
                data: (&mut info as *mut FrameInfo).cast(),
            },
        )
    };
    #[cfg(test)]
    trace(|| {
        format!(
            "get_info rc={rc} nextFlags=0x{:x} targetTime={} acceptedNew={}",
            info.flags,
            info.target_time,
            rc == 0 && new_frame_flags(info.flags)
        )
    });
    #[cfg(test)]
    ring(
        Record::new("new-render-frame-get-info", rc as u64, 0, 0, 0)
            .flags(Some((info.flags, info.target_time))),
    );
    rc == 0 && new_frame_flags(info.flags)
}
fn new_frame_flags(flags: u64) -> bool {
    flags & 1 != 0 && flags & 6 == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_output_eligibility_requires_matching_reset_restart_and_no_frame() {
        let mut state = State::default();
        state.begin(1000);
        let pending = state.pending.as_mut().unwrap();
        assert!(!pending.missing_current_render());
        pending.observe(21);
        assert!(!pending.missing_current_render());
        pending.observe(20);
        assert!(!pending.missing_current_render());
        pending.observe(21);
        assert!(pending.missing_current_render());
        assert!(!pending.ready_to_sample());
        pending.rendered();
        assert!(!pending.missing_current_render());
        pending.observe(20);
        assert!(!pending.missing_current_render());
        pending.observe(21);
        assert!(pending.missing_current_render());
        pending.observe(24);
        assert!(!pending.missing_current_render());
        state.begin_corrected(1000, Instant::now() + SEEK_LIMIT);
        let corrected = state.pending.as_mut().unwrap();
        corrected.observe(20);
        corrected.observe(21);
        assert!(!corrected.missing_current_render());
    }

    #[test]
    fn genuine_render_flags_refuse_repeated_redraw_or_previous_frame() {
        assert!(new_frame_flags(1));
        assert!(new_frame_flags(1 | 8));
        for _ in 0..32 {
            for flags in [0, 2, 4, 1 | 2, 1 | 4, 1 | 2 | 4, 1 | 8 | 2] {
                assert!(!new_frame_flags(flags));
            }
        }
    }
    #[test]
    fn actual_current_sample_required_and_playing_elapsed_bound_needs_near_evidence() {
        let mut s = State::default();
        s.begin(1000);
        let p = s.pending.as_mut().unwrap();
        p.observe(20);
        p.rendered();
        p.observe(21);
        let sample = Sample {
            position: Some(1000),
            seeking: Some(false),
            paused: Some(true),
            ..Default::default()
        };
        assert!(!p.settled(&sample, false));
        assert!(p.settled(&sample, true));
        let far = Sample {
            position: Some(1200),
            paused: Some(false),
            ..sample
        };
        assert!(!p.settled(&far, true));
        let playing = Sample {
            paused: Some(false),
            ..sample
        };
        assert!(!p.settled(&playing, false));
        p.near_playing = Some((1000, Instant::now() - std::time::Duration::from_millis(60)));
        assert!(p.settled(&far, true));
        p.invalidate_sample();
        assert!(!p.settled(&far, true));
        p.observe(20);
        assert!(!p.settled(&sample, true));
    }
    #[test]
    fn corrected_seek_requires_fresh_exact_frame_before_original_deadline_and_no_new_permit() {
        let mut state = State::default();
        let target = 1000;
        let deadline = Instant::now() + SEEK_LIMIT;
        state.begin_corrected(target, deadline);
        let p = state.pending.as_mut().unwrap();
        assert!(p.cache_correction.is_none());
        assert_eq!(p.corrected_deadline, Some(deadline));
        let sample = Sample {
            position: Some(target),
            seeking: Some(false),
            paused: Some(true),
            ..Default::default()
        };
        p.observe(21);
        p.rendered();
        assert!(!p.settled(&sample, true));
        p.observe(20);
        p.rendered();
        p.observe(21);
        assert!(!p.settled(&sample, false));
        assert!(p.settled(&sample, true));
        assert!(p.settled(
            &Sample {
                position: Some(target + FRAME_TOLERANCE_MS),
                ..sample
            },
            true
        ));
        let far_playing = Sample {
            position: Some(target + FRAME_TOLERANCE_MS + 1),
            paused: Some(false),
            ..sample
        };
        p.near_playing = Some((target, Instant::now() - Duration::from_millis(50)));
        assert!(!p.settled(&far_playing, true));
        // A subsequent expiry must not use retained exact output or renew
        // the original deadline. New ordinary seek/retire owns a new epoch.
        p.corrected_deadline = Some(Instant::now() - Duration::from_millis(1));
        assert!(!p.ready_to_sample());
        assert!(!p.settled(&sample, true));
        assert!(p.cache_correction.is_none());
        let prior = state.epoch;
        state.begin(4000);
        assert_ne!(state.epoch, prior);
        assert!(state.pending.as_ref().unwrap().corrected_deadline.is_none());
        state.retire();
        assert!(state.pending.is_none());
    }

    #[test]
    fn current_epoch_requires_seek_before_restart_and_retires_old_frame_evidence() {
        let mut s = State::default();
        s.begin(1000);
        let first = s.epoch;
        let p = s.pending.as_mut().unwrap();
        p.observe(21);
        assert!(!p.restarted && !p.started);
        p.observe(20);
        p.observe(21);
        assert!(p.started && p.restarted);
        p.rendered = Some(Instant::now());
        p.observe(20);
        assert!(p.started && !p.restarted && p.rendered.is_none());
        s.begin(4000);
        assert_ne!(s.epoch, first);
        let p = s.pending.as_mut().unwrap();
        p.observe(21);
        assert!(!p.started && !p.restarted && p.rendered.is_none());
        p.observe(20);
        p.observe(24);
        assert!(p.invalid);
        s.retire();
        assert!(s.pending.is_none());
    }
}
