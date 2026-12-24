//! Shared prerequisites for the `real_*` playback tests.
//!
//! # Policy (see `BATCH5_REPORT.md`)
//!
//! These tests drive the *real* bundled libmpv against a *real* H.264 file.
//! They used to `return` early when a prerequisite was missing, which
//! `cargo test` reported as `ok` — a pass that never executed a single
//! assertion. That is worse than a failure, because it is invisible.
//!
//! The rule now is: **a missing prerequisite fails loudly.** There is no
//! environment variable, feature flag or CI setting that turns a missing
//! prerequisite back into a pass.
//!
//! The two prerequisites are deliberately treated the same way, even though
//! only one of them can be satisfied in CI:
//!
//! * the **media fixture** is committed to git, so it is present in every
//!   checkout and its absence is a broken checkout — a genuine failure;
//! * the **libmpv runtime** is a gitignored build artifact, so a clean
//!   checkout legitimately does not have it. CI cannot build it (the staging
//!   script needs a local libmpv build), so CI does not run these tests at
//!   all — it reports that explicitly instead. See `ci.yml`.
//!
//! Anything that cannot satisfy both prerequisites must not pretend to.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use movie_party_lib::app_runtime::AppRuntime;

/// An `AppRuntime` whose identity storage is the in-memory `FakeKeyStore`.
///
/// Integration test binaries compile the library crate without `cfg(test)`, so
/// `AppRuntime::new()` here would build `NativeKeyStore`; any identity write
/// would then reach the OS keychain. Every integration test must construct its
/// runtimes through this helper instead.
pub fn isolated_runtime() -> AppRuntime {
    AppRuntime::new_with_key_store_for_test(std::sync::Arc::new(
        movie_party_lib::secure::FakeKeyStore::new(),
    ))
}

/// The committed H.264 fixture, relative to `src-tauri/`.
pub const FIXTURE_RELATIVE: &str = "tests/fixtures/movie_party_test_320x240.mp4";

/// Shortest fixture these tests can meaningfully exercise.
///
/// The render loops in this suite run for ~2 s. A fixture shorter than that
/// runs out of frames part-way through, and mpv's SW renderer then emits a
/// fully black frame for every render with no frame available — which is what
/// made `real_sw_render_test` fail with "buffer must contain non-zero pixel
/// data" while the render pipeline was in fact working perfectly. Guarding the
/// duration up front turns that confusing symptom into a clear message.
pub const MIN_FIXTURE_SECONDS: f64 = 2.0;

/// Fewest pixel-bearing frames a render loop must observe to be meaningful.
///
/// One frame could be a fluke or a stale buffer; this many cannot be.
pub const MIN_FRAMES_WITH_PIXELS: u32 = 10;

pub fn fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE_RELATIVE)
}

pub fn libmpv_path() -> PathBuf {
    let name = if cfg!(target_os = "windows") {
        "libmpv.dll"
    } else {
        "libmpv.dylib"
    };
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("mpv_runtime")
        .join(name)
}

/// The committed media fixture, or a loud failure.
pub fn require_fixture() -> PathBuf {
    let path = fixture_path();
    if !path.is_file() {
        panic!(
            "PREREQUISITE MISSING: the committed media fixture is absent at {path:?}.\n\
             \n\
             This file is tracked in git, so a missing copy means the checkout is\n\
             incomplete or the fixture was deleted — NOT that this test may pass.\n\
             \n\
             Restore it from git, or regenerate it:\n\
             \n    ./scripts/make-test-media-macos.sh\n"
        );
    }
    eprintln!("PREREQUISITE OK: fixture at {path:?}");
    path
}

/// The bundled libmpv runtime, or a loud failure.
pub fn require_libmpv() -> PathBuf {
    let path = libmpv_path();
    if !path.is_file() {
        panic!(
            "PREREQUISITE MISSING: the bundled libmpv runtime is absent at {path:?}.\n\
             \n\
             This is a gitignored build artifact, so a clean checkout does not have\n\
             it. Provide it with:\n\
             \n    ./scripts/stage-libmpv-macos.sh\n\
             \n\
             which needs a local libmpv build first (scripts/build-libmpv-macos.sh).\n\
             CI cannot do this, so CI does not run this test — it reports the skip\n\
             explicitly instead of letting the test pass without executing.\n"
        );
    }
    eprintln!("PREREQUISITE OK: libmpv runtime at {path:?}");
    path
}

/// Both prerequisites, for tests that need the runtime *and* the fixture.
pub fn require_runtime_and_fixture() -> (PathBuf, PathBuf) {
    (require_libmpv(), require_fixture())
}

