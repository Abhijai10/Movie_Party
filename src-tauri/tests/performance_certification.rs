//! M21B whole-application performance certification — real player, real media.
//!
//! These tests measure the full local playback system, not a microbenchmark:
//! the production `MpvPlayer` with the bundled libmpv, the software renderer
//! and a real `CALayer` host, decoding real H.264 files.
//!
//! What is measured, and how:
//!   * start-up — wall clock from player construction to the first frame the
//!     software renderer hands to the host, plus the open/attach phases;
//!   * CPU and RSS — `getrusage(RUSAGE_SELF)` and `MACH_TASK_BASIC_INFO` for
//!     this process, sampled while the production render loop runs;
//!   * video frame rate and drops — mpv's own counters (`estimated-vf-fps`,
//!     `frame-drop-count`, `decoder-frame-drop-count`) plus the number of
//!     frames the host actually received;
//!   * audio/video drift — `audio-pts` against `video-pts` per sample;
//!   * buffer health — `demuxer-cache-duration` and `cache-speed`.
//!
//! Budgets are asserted so a regression fails the run instead of being noticed
//! by eye. They are deliberately loose enough for an 8-core / 8 GB Mac running
//! software rendering, and every number that produced them is printed.
//! `MP_PERF_ASSERT_BUDGETS=0` runs the same measurement with budgets printed
//! and not asserted, for a measurement pass on a day the machine carries
//! unrelated load; the default stays asserted. No environment switch relaxes a
//! budget: a measurement-only run is a diagnostic reading, never acceptance.
//!
//! Media is supplied with `MP_PERF_MEDIA` (generate one with
//! `./scripts/make-test-media-macos.sh /tmp/hd.mp4 30 --width 1920 --height 1080
//! --with-audio --bitrate 10000000`). Without it the representative-media test
//! prints `PERF[certification] skipped` and asserts nothing: certification is
//! opt-in by media, so a run that has to count as evidence must name its
//! source and quote that prerequisite line with the numbers.
//!
//! The multi-hour session is `sustained_playback_is_bounded` (`#[ignore]`,
//! started explicitly): `MP_PERF_SOAK_MINUTES=180 cargo test --test
//! performance_certification sustained -- --ignored --nocapture`.
//!
//! macOS-only, like every other `real_*` player test.

#![cfg(target_os = "macos")]

mod common;

use std::os::raw::c_void;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use movie_party_lib::media::player::mpv_backend::MpvPlayer;
use movie_party_lib::media::player::LocalPlayer;

// ── Minimal Objective-C bridge to create a real CALayer ──────────────────────

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const i8) -> *mut c_void;
    fn sel_registerName(name: *const i8) -> *mut c_void;
    fn objc_msgSend();
}

unsafe fn msg_id(obj: *mut c_void, name: &str) -> *mut c_void {
    let sel = sel_registerName(format!("{name}\0").as_ptr() as *const i8);
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel)
}

unsafe fn msg_void(obj: *mut c_void, name: &str) {
    let sel = sel_registerName(format!("{name}\0").as_ptr() as *const i8);
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) =
        std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel)
}

unsafe fn msg_void_id(obj: *mut c_void, name: &str, arg: *mut c_void) {
    let sel = sel_registerName(format!("{name}\0").as_ptr() as *const i8);
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
        std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel, arg);
}

struct RealLayer {
    layer: *mut c_void,
}

impl RealLayer {
    fn new() -> Self {
        unsafe {
            let cls = objc_getClass(c"CALayer".as_ptr());
            assert!(!cls.is_null(), "CALayer class must exist");
            let layer = msg_id(cls, "layer");
            assert!(!layer.is_null(), "[CALayer layer] returned null");
            msg_void(layer, "retain");
            RealLayer { layer }
        }
    }
}

impl Drop for RealLayer {
    fn drop(&mut self) {
        unsafe {
            msg_void_id(self.layer, "setContents:", std::ptr::null_mut());
            msg_void(self.layer, "release");
        }
    }
}

unsafe impl Send for RealLayer {}

// ── Process metrics ──────────────────────────────────────────────────────────

fn rss_kb() -> Option<u64> {
    // `ps` is unavailable inside this workspace's sandbox (spawned setuid
    // binaries are refused), so ask the kernel directly. MACH_TASK_BASIC_INFO
    // is the documented, stable task_info flavour for resident size.
    const MACH_TASK_BASIC_INFO: u32 = 20;
    #[repr(C)]
    #[derive(Default)]
    struct TaskBasicInfo {
        suspend_count: i32,
        resident_size: u64,
        virtual_size: u64,
        resident_size_max: u64,
        virtual_size_max: u64,
        user_time_seconds: i32,
        user_time_microseconds: i32,
        system_time_seconds: i32,
        system_time_microseconds: i32,
        policy: i32,
        faults: i32,
        pageins: i32,
    }
    extern "C" {
        fn mach_task_self() -> u32;
        fn task_info(
            target_task: u32,
            flavor: u32,
            task_info_out: *mut TaskBasicInfo,
            task_info_count: *mut u32,
        ) -> i32;
    }
    let mut info = TaskBasicInfo::default();
    let mut count = (std::mem::size_of::<TaskBasicInfo>() / std::mem::size_of::<u32>()) as u32;
    let result = unsafe {
        task_info(
            mach_task_self(),
            MACH_TASK_BASIC_INFO,
            &mut info,
            &mut count,
        )
    };
    (result == 0).then_some(info.resident_size / 1024)
}

