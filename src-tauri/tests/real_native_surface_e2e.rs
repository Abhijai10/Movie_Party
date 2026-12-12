//! Real native-surface end-to-end validation using the production MpvPlayer
//! with bundled libmpv, SW render API, and a real CALayer.
//!
//! Exercises the exact production path:
//!   MpvPlayer::open → attach_native_surface → play →
//!   render_next_frame → display_frame → CALayer contents
//!
//! macOS-only.
//!
//! Prerequisites (the bundled runtime and the committed fixture) are enforced
//! by `common::require_*`. They used to be checked with `if !exists { return }`,
//! which `cargo test` reported as `ok` — a pass that executed no assertions at
//! all. A missing prerequisite now fails loudly. See BATCH5_REPORT.md.

#![cfg(target_os = "macos")]

mod common;

use std::os::raw::c_void;
use std::time::{Duration, Instant};

use movie_party_lib::media::player::mpv_backend::MpvPlayer;
use movie_party_lib::media::player::{LocalPlayer, PlayerError};

// ── Minimal Objective-C bridge to create a real CALayer ──────────────────────

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const i8) -> *mut c_void;
    fn sel_registerName(name: *const i8) -> *mut c_void;
    fn objc_msgSend();
}

unsafe fn selector(name: &str) -> *mut c_void {
    let mut bytes = name.as_bytes().to_vec();
    bytes.push(0);
    sel_registerName(bytes.as_ptr().cast())
}

unsafe fn msg_id(target: *mut c_void, name: &str) -> *mut c_void {
    let f: extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        std::mem::transmute(objc_msgSend as *const ());
    f(target, selector(name))
}

unsafe fn msg_void(target: *mut c_void, name: &str) {
    let f: extern "C" fn(*mut c_void, *mut c_void) = std::mem::transmute(objc_msgSend as *const ());
    f(target, selector(name));
}