/// The committed H.264 fixture **with a mono AAC track** (AUD-06).
///
/// Separate from [`FIXTURE_RELATIVE`] on purpose: the video-only fixture is
/// depended on by the render tests (duration and frame content), so it must not
/// gain an audio track. This one exists so audio handling can be exercised at
/// all — before it, nothing in the repository had ever decoded a sound.
///
/// Regenerate with:
///   ./scripts/make-test-media-macos.sh 3 \
///       src-tauri/tests/fixtures/movie_party_test_with_audio_320x240.mp4 --with-audio
pub const AUDIO_FIXTURE_RELATIVE: &str = "tests/fixtures/movie_party_test_with_audio_320x240.mp4";

pub fn audio_fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(AUDIO_FIXTURE_RELATIVE)
}

/// The audio-bearing fixture, or a loud failure. Same policy as the others: a
/// missing committed fixture is a broken checkout, never a pass.
pub fn require_audio_fixture() -> PathBuf {
    let path = audio_fixture_path();
    if !path.is_file() {
        panic!(
            "PREREQUISITE MISSING: the committed audio fixture is absent at {path:?}.\n\
             \n\
             This file is tracked in git, so a missing copy means the checkout is\n\
             incomplete — NOT that this test may pass.\n\
             \n\
             Regenerate it:\n\
             \n    ./scripts/make-test-media-macos.sh 3 {AUDIO_FIXTURE_RELATIVE} --with-audio\n"
        );
    }
    eprintln!("PREREQUISITE OK: audio fixture at {path:?}");
    path
}

/// The bundled runtime, the video-only fixture, and the audio fixture.
pub fn require_runtime_fixture_and_audio() -> (PathBuf, PathBuf, PathBuf) {
    (require_libmpv(), require_fixture(), require_audio_fixture())
}

/// The committed external subtitle fixture (M17A), or a loud failure.
pub fn require_external_subtitle() -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/movie_party_external_subtitle.srt");
    if !path.is_file() {
        panic!(
            "PREREQUISITE MISSING: the committed subtitle fixture is absent at {path:?}.\n\
             \n\
             This file is tracked in git, so a missing copy means the checkout is\n\
             incomplete — NOT that this test may pass.\n"
        );
    }
    eprintln!("PREREQUISITE OK: subtitle fixture at {path:?}");
    path
}

use movie_party_lib::media::player::{LocalPlayer, PlayerError, PlayerSnapshot, PlayerState};
// This suite verifies authenticated transport/room protocol, not decode of
// the deliberately non-media dummy byte source. Use explicit stable decoder
// evidence for positive buffer/seek controls; real decoder acceptance is
// independently covered by real_* and two_person_acceptance targets.
pub struct BufferedProtocolPlayer(PlayerSnapshot);
impl BufferedProtocolPlayer {
    pub fn new() -> Self {
        Self(PlayerSnapshot {
            state: PlayerState::Ready,
            duration_ms: Some(180_000),
            buffered_ahead_ms: Some(8_000),
            ..PlayerSnapshot::default()
        })
    }
}
impl LocalPlayer for BufferedProtocolPlayer {
    fn open(&mut self, _: &std::path::Path) -> Result<(), PlayerError> {
        *self = Self::new();
        Ok(())
    }
    fn play(&mut self) -> Result<(), PlayerError> {
        self.0.state = PlayerState::Playing;
        Ok(())
    }
    fn pause(&mut self) -> Result<(), PlayerError> {
        self.0.state = PlayerState::Paused;
        Ok(())
    }
    fn seek(&mut self, position_ms: u64) -> Result<(), PlayerError> {
        self.0.position_ms = position_ms;
        Ok(())
    }
    fn set_volume(&mut self, volume: f32) -> Result<(), PlayerError> {
        self.0.volume = volume;
        Ok(())
    }
    fn set_playback_rate(&mut self, rate: f32) -> Result<(), PlayerError> {
        self.0.playback_rate = rate;
        Ok(())
    }
    fn snapshot(&self) -> PlayerSnapshot {
        self.0.clone()
    }
    fn duration(&self) -> Option<u64> {
        self.0.duration_ms
    }
    fn buffered_ahead_ms(&self) -> Option<u64> {
        self.0.buffered_ahead_ms
    }
    fn error_message(&self) -> Option<String> {
        self.0.error_message.clone()
    }
    fn close(&mut self) {
        self.0 = PlayerSnapshot::default();
    }
}