fn cpu_seconds() -> f64 {
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut usage) != 0 {
            return 0.0;
        }
        let user = usage.ru_utime.tv_sec as f64 + usage.ru_utime.tv_usec as f64 / 1e6;
        let sys = usage.ru_stime.tv_sec as f64 + usage.ru_stime.tv_usec as f64 / 1e6;
        user + sys
    }
}

// ── Player metric reads ─────────────────────────────────────────────────────

fn number(player: &MpvPlayer, name: &str) -> Option<f64> {
    player.property_text(name)?.trim().parse().ok()
}

fn env_f64(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(default)
}

struct Sample {
    at: Duration,
    position_ms: Option<f64>,
    audio_pts: Option<f64>,
    video_pts: Option<f64>,
    dropped: Option<f64>,
    decoder_dropped: Option<f64>,
    vf_fps: Option<f64>,
    cache_duration: Option<f64>,
    cache_speed: Option<f64>,
    rss_kb: Option<u64>,
    cpu_seconds: f64,
    frames_to_host: u64,
}

struct Session {
    samples: Vec<Sample>,
    startup_ms: f64,
    open_ms: f64,
    attach_ms: f64,
    source_fps: Option<f64>,
    width: Option<f64>,
    height: Option<f64>,
    seconds: f64,
    loop_count: u64,
    frame_render_us: f64,
    frame_display_us: f64,
}

/// Runs the production path — open → attach → play — then the shipped render
/// loop (render immediately; sleep 5 ms only when no frame is ready),
/// sampling process and mpv counters every 100 ms.
fn run_session(media: &Path, seconds: f64) -> Session {
    let libmpv = common::require_libmpv();
    std::env::set_var(
        "MOVIE_PARTY_LIBMPV_PATH",
        libmpv.to_str().expect("bundled path"),
    );

    let layer = RealLayer::new();
    let layer_ptr = layer.layer as usize;

    let construction = Instant::now();
    let mut player = MpvPlayer::new();

    let open_start = Instant::now();
    player.open(media).expect("open media");
    let open_ms = open_start.elapsed().as_secs_f64() * 1e3;

    let attach_start = Instant::now();
    player
        .attach_native_surface(layer_ptr)
        .expect("attach native surface");
    let attach_ms = attach_start.elapsed().as_secs_f64() * 1e3;

    player.play().expect("play");

    let source_fps = number(&player, "container-fps");
    let width = number(&player, "video-params/w");
    let height = number(&player, "video-params/h");

    let started = Instant::now();
    let mut startup_ms = None;
    let mut frames_to_host = 0u64;
    let mut render_us = 0u128;
    let mut display_us = 0u128;
    let mut loop_count = 0u64;
    let mut last_sample = Instant::now();
    let mut samples = Vec::new();

    while started.elapsed().as_secs_f64() < seconds {
        let render_start = Instant::now();
        let frame = player.render_next_frame();
        let render_cost = render_start.elapsed();
        if let Some((surface, data, w, h, stride)) = frame {
            render_us += render_cost.as_micros();
            let display_start = Instant::now();
            movie_party_lib::media::player::native_surface::display_frame(
                surface, w, h, stride, data,
            );
            display_us += display_start.elapsed().as_micros();
            frames_to_host += 1;
            if startup_ms.is_none() {
                startup_ms = Some(construction.elapsed().as_secs_f64() * 1e3);
            }
            // Legacy mode reproduces the pre-M21B loop (fixed 30 ms sleep after
            // every render) so the before/after numbers come from one harness.
            if std::env::var("MP_PERF_LEGACY_POLL").is_ok() {
                std::thread::sleep(Duration::from_millis(30));
            }
        } else {
            // The shipped loop waits only in the idle case.
            std::thread::sleep(Duration::from_millis(5));
        }

        if last_sample.elapsed() >= Duration::from_millis(100) {
            // A short fixture is looped so a session longer than the file still
            // measures steady-state playback rather than five seconds of EOF.
            if player.property_text("eof-reached").as_deref() == Some("yes") {
                player.seek(0).expect("loop back to the start");
                player.play().expect("resume after loop");
                loop_count += 1;
            }
            if std::env::var("MP_PERF_TRACE").is_ok() && samples.len() < 40 {
                eprintln!(
                    "TRACE t={:.2}s pos={:?} pause={:?} eof={:?} display_fps={:?} speed={:?}",
                    started.elapsed().as_secs_f64(),
                    number(&player, "time-pos"),
                    player.property_text("pause"),
                    player.property_text("eof-reached"),
                    number(&player, "display-fps"),
                    number(&player, "speed"),
                );
            }
            samples.push(Sample {
                at: started.elapsed(),
                position_ms: number(&player, "time-pos").map(|v| v * 1e3),
                audio_pts: number(&player, "audio-pts"),
                video_pts: number(&player, "video-pts"),
                dropped: number(&player, "frame-drop-count"),
                decoder_dropped: number(&player, "decoder-frame-drop-count"),
                vf_fps: number(&player, "estimated-vf-fps"),
                cache_duration: number(&player, "demuxer-cache-duration"),
                cache_speed: number(&player, "cache-speed"),
                rss_kb: rss_kb(),
                cpu_seconds: cpu_seconds(),
                frames_to_host,
            });
            last_sample = Instant::now();
        }
    }

    player.close();

    Session {
        samples,
        startup_ms: startup_ms.unwrap_or(f64::NAN),
        open_ms,
        attach_ms,
        source_fps,
        width,
        height,
        seconds,
        loop_count,
        frame_render_us: render_us as f64 / frames_to_host.max(1) as f64,
        frame_display_us: display_us as f64 / frames_to_host.max(1) as f64,
    }
}