unsafe fn msg_void_id(target: *mut c_void, name: &str, value: *mut c_void) {
    let f: extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
        std::mem::transmute(objc_msgSend as *const ());
    f(target, selector(name), value);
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

    fn has_contents(&self) -> bool {
        unsafe { !msg_id(self.layer, "contents").is_null() }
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

#[test]
fn bundled_libmpv_renders_onto_real_calayer_through_production_player() {
    let (bundled, test_video) = common::require_runtime_and_fixture();

    std::env::set_var(
        "MOVIE_PARTY_LIBMPV_PATH",
        bundled.to_str().expect("bundled path"),
    );

    // ── 1. Real CALayer ───────────────────────────────────────────────────
    let layer = RealLayer::new();
    let layer_ptr = layer.layer as usize;
    assert!(
        !layer.has_contents(),
        "fresh layer must start with nil contents"
    );
    eprintln!("CHECKPOINT: CALayer created");

    // ── 2. Production MpvPlayer ───────────────────────────────────────────
    let mut player = MpvPlayer::new();
    player.open(&test_video).expect("open");
    eprintln!("CHECKPOINT: player opened media");

    // ── 3. Attach native surface → loads bundled libmpv, creates render ctx ─
    // NOTE: load_current_media inside the player sets vo=null/ao=null which
    // conflicts with the SW render API. We detach and re-attach, or we set
    // the options manually. For this test we call attach_native_surface directly
    // and let it handle the load.
    player
        .attach_native_surface(layer_ptr)
        .expect("attach_native_surface");
    eprintln!("CHECKPOINT: native surface attached (libmpv loaded + render ctx created)");

    // ── 4. Start playback ─────────────────────────────────────────────────
    player.play().expect("play");

    // Wait for playback to actually start. `attach_native_surface` opens the
    // media asynchronously, so `play()` can land before the file is ready; the
    // render loop then runs against a player that never advanced and the later
    // pause/seek steps operate on a `time-pos` of 0. Bounded, so a genuinely
    // stuck player fails HERE with a clear message rather than surfacing as a
    // confusing "seek: error running command" further down.
    let play_deadline = Instant::now() + Duration::from_secs(3);
    while player.snapshot().position_ms == 0 && Instant::now() < play_deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let started_at = player.snapshot().position_ms;
    assert!(
        started_at > 0,
        "playback must start and advance within 3s of play() (position stayed at 0)"
    );
    eprintln!("CHECKPOINT: playback started (position {started_at}ms)");

    // ── 5. Render frames and push to CALayer ──────────────────────────────
    //
    // The window is deliberately shorter than the fixture. It used to be 3.0 s
    // against a 3.000 s fixture, so the render loop consumed the whole file and
    // the pause/seek/resume steps below then ran against ended playback — which
    // read as `time-pos` 0 and made `seek` fail with "error running command".
    // That is the flake this test was known for; it is deterministic, not
    // random, and it is a parameter defect rather than a player defect. The
    // assertions below are unchanged.
    let render_start = Instant::now();
    let render_duration = Duration::from_millis(1_200);
    let mut rendered = 0u32;

    while Instant::now() - render_start < render_duration {
        if let Some((surface, data, w, h, stride)) = player.render_next_frame() {
            movie_party_lib::media::player::native_surface::display_frame(
                surface, w, h, stride, data,
            );
            rendered += 1;
        }
        std::thread::sleep(Duration::from_millis(30));
    }

    let elapsed = render_start.elapsed().as_secs_f64();
    assert!(
        rendered > 0,
        "must produce at least one frame in {render_duration:?}"
    );
    eprintln!(
        "RENDER PASS: {rendered} frames in {elapsed:.1}s ({:.0} fps)",
        rendered as f64 / elapsed,
    );

    // ── 6. Verify CALayer received frames ─────────────────────────────────
    assert!(
        layer.has_contents(),
        "CALayer must have non-nil contents after rendering frames"
    );
    eprintln!("PASS: CALayer contents is non-nil");

    // ── 7. Pause stops position advancement ───────────────────────────────
    player.pause().expect("pause");
    let pa = player.snapshot().position_ms;
    std::thread::sleep(Duration::from_millis(500));
    let pb = player.snapshot().position_ms;
    assert!(
        pb >= pa && pb - pa < 200,
        "position must not advance while paused (a={pa} b={pb})"
    );
    eprintln!("PASS: pause holds position ({pa}ms → {pb}ms)");

    // ── 8. Seek to a specific position ────────────────────────────────────
    let target = player.snapshot().duration_ms.map_or(0, |d| d / 2);
    if target > 10 {
        player.seek(target).expect("seek");
        std::thread::sleep(Duration::from_millis(500));
        let after = player.snapshot().position_ms;
        assert!(
            after >= target.saturating_sub(1500),
            "seek must move to ~{target} (got {after})"
        );
        eprintln!("PASS: seek moved to ~{after}ms (target {target}ms)");
    }

    // ── 9. Resume plays forward ───────────────────────────────────────────
    player.play().expect("resume");
    let ra = player.snapshot().position_ms;
    std::thread::sleep(Duration::from_millis(500));
    let rb = player.snapshot().position_ms;
    assert!(rb > ra, "resume must advance position (a={ra} b={rb})");
    eprintln!("PASS: resume advances position ({ra}ms → {rb}ms)");

    // ── 10. Cleanup ───────────────────────────────────────────────────────
    player.close();
    eprintln!("PASS: production MpvPlayer renders onto real CALayer end-to-end");
}

/// M16 regression: track enumeration and selection must reach the real bundled
/// libmpv, not just a snapshot.
///
/// Before M16 `LocalPlayer` had no track surface at all, `CinemaView` passed a
/// hardcoded `subtitlesActive={false}`, and the subtitle style command wrote a
/// preference that libmpv never received. This drives the production
/// `MpvPlayer` against the committed fixture and asserts the side effect from
/// libmpv itself: the track list it reports, and the selection it holds after
/// `aid` is written.
#[test]
fn bundled_libmpv_reports_and_switches_real_tracks_through_production_player() {
    let (bundled, _base_fixture, audio_fixture) = common::require_runtime_fixture_and_audio();
    // The base fixture is video-only; the audio fixture is the one that can
    // prove track enumeration and selection.
    let test_video = audio_fixture;

    std::env::set_var(
        "MOVIE_PARTY_LIBMPV_PATH",
        bundled.to_str().expect("bundled path"),
    );

    let layer = RealLayer::new();
    let mut player = MpvPlayer::new();
    player.open(&test_video).expect("open");
    player
        .attach_native_surface(layer.layer as usize)
        .expect("attach_native_surface");

    // libmpv parses the container asynchronously; give it a bounded window.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut tracks = player.tracks().expect("tracks");
    while tracks.audio.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        tracks = player.tracks().expect("tracks");
    }

    // A track is only *selected* once playback runs: `aid=auto` resolves when
    // the file is activated, so start playback before asserting the choice.
    player.play().expect("play");
    let start_deadline = Instant::now() + Duration::from_secs(3);
    while player.snapshot().position_ms == 0 && Instant::now() < start_deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        player.snapshot().position_ms > 0,
        "playback must start within 3s"
    );
    tracks = player.tracks().expect("tracks");

    assert_eq!(
        tracks.audio.len(),
        1,
        "the committed fixture carries exactly one audio track (got {tracks:?})"
    );
    let audio_id = tracks.audio[0].id;
    assert_eq!(
        tracks.audio[0].codec.as_deref(),
        Some("aac"),
        "the codec libmpv reports is what the picker labels the track with"
    );
    // Whether the audio track is *selected on load* depends on audio output
    // initialising, which a sandboxed test cannot promise. The selection round
    // trip below is the assertion that must hold everywhere.
    assert!(
        !tracks.subtitles_active(),
        "a file with no subtitle track must report subtitles inactive"
    );
    eprintln!("PASS: libmpv reported audio track {audio_id}");

    // Writing `aid=no` must change libmpv's own answer, not a stored field.
    player
        .set_properties(&[("aid".to_string(), "no".to_string())])
        .expect("deselect audio");
    assert_eq!(
        player.tracks().expect("tracks").selected_audio,
        None,
        "aid=no must clear the selection inside libmpv"
    );

    player
        .set_properties(&[("aid".to_string(), audio_id.to_string())])
        .expect("reselect audio");
    assert_eq!(
        player.tracks().expect("tracks").selected_audio,
        Some(audio_id),
        "aid=<id> must select that track again"
    );
    eprintln!("PASS: aid selection round-trips through libmpv");

    // A subtitle style write is only meaningful if libmpv accepts it; the same
    // call refuses a name libmpv does not know, which proves the write is live.
    player
        .set_properties(&[("sub-scale".to_string(), "1.40".to_string())])
        .expect("libmpv must accept sub-scale");

    // M17A: read the property back from libmpv itself. Without this, the test
    // proves only that a map was built and sent, not that styling reached the
    // renderer that draws the glyphs.
    let scale = player
        .property_text("sub-scale")
        .expect("libmpv must report sub-scale");
    let scale: f64 = scale.parse().expect("sub-scale reads as a number");
    assert!(
        (scale - 1.40).abs() < 0.01,
        "libmpv must hold the applied sub-scale (read back {scale})"
    );

    let style = movie_party_lib::playback::subtitles::SubtitleStyle {
        font_scale: 1.75,
        position_percent: 88.0,
        background_opacity: 0.3,
        outline: 3.0,
        bold: true,
    };
    player
        .set_properties(
            &style.mpv_properties(movie_party_lib::playback::subtitles::SubtitleFormat::Plain),
        )
        .expect("apply the M15 style");
    let position: f64 = player
        .property_text("sub-pos")
        .expect("sub-pos")
        .parse()
        .expect("sub-pos is numeric");
    let scale: f64 = player
        .property_text("sub-scale")
        .expect("sub-scale")
        .parse()
        .expect("sub-scale is numeric");
    assert!(
        (position - 88.0).abs() < 0.5 && (scale - 1.75).abs() < 0.01,
        "the chosen style must be live in libmpv (sub-pos {position}, sub-scale {scale})"
    );
    eprintln!("PASS: subtitle style reached libmpv and reads back");

    // ── M17A: an external subtitle file becomes a real, selectable track ──
    // The committed fixture is used so the test proves the libmpv path, not
    // this process's access to a temp directory.
    let srt = common::require_external_subtitle();

    player
        .add_subtitle_file(&srt, true)
        .expect("libmpv must accept an srt file");
    let tracks = player.tracks().expect("tracks");
    let external = tracks
        .subtitles
        .iter()
        .find(|track| {
            track
                .codec
                .as_deref()
                .is_some_and(|codec| codec.contains("subrip"))
        })
        .or_else(|| tracks.subtitles.last())
        .expect("the added file must appear in libmpv's track list");
    assert_eq!(
        tracks.selected_subtitle,
        Some(external.id),
        "the added file must be the current subtitle track (got {tracks:?})"
    );
    assert_eq!(
        player.property_text("sid").as_deref(),
        Some(external.id.to_string().as_str()),
        "libmpv's own sid must match the track it reported"
    );

    player
        .set_properties(&[("sid".to_string(), "no".to_string())])
        .expect("turn subtitles off");
    assert_eq!(
        player.tracks().expect("tracks").selected_subtitle,
        None,
        "sid=no must clear the subtitle selection inside libmpv"
    );
    assert!(
        !player.tracks().expect("tracks").subtitles_active(),
        "subtitles must read as inactive after disabling them"
    );

    player
        .set_properties(&[("sid".to_string(), external.id.to_string())])
        .expect("reselect the external subtitle");
    assert_eq!(
        player.tracks().expect("tracks").selected_subtitle,
        Some(external.id),
        "the external track must be selectable again"
    );

    let missing = std::env::temp_dir().join("movie-party-does-not-exist.srt");
    assert!(
        player.add_subtitle_file(&missing, true).is_err(),
        "a missing subtitle file must be refused, not silently accepted"
    );

    let refused = player.set_properties(&[("not-a-mpv-property".to_string(), "1".to_string())]);
    assert!(
        refused.is_err(),
        "libmpv must refuse an unknown property instead of silently accepting it"
    );

    player.close();
    eprintln!("PASS: production MpvPlayer enumerates and switches real libmpv tracks");
}