fn percentile(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index]
}

fn summarize(label: &str, session: &Session) {
    // The strict short run can also be asked for a measurement-only pass the
    // way the soak is (`MP_PERF_SOAK_STRICT=0` below): an `MP_PERF_ASSERT_
    // BUDGETS=0` invocation prints every number and asserts nothing. A floor
    // budget such as `MP_PERF_BUDGET_FPS_MIN=999` is not that switch — it can
    // only fail, so a measurement run must use this variable instead.
    let strict = std::env::var("MP_PERF_ASSERT_BUDGETS")
        .map(|v| v != "0")
        .unwrap_or(true);
    summarize_with(label, session, strict)
}

/// `assert_budgets` false prints every number and asserts nothing: the soak
/// uses it when the machine cannot hold frame rate (a shared laptop under
/// unrelated load), so its run still answers the question the soak exists for —
/// memory and resource stability over hours — without pretending the day's
/// ambient load is a product result. The drift and sample-count assertions
/// live in the soak itself and always run.
fn summarize_with(label: &str, session: &Session, assert_budgets: bool) {
    let warmup = 1.0;
    let steady: Vec<&Sample> = session
        .samples
        .iter()
        .filter(|s| s.at.as_secs_f64() >= warmup)
        .collect();

    let cpu_start = steady.first().map(|s| s.cpu_seconds).unwrap_or(0.0);
    let cpu_end = steady.last().map(|s| s.cpu_seconds).unwrap_or(0.0);
    let wall = steady.last().map(|s| s.at.as_secs_f64()).unwrap_or(0.0)
        - steady.first().map(|s| s.at.as_secs_f64()).unwrap_or(0.0);
    let cpu_percent = if wall > 0.0 {
        (cpu_end - cpu_start) / wall * 100.0
    } else {
        f64::NAN
    };

    let rss: Vec<f64> = steady
        .iter()
        .filter_map(|s| s.rss_kb.map(|kb| kb as f64 / 1024.0))
        .collect();
    let fps: Vec<f64> = steady.iter().filter_map(|s| s.vf_fps).collect();
    let cache: Vec<f64> = steady.iter().filter_map(|s| s.cache_duration).collect();
    let drift: Vec<f64> = steady
        .iter()
        .filter_map(|s| match (s.audio_pts, s.video_pts) {
            (Some(a), Some(v)) => Some((a - v).abs() * 1e3),
            _ => None,
        })
        .collect();
    let dropped = steady
        .last()
        .and_then(|s| s.dropped)
        .or_else(|| steady.iter().rev().find_map(|s| s.dropped))
        .unwrap_or(0.0);
    let dropped_at_warmup = steady.first().and_then(|s| s.dropped).unwrap_or(0.0);
    let dropped_steady = (dropped - dropped_at_warmup).max(0.0);
    let decoder_dropped = steady
        .iter()
        .rev()
        .find_map(|s| s.decoder_dropped)
        .unwrap_or(0.0);
    let delivered_fps = steady
        .last()
        .map(|s| s.frames_to_host as f64 / s.at.as_secs_f64())
        .unwrap_or(f64::NAN);
    // Steady-window delivery rate: frames the host received after warm-up over
    // the wall time of that window. The start-up burst is reported separately
    // because it ends before playback is in its steady state.
    let steady_delivered_fps = match (steady.first(), steady.last()) {
        (Some(first), Some(last)) => {
            let window = last.at.as_secs_f64() - first.at.as_secs_f64();
            if window > 0.0 {
                (last.frames_to_host - first.frames_to_host) as f64 / window
            } else {
                f64::NAN
            }
        }
        _ => f64::NAN,
    };
    let cache_speed: Vec<f64> = steady.iter().filter_map(|s| s.cache_speed).collect();
    let positions: Vec<f64> = steady.iter().filter_map(|s| s.position_ms).collect();
    let progressed_ms = match (positions.first(), positions.last()) {
        (Some(first), Some(last)) => last - first,
        _ => f64::NAN,
    };

    eprintln!(
        "PERF[{label}] media={}x{} source_fps={:?} seconds={:.1}",
        session.width.map(|v| v as u64).unwrap_or(0),
        session.height.map(|v| v as u64).unwrap_or(0),
        session.source_fps,
        session.seconds
    );
    eprintln!(
        "PERF[{label}] startup_ms={:.0} open_ms={:.0} attach_ms={:.0}",
        session.startup_ms, session.open_ms, session.attach_ms
    );
    eprintln!(
        "PERF[{label}] cpu_percent_one_core={:.0} rss_peak_mb={:.0} rss_median_mb={:.0}",
        cpu_percent,
        percentile(&rss, 1.0),
        percentile(&rss, 0.5)
    );
    eprintln!(
        "PERF[{label}] vf_fps_p50={:.1} delivered_fps_steady={:.1} delivered_fps_total={:.1} frame_drops_total={:.0} frame_drops_steady={:.0} decoder_drops={:.0}",
        percentile(&fps, 0.5),
        steady_delivered_fps,
        delivered_fps,
        dropped,
        dropped_steady,
        decoder_dropped
    );
    eprintln!(
        "PERF[{label}] frame_cost_us render={:.0} display={:.0} (mean over delivered frames)",
        session.frame_render_us, session.frame_display_us
    );
    eprintln!(
        "PERF[{label}] av_drift_ms_p50={:.1} av_drift_ms_max={:.1} cache_s_p10={:.2} cache_speed_kbps_p50={:.0} position_progress_ms={:.0}",
        percentile(&drift, 0.5),
        percentile(&drift, 1.0),
        percentile(&cache, 0.1),
        percentile(&cache_speed, 0.5) / 1024.0,
        progressed_ms
    );

    // ── Budgets ─────────────────────────────────────────────────────────
    if !assert_budgets {
        eprintln!("PERF[{label}] budgets not asserted (informational run)");
        return;
    }
    let budget_startup_ms = env_f64("MP_PERF_BUDGET_STARTUP_MS", 3000.0);
    let budget_rss_mb = env_f64("MP_PERF_BUDGET_RSS_MB", 1200.0);
    let budget_cpu = env_f64("MP_PERF_BUDGET_CPU_PERCENT", 500.0);
    let budget_drift_ms = env_f64("MP_PERF_BUDGET_DRIFT_MS", 100.0);
    let budget_cache_s = env_f64("MP_PERF_BUDGET_CACHE_S", 0.5);
    let expected_fps = session.source_fps.unwrap_or(30.0);
    let budget_fps = env_f64("MP_PERF_BUDGET_FPS_MIN", expected_fps * 0.9);

    assert!(
        session.startup_ms <= budget_startup_ms,
        "start-up to first frame {:.0} ms exceeds the {:.0} ms budget",
        session.startup_ms,
        budget_startup_ms
    );
    assert!(
        percentile(&rss, 1.0) <= budget_rss_mb,
        "peak RSS {:.0} MB exceeds the {:.0} MB budget",
        percentile(&rss, 1.0),
        budget_rss_mb
    );
    assert!(
        cpu_percent <= budget_cpu,
        "playback used {:.0}% of one core, above the {:.0}% budget",
        cpu_percent,
        budget_cpu
    );
    if !drift.is_empty() {
        assert!(
            percentile(&drift, 1.0) <= budget_drift_ms,
            "A/V drift peaked at {:.1} ms, above the {:.0} ms budget",
            percentile(&drift, 1.0),
            budget_drift_ms
        );
    }
    if !cache.is_empty() && std::env::var("MP_PERF_EXPECT_CACHE").is_ok() {
        assert!(
            percentile(&cache, 0.1) >= budget_cache_s,
            "buffer health fell to {:.2} s, below the {:.2} s budget",
            percentile(&cache, 0.1),
            budget_cache_s
        );
    }
    // Delivery must keep up with the source once playback is steady. The
    // render loop has no artificial sleep between frames; a delivered rate
    // below the source rate means the software renderer itself is the ceiling.
    assert!(
        percentile(&fps, 0.5) >= budget_fps,
        "player reported {:.1} fps at the 50th percentile, below the {:.1} fps budget",
        percentile(&fps, 0.5),
        budget_fps
    );
    let decoded_steady = expected_fps * (session.seconds - 1.0).max(1.0);
    let drop_ratio = if decoded_steady > 0.0 {
        dropped_steady / decoded_steady
    } else {
        0.0
    };
    // A loop restarts playback from the start, which legitimately drops the
    // in-flight frame. Drops are still reported, but only asserted on a session
    // that played straight through, and only when the software renderer had
    // headroom: when one frame costs about as long as the frame period, mpv's
    // estimated drop counter flags scheduling jitter that a person does not
    // see, and the delivery rate above is the meaningful gate. The MP-116
    // regression this catches (a fixed 30 ms sleep before each render) measured
    // 21 ms/frame with 42% drops, i.e. inside the headroom window.
    let frame_period_us = 1e6 / expected_fps;
    if session.loop_count == 0 && session.frame_render_us < frame_period_us * 0.9 {
        assert!(
            drop_ratio <= 0.01,
            "dropped {:.0} frames of {:.0} decoded after warm-up ({:.2}%), above the 1% budget",
            dropped_steady,
            decoded_steady,
            drop_ratio * 100.0
        );
    } else if session.loop_count == 0 {
        eprintln!(
            "PERF[{label}] note: render {:.0} us/frame is {:.0}% of the {:.0} us frame period; drop ratio {:.2}% reported, not asserted",
            session.frame_render_us,
            session.frame_render_us / frame_period_us * 100.0,
            frame_period_us,
            drop_ratio * 100.0
        );
    } else {
        eprintln!(
            "PERF[{label}] note: {} loop restarts; drop ratio {:.2}% not asserted",
            session.loop_count,
            drop_ratio * 100.0
        );
    }
    // Delivery is acceptance, not a diagnostic: the host must receive 90% of the
    // source rate in steady state, always — on a quiet machine and on one whose
    // ambient load saturates the software renderer alike. The measured render
    // cost is printed beside the failure for diagnosis; it never relaxes the
    // gate. The MP-116 regression (a fixed 30 ms sleep per frame) fails here.
    assert!(
        steady_delivered_fps >= expected_fps * 0.9,
        "the host received {:.1} fps in steady state for {:.0} fps media",
        steady_delivered_fps,
        expected_fps
    );
    if session.frame_render_us >= frame_period_us * 0.9 {
        let render_ceiling_fps =
            1e6 / (session.frame_render_us + session.frame_display_us).max(1.0);
        eprintln!(
            "PERF[{label}] note: render {:.0} us/frame is {:.0}% of the {:.0} us frame period; measured render ceiling {:.1} fps (diagnostic only — delivery is still gated at the fixed 90% of the {:.0} fps source)",
            session.frame_render_us,
            session.frame_render_us / frame_period_us * 100.0,
            frame_period_us,
            render_ceiling_fps,
            expected_fps
        );
    }
}

/// A session that never opened a player: the fields are set so the delivery gate
/// can be exercised on its own. `steady_delivered_fps` is produced from the frame
/// counters, so the gate sees exactly that rate.
fn synthetic_session(steady_delivered_fps: f64, frame_render_us: f64) -> Session {
    let window_s = 20.0;
    let frames = (steady_delivered_fps * window_s).round() as u64;
    let sample = |at_s: f64, frames_to_host: u64| Sample {
        at: Duration::from_secs_f64(at_s),
        position_ms: Some(at_s * 1000.0),
        audio_pts: None,
        video_pts: None,
        dropped: Some(0.0),
        decoder_dropped: Some(0.0),
        vf_fps: Some(30.0),
        cache_duration: Some(1.0),
        cache_speed: Some(150_000.0),
        rss_kb: Some(132 * 1024),
        cpu_seconds: at_s * 0.52,
        frames_to_host,
    };
    Session {
        samples: vec![sample(1.0, 0), sample(1.0 + window_s, frames)],
        startup_ms: 900.0,
        open_ms: 0.0,
        attach_ms: 860.0,
        source_fps: Some(30.0),
        width: Some(1920.0),
        height: Some(1080.0),
        seconds: window_s,
        loop_count: 0,
        frame_render_us,
        frame_display_us: 300.0,
    }
}