// ── M17A follow-up: captions measured in pixels, not in a property map ───────

/// One rendered frame exactly as `render_next_frame` handed it over.
struct Frame {
    width: usize,
    height: usize,
    stride: usize,
    pixels: Vec<u8>,
}

impl Frame {
    /// BGR0 (the SW render API's bgra format), 4 bytes per pixel.
    fn bgr(&self, x: usize, y: usize) -> (u8, u8, u8) {
        let offset = y * self.stride + x * 4;
        (
            self.pixels[offset],
            self.pixels[offset + 1],
            self.pixels[offset + 2],
        )
    }
}

/// Wait for libmpv to offer a frame, bounded so a stall fails instead of hangs.
fn next_frame(player: &mut MpvPlayer, wait: Duration) -> Option<Frame> {
    let deadline = Instant::now() + wait;
    loop {
        if let Some((_surface, pixels, width, height, stride)) = player.render_next_frame() {
            if width > 0 && height > 0 && !pixels.is_empty() {
                return Some(Frame {
                    width,
                    height,
                    stride,
                    pixels,
                });
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Rows (0 = top) where two renders of the same paused frame differ.
///
/// Both renders decode the same frame, so the pixel data is identical except
/// for the subtitle composite. A threshold above one antialiasing step keeps
/// video noise out; anything above it is a glyph or the backing box.
fn changed_rows(shown: &Frame, hidden: &Frame) -> Vec<usize> {
    assert_eq!(
        (shown.width, shown.height, shown.stride),
        (hidden.width, hidden.height, hidden.stride),
        "both renders must have the same geometry"
    );
    (0..shown.height)
        .filter(|&y| {
            (0..shown.width).any(|x| {
                let (b1, g1, r1) = shown.bgr(x, y);
                let (b2, g2, r2) = hidden.bgr(x, y);
                b1.abs_diff(b2) > 24 || g1.abs_diff(g2) > 24 || r1.abs_diff(r2) > 24
            })
        })
        .collect()
}

#[test]
fn bundled_libmpv_draws_real_captions_clear_of_the_chat_band() {
    let (bundled, fixture) = common::require_runtime_and_fixture();
    let srt = common::require_external_subtitle();
    std::env::set_var(
        "MOVIE_PARTY_LIBMPV_PATH",
        bundled.to_str().expect("bundled path"),
    );

    let layer = RealLayer::new();
    let mut player = MpvPlayer::new();
    player.open(&fixture).expect("open");
    player
        .attach_native_surface(layer.layer as usize)
        .expect("attach_native_surface");

    // The committed SRT shows "External subtitle checkpoint" for 0.2–1.8 s.
    // Start playback, wait until a caption is on screen, then pause: the
    // paused frame is what both renders below decode, so the only difference
    // left between them is the subtitle composite itself.
    player.play().expect("play");
    let start = Instant::now();
    while player.snapshot().position_ms < 700 && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        player.snapshot().position_ms >= 700,
        "playback must reach the caption window within 5s"
    );
    player
        .add_subtitle_file(&srt, true)
        .expect("libmpv must accept the committed srt");
    player.pause().expect("pause");
    std::thread::sleep(Duration::from_millis(150));

    let subtitle_id = player
        .tracks()
        .expect("tracks")
        .selected_subtitle
        .expect("the added file must be selected");

    // The chat stack clears `18 % of the movie element + the subtitle zone`
    // (src/overlays/ChatBubbles.tsx, src/chat/bubbleQueue.ts). Those two
    // numbers are what the drawn band has to stay below.
    const CHAT_BASE_BAND: f64 = 0.18;
    const BASE_SUBTITLE_ZONE: f64 = 0.15;

    // The desktop window cannot go below 900×600 (tauri.conf.json minWidth /
    // minHeight) and a maximised 16:9 window is the wide case.
    const SUPPORTED_WINDOW_HEIGHTS: [usize; 2] = [600, 1080];

    let cases: [(&str, f32, f32, bool); 3] = [
        ("default 1.0x at 100 %", 1.0, 100.0, false),
        ("largest 2.0x at 100 %", 2.0, 100.0, false),
        ("M15 1.75x raised to 60 %", 1.75, 60.0, true),
    ];

    let mut measured: Vec<(String, f64)> = Vec::new();

    for (label, font_scale, position_percent, raised) in cases {
        let style = movie_party_lib::playback::subtitles::SubtitleStyle {
            font_scale,
            position_percent,
            background_opacity: 0.45,
            outline: 2.5,
            bold: false,
        };
        player
            .set_properties(
                &style.mpv_properties(movie_party_lib::playback::subtitles::SubtitleFormat::Plain),
            )
            .expect("apply the style to libmpv");
        player
            .set_properties(&[("sid".to_string(), subtitle_id.to_string())])
            .expect("select the external subtitle");
        let shown = next_frame(&mut player, Duration::from_secs(5))
            .expect("libmpv must render a frame with captions selected");

        player
            .set_properties(&[("sid".to_string(), "no".to_string())])
            .expect("disable subtitles");
        let hidden = next_frame(&mut player, Duration::from_secs(5))
            .expect("libmpv must render a frame with subtitles disabled");

        let rows = changed_rows(&shown, &hidden);
        assert!(
            !rows.is_empty(),
            "no pixels changed between subtitles on and off ({label}): the \
             external track is selected but libmpv drew nothing — a runtime \
             built without libass or without a font provider looks exactly \
             like this"
        );
        // With the backing box at 45 % opacity the whole band changes, not
        // just the glyph stems, so the topmost changed row is the top of the
        // band the chat stack has to clear.
        let top = rows[0];
        let bottom = *rows.last().expect("rows is non-empty");
        let band = (hidden.height - top) as f64 / hidden.height as f64;
        assert!(
            bottom < hidden.height,
            "the caption band must stay inside the frame"
        );
        assert!(
            band > 0.02 && band < 0.6,
            "a one-line caption occupies a lower band, not the whole frame \
             ({label}: top row {top} of {}, {band:.3} of the height)",
            hidden.height
        );

        // The frontend's own rule, mirrored here so the assertion is on the
        // number the UI uses rather than on a fudge factor.
        let zone = (BASE_SUBTITLE_ZONE * font_scale as f64).clamp(0.08, 0.30);
        let lift = (100.0 - position_percent as f64) / 100.0;
        let reserved = CHAT_BASE_BAND + (zone + lift).clamp(0.08, 0.75);
        assert!(
            band <= reserved,
            "{label}: captions reach {band:.3} of the picture height but the \
             chat stack only clears {reserved:.3} — a chat bubble would sit on \
             the text"
        );
        for window_height in SUPPORTED_WINDOW_HEIGHTS {
            let caption_top_px = band * window_height as f64;
            let chat_bottom_px = reserved * window_height as f64;
            assert!(
                caption_top_px < chat_bottom_px,
                "{label} at {}x{window_height}: caption top at {caption_top_px:.1}px \
                 is not below the chat stack bottom at {chat_bottom_px:.1}px",
                window_height * 16 / 9
            );
        }
        eprintln!(
            "PASS: {label}: band {band:.3} of {}px picture (rows {top}..{bottom}), \
             chat clears {reserved:.3}",
            hidden.height
        );
        measured.push((label.to_string(), band));

        if raised {
            player
                .set_properties(&[("sub-pos".to_string(), "100".to_string())])
                .expect("restore sub-pos");
        }
    }

    // The raised case must actually draw higher: if `sub-pos` never reached
    // the renderer, both bands would be identical and the style write would be
    // a property-map round trip again.
    let default_band = measured[0].1;
    let raised_band = measured[2].1;
    assert!(
        raised_band > default_band + 0.10,
        "sub-pos=60 must move the drawn band up (default {default_band:.3}, \
         raised {raised_band:.3})"
    );

    player.close();
    eprintln!("PASS: libmpv drew real captions clear of the chat band");
}

#[test]
fn bundled_libmpv_accepts_every_documented_subtitle_container() {
    let (bundled, fixture) = common::require_runtime_and_fixture();
    std::env::set_var(
        "MOVIE_PARTY_LIBMPV_PATH",
        bundled.to_str().expect("bundled path"),
    );

    // EXTERNAL_SUBTITLE_EXTENSIONS claims to be "containers the bundled libmpv
    // can actually demux", so every entry is exercised against the real
    // runtime here rather than trusted from the configure line.
    let ass_body = "[Script Info]\nScriptType: v4.00+\nPlayResX: 320\nPlayResY: 240\n\n\
         [V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
         OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, \
         Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, \
         MarginV, Encoding\nStyle: Default,Arial,20,&H00FFFFFF,&H000000FF,&H00000000,\
         &H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1\n\n[Events]\nFormat: Layer, \
         Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: \
         0,0:00:00.20,0:00:01.80,Default,,0,0,0,,External subtitle checkpoint\n";
    let files: Vec<(&str, Vec<u8>)> = vec![
        (
            "srt",
            b"1\n00:00:00,200 --> 00:00:01,800\nExternal subtitle checkpoint\n".to_vec(),
        ),
        ("ass", ass_body.as_bytes().to_vec()),
        ("ssa", ass_body.as_bytes().to_vec()),
        (
            "vtt",
            b"WEBVTT\n\n00:00:00.200 --> 00:00:01.800\nExternal subtitle checkpoint\n".to_vec(),
        ),
    ];

    let dir = std::env::temp_dir().join(format!("mp-sub-containers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let mut player = MpvPlayer::new();
    player.open(&fixture).expect("open");
    // libmpv only runs its clock once something consumes frames; without a
    // surface the position stays at zero and `sub-add` is meaningless.
    let layer = RealLayer::new();
    player
        .attach_native_surface(layer.layer as usize)
        .expect("attach_native_surface");
    player.play().expect("play");
    let start = Instant::now();
    while player.snapshot().position_ms < 300 && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        player.snapshot().position_ms >= 300,
        "playback must start before sub-add is meaningful"
    );

    // A selection has to exist before `cached` can be shown not to steal it:
    // with no subtitle selected, libmpv selects the first `sub-add` track
    // whatever the flags say (measured, not assumed).
    let first = dir.join("selection.srt");
    std::fs::write(
        &first,
        b"1\n00:00:00,200 --> 00:00:01,800\nExternal subtitle checkpoint\n",
    )
    .expect("write fixture");
    player
        .add_subtitle_file(&first, true)
        .expect("select the first subtitle");
    let selected = player
        .tracks()
        .expect("tracks")
        .selected_subtitle
        .expect("the first add must be selected");

    for (extension, bytes) in files {
        let path = dir.join(format!("checkpoint.{extension}"));
        std::fs::write(&path, &bytes).expect("write fixture");
        movie_party_lib::media::player::tracks::validate_external_subtitle(&path)
            .unwrap_or_else(|error| panic!(".{extension} rejected by validation: {error:?}"));

        let before = player.tracks().expect("tracks");
        player
            .add_subtitle_file(&path, false)
            .unwrap_or_else(|error| {
                panic!(
                    ".{extension} is in EXTERNAL_SUBTITLE_EXTENSIONS but libmpv \
                     refused it: {error:?}"
                )
            });
        let after = player.tracks().expect("tracks");
        assert_eq!(
            after.subtitles.len(),
            before.subtitles.len() + 1,
            ".{extension} must add exactly one track"
        );
        // `external_subtitle_flags(false)` is documented as "cached": the file
        // is loaded without stealing the current selection.
        assert_eq!(
            after.selected_subtitle,
            Some(selected),
            ".{extension} added with select=false must not change the selection"
        );
        eprintln!("PASS: libmpv accepted .{extension} as an external subtitle");
    }

    // Recorded gap, measured on this runtime: a MicroDVD file is refused even
    // with its frame-rate header, and giving libmpv `sub-fps` does not rescue
    // it. The extension stays in the whitelist (a `.sub` holding SubViewer
    // text does load), but the docstring must not promise every `.sub` works.
    // If a later runtime starts accepting MicroDVD, this assertion fails and
    // the docs get corrected deliberately.
    let microdvd = dir.join("checkpoint.sub");
    std::fs::write(
        &microdvd,
        b"{0}{0}23.976\n{5}{43}External subtitle checkpoint\n",
    )
    .expect("write MicroDVD fixture");
    movie_party_lib::media::player::tracks::validate_external_subtitle(&microdvd)
        .expect(".sub is still whitelisted");
    match player.add_subtitle_file(&microdvd, false) {
        Err(PlayerError::ExternalSubtitle { .. }) => {
            eprintln!("RECORDED: bundled libmpv refuses MicroDVD (.sub) content")
        }
        other => panic!(
            "the MicroDVD gap changed: {other:?} — update \
             EXTERNAL_SUBTITLE_EXTENSIONS' docstring and M17A_REPORT.md"
        ),
    }

    std::fs::remove_dir_all(&dir).ok();
    player.close();
    eprintln!(
        "PASS: srt/ass/ssa/vtt load and leave the selection alone; \
         MicroDVD .sub is refused by this runtime"
    );
}