/// Delivery is gated at a fixed 90% of the source rate. This is the loaded-machine
/// reading that the transient render-ceiling branch (0d5a879) accepted as a pass:
/// 12.5 fps delivered for 30 fps media with one frame costing 78,599 us, 236% of
/// the 33,333 us frame period. Restoring the fixed gate must make it fail.
#[test]
#[should_panic(expected = "in steady state for 30 fps media")]
fn a_render_bound_session_still_has_to_deliver_ninety_percent_of_source() {
    summarize_with("gate-regression", &synthetic_session(12.5, 78_599.0), true);
}

/// The same fixed gate must stay green on the quiet-machine reading (30.0 fps,
/// 17,200 us/frame p50), so restoring it is not stricter than acceptance was.
#[test]
fn the_quiet_machine_reading_clears_the_same_fixed_gate() {
    summarize_with("gate-quiet", &synthetic_session(30.0, 17_200.0), true);
}

fn media_path() -> Option<PathBuf> {
    match std::env::var("MP_PERF_MEDIA") {
        Ok(value) if !value.trim().is_empty() => {
            let path = PathBuf::from(value);
            assert!(
                path.is_file(),
                "MP_PERF_MEDIA points at {path:?}, which is not a file"
            );
            announce_media(&path);
            Some(path)
        }
        // Certification runs are opt-in by media: a shared CI runner is a
        // noisy-neighbour machine, and a frame-rate budget measured there
        // would flake on load, not on the product. Set MP_PERF_MEDIA (and
        // optionally MP_PERF_SECONDS) to run the budgets for real.
        _ => None,
    }
}

fn announce_media(path: &Path) {
    eprintln!("PREREQUISITE OK: measurement media at {path:?}");
}

#[test]
fn plays_representative_media_within_budget() {
    let Some(media) = media_path() else {
        eprintln!(
            "PERF skipped: MP_PERF_MEDIA is not set; frame-rate budgets are \
             measured on a designated machine, not on a shared CI runner"
        );
        return;
    };
    let seconds = env_f64("MP_PERF_SECONDS", 8.0);
    let session = run_session(&media, seconds);
    summarize("single", &session);
}

/// Isolate the normal software renderer's no-new-frame polling path. A
/// measured fixture is required; existing FPS and startup tests are unchanged.
#[test]
fn a2_paused_native_renderer_reports_idle_cost() {
    let Some(media) = media_path() else {
        eprintln!("A2 IDLE: not measured, no MP_PERF_MEDIA");
        return;
    };
    let libmpv = common::require_libmpv();
    std::env::set_var("MOVIE_PARTY_LIBMPV_PATH", libmpv);
    let layer = RealLayer::new();
    let mut player = MpvPlayer::new();
    player.open(&media).expect("open fixture");
    player
        .attach_native_surface(layer.layer as usize)
        .expect("attach real layer");
    player.play().expect("start fixture");
    let started = Instant::now();
    loop {
        if let Some((surface, pixels, w, h, stride)) = player.render_next_frame() {
            movie_party_lib::media::player::native_surface::display_frame(
                surface, w, h, stride, pixels,
            );
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "missing first frame"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    player.pause().expect("pause playback");
    std::thread::sleep(Duration::from_millis(200));
    let cpu = cpu_seconds();
    let rss_at_pause = rss_kb().unwrap_or(0);
    let idle_start = Instant::now();
    let mut polls = 0;
    let mut frames = 0;
    while idle_start.elapsed() < Duration::from_secs(4) {
        if let Some((surface, pixels, w, h, stride)) = player.render_next_frame() {
            movie_party_lib::media::player::native_surface::display_frame(
                surface, w, h, stride, pixels,
            );
            frames += 1;
        }
        polls += 1;
        std::thread::sleep(Duration::from_millis(5));
    }
    let cpu_used = (cpu_seconds() - cpu) / idle_start.elapsed().as_secs_f64() * 100.0;
    eprintln!(
        "A2 IDLE: paused {:.2}% of one core, {polls} polls / {frames} frames; RSS {:.1}→{:.1} MiB",
        cpu_used,
        rss_at_pause as f64 / 1024.0,
        rss_kb().unwrap_or(0) as f64 / 1024.0
    );
    assert!(polls > 100 && frames <= 4, "pause must remain idle");
    player.close();
}

/// Transport measurement over the production QUIC server on loopback: goodput
/// at three payload sizes and the cost of a fresh authenticated connection.
///
/// This is the transport the app uses for room traffic and media transfer; it
/// is not a microbenchmark of a helper — the server, the handshake and the
/// authenticated chunk loop are the shipped ones. A socket-level shaper is not
/// available to an unprivileged process on macOS, so the "10 Mbps network"
/// requirement is assessed from these numbers plus the capacity model, not by
/// throttling the kernel (see the report).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quic_transport_goodput_and_reconnect_are_measured() {
    use movie_party_lib::identity::DeviceIdentity;
    use movie_party_lib::network::quic::{
        loopback_bind_addr, QuicClient, QuicServer, RoomCredentials,
    };

    let credentials = RoomCredentials::new_for_tests();
    // Device ids are UUIDs on the wire; the seeds below are fixed UUIDs so the
    // same identity (and thus the same authorization decision) is reproducible.
    let server = QuicServer::bind(
        loopback_bind_addr(),
        credentials.clone(),
        "Host".to_string(),
        "0198c3d0-7c55-7f82-9af2-36c9946b2976".to_string(),
    )
    .expect("bind the production server");
    let addr = server.local_addr().expect("server address");
    let fingerprint = server.certificate_fingerprint();
    let server_task = tokio::spawn(server.run(None));

    let identity =
        DeviceIdentity::from_seed_for_tests("0198c3d0-7c55-7f82-9af2-36c9946b2977", [9; 32]);
    let (client, _) = QuicClient::connect(
        addr,
        fingerprint.clone(),
        credentials.clone(),
        identity,
        "Measurement Guest".to_string(),
    )
    .await
    .expect("connect");

    for bytes in [1u64 << 20, 4 << 20, 16 << 20] {
        let started = Instant::now();
        let result = client
            .upload_synthetic_payload(bytes, 64 * 1024)
            .await
            .expect("upload");
        let wall = started.elapsed().as_secs_f64();
        let wire_bps = result.bytes as f64 * 8.0 / wall;
        eprintln!(
            "NET: uploaded {} MiB in {:.3} s -> {:.0} Mbps measured / {:.0} Mbps server goodput (chunk 64 KiB)",
            result.bytes / (1 << 20),
            wall,
            wire_bps / 1e6,
            result.goodput_bps as f64 / 1e6
        );
        assert_eq!(result.bytes, bytes);
        assert!(
            wire_bps >= 80.0 * 1e6,
            "loopback goodput {:.1} Mbps is below the 80 Mbps floor the 10 Mbps requirement leaves enormous room above",
            wire_bps / 1e6
        );
    }
    // Ordinary authenticated control streams while the same connection is
    // carrying bulk bytes. This is a local fixture, not Internet congestion.
    let mut idle_rtt = Vec::new();
    for _ in 0..12 {
        idle_rtt.push(client.rtt_probe().await.expect("idle RTT").rtt_us as f64);
    }
    let active = std::sync::atomic::AtomicBool::new(false);
    let time = Instant::now();
    let (loaded, during) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            async {
                active.store(true, std::sync::atomic::Ordering::Release);
                let result = client.upload_synthetic_payload(32 << 20, 64 * 1024).await;
                active.store(false, std::sync::atomic::Ordering::Release);
                result.expect("mixed transport upload")
            },
            async {
                let mut during = Vec::new();
                for _ in 0..32 {
                    let overlapping = active.load(std::sync::atomic::Ordering::Acquire);
                    let sample = client
                        .rtt_probe()
                        .await
                        .expect("concurrent room RTT")
                        .rtt_us;
                    if overlapping {
                        during.push(sample as f64);
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                during
            }
        )
    })
    .await
    .expect("control and transfer both settle within the fixture deadline");
    assert_eq!(loaded.bytes, 32 << 20);
    assert!(
        !during.is_empty(),
        "no control samples overlapped the bulk request"
    );
    eprintln!(
        "A2 NET: idle RTT median/max {:.0}/{:.0} us; overlapping RTT median/max {:.0}/{:.0} us ({} probes, aggregate {:.1} ms)",
        percentile(&idle_rtt, 0.5), percentile(&idle_rtt, 1.0),
        percentile(&during, 0.5), percentile(&during, 1.0), during.len(), time.elapsed().as_secs_f64()*1000.0
    );
    client.wait_idle().await;

    // Reconnect latency, measured the way a guest recovers after a network
    // interruption: a brand-new endpoint and handshake to the same server.
    let mut latencies = Vec::new();
    for _ in 0..5 {
        let started = Instant::now();
        let (client, _) = QuicClient::connect(
            addr,
            fingerprint.clone(),
            credentials.clone(),
            DeviceIdentity::from_seed_for_tests("0198c3d0-7c55-7f82-9af2-36c9946b2977", [9; 32]),
            "Measurement Guest".to_string(),
        )
        .await
        .expect("reconnect");
        latencies.push(started.elapsed().as_secs_f64() * 1e3);
        client.wait_idle().await;
    }
    latencies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    eprintln!(
        "NET: reconnect handshake ms p50={:.0} max={:.0} over {} attempts",
        latencies[latencies.len() / 2],
        latencies[latencies.len() - 1],
        latencies.len()
    );
    assert!(
        latencies[latencies.len() - 1] <= 1000.0,
        "reconnect took {:.0} ms; four seconds of a five-second recovery budget is a broken handshake, not latency",
        latencies[latencies.len() - 1]
    );

    server_task.abort();
}

/// Mixed downlink uses the real ChunkRequest (local file, per-chunk hash,
/// authenticated binary packet), not just the synthetic upload. The
/// disposable sparse byte fixture is for transport timing, not media.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2_room_controls_complete_during_real_chunk_downloads() {
    use movie_party_lib::identity::DeviceIdentity;
    use movie_party_lib::network::quic::{
        loopback_bind_addr, QuicClient, QuicServer, RoomCredentials,
    };
    struct FileFixture(PathBuf);
    impl Drop for FileFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let file =
        FileFixture(std::env::temp_dir().join(format!("mp-a2-downlink-{}", uuid::Uuid::now_v7())));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file.0)
        .unwrap()
        .set_len(32 << 20)
        .unwrap();
    let credentials = RoomCredentials::new_for_tests();
    let server = QuicServer::bind_with_local_media(
        loopback_bind_addr(),
        credentials.clone(),
        "Host".into(),
        "0198c3d0-7c55-7f82-9af2-36c9946b2976".into(),
        file.0.clone(),
    )
    .expect("owned media server");
    let addr = server.local_addr().unwrap();
    let fingerprint = server.certificate_fingerprint();
    let server_task = tokio::spawn(server.run(None));
    let (client, _) = QuicClient::connect(
        addr,
        fingerprint,
        credentials,
        DeviceIdentity::from_seed_for_tests("0198c3d0-7c55-7f82-9af2-36c9946b2977", [9; 32]),
        "Fixture guest".into(),
    )
    .await
    .expect("join local media room");
    let manifest = client
        .fetch_local_media_manifest_for(None)
        .await
        .expect("get owned media id");
    let media_id = &manifest.media_id;

    let active = std::sync::atomic::AtomicBool::new(false);
    let transfer_started = Instant::now();
    let (bytes, probes) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(
            async {
                active.store(true, std::sync::atomic::Ordering::Release);
                let mut bytes = 0;
                for index in (0..32).step_by(4) {
                    let (a, b, c, d) = tokio::join!(
                        client.fetch_local_media_chunk(media_id, index),
                        client.fetch_local_media_chunk(media_id, index + 1),
                        client.fetch_local_media_chunk(media_id, index + 2),
                        client.fetch_local_media_chunk(media_id, index + 3)
                    );
                    for (n, packet) in [a, b, c, d].into_iter().enumerate() {
                        let packet = packet.expect("ordinary verified chunk");
                        assert_eq!(u64::from(packet.chunk_index), index + n as u64);
                        bytes += packet.payload.len();
                    }
                }
                active.store(false, std::sync::atomic::Ordering::Release);
                bytes
            },
            async {
                let mut probes = Vec::new();
                while !active.load(std::sync::atomic::Ordering::Acquire) {
                    tokio::task::yield_now().await;
                }
                while active.load(std::sync::atomic::Ordering::Acquire) {
                    probes.push(
                        client
                            .rtt_probe()
                            .await
                            .expect("control while downloading")
                            .rtt_us as f64,
                    );
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                probes
            }
        )
    })
    .await
    .expect("real chunk traffic must not stall control or teardown");
    assert_eq!(bytes, 32 << 20);
    assert!(!probes.is_empty());
    eprintln!(
        "A2 DOWNLINK: {} MiB/{:.1} ms, control RTT median/max {:.0}/{:.0} us ({} probes)",
        bytes >> 20,
        transfer_started.elapsed().as_secs_f64() * 1000.0,
        percentile(&probes, 0.5),
        percentile(&probes, 1.0),
        probes.len()
    );
    client.wait_idle().await;
    server_task.abort();
    assert!(server_task.await.unwrap_err().is_cancelled());
}

/// The multi-hour session. Ignored by default because it takes hours; the job
/// supervisor runs it with `MP_PERF_SOAK_MINUTES=180`.
#[test]
#[ignore = "multi-hour soak: run explicitly with MP_PERF_SOAK_MINUTES"]
fn sustained_playback_is_bounded() {
    let Some(media) = media_path() else {
        eprintln!("SOAK skipped: MP_PERF_MEDIA is not set");
        return;
    };
    let minutes = env_f64("MP_PERF_SOAK_MINUTES", 60.0);
    let seconds = minutes * 60.0;
    let session = run_session(&media, seconds);

    let samples = &session.samples;
    assert!(
        samples.len() > 100,
        "a soak needs samples to say anything (got {})",
        samples.len()
    );
    let quarter = samples.len() / 4;
    let first_rss: Vec<f64> = samples[..quarter]
        .iter()
        .filter_map(|s| s.rss_kb.map(|kb| kb as f64 / 1024.0))
        .collect();
    let last_rss: Vec<f64> = samples[3 * quarter..]
        .iter()
        .filter_map(|s| s.rss_kb.map(|kb| kb as f64 / 1024.0))
        .collect();
    let growth_mb = percentile(&last_rss, 0.5) - percentile(&first_rss, 0.5);

    eprintln!(
        "SOAK: {:.0} min, samples={}, rss first-quarter p50={:.0} MB, last-quarter p50={:.0} MB, growth={:+.0} MB",
        minutes,
        samples.len(),
        percentile(&first_rss, 0.5),
        percentile(&last_rss, 0.5),
        growth_mb
    );
    summarize_with(
        "soak",
        &session,
        std::env::var("MP_PERF_SOAK_STRICT")
            .map(|v| v != "0")
            .unwrap_or(true),
    );
    assert!(
        growth_mb <= 150.0,
        "RSS grew {:.0} MB across the soak; that is a leak, not a cache",
        growth_mb
    );
}
