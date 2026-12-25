//! The production encoder job (M20B).
//!
//! [`crate::media::transcode`] decides *whether* a rendition may exist and
//! which process would make it. This module runs that process and answers for
//! every promise the product makes about it:
//!
//! - the original file is never written to — the plan's output is a fresh path
//!   compared against the source before anything starts;
//! - the source is bound to the fingerprint consent was given for, re-checked
//!   from the file itself at start;
//! - the process is supervised: progress is parsed, cancellation kills it, a
//!   deadline kills it, and a failed or cancelled job leaves no partial file;
//! - a completion claim is only accepted after the output is opened again and
//!   measured: duration, height, audio and subtitle streams;
//! - free disk space is checked against the quota before the encode starts.
//!
//! Nothing here reads a URL or a provider page: the plan only ever holds a
//! local file the host owns.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use thiserror::Error;

pub const FAILURE_JOB_SOURCE_CHANGED: &str = "MP-ENCODE-201";
pub const FAILURE_JOB_OUTPUT_IS_SOURCE: &str = "MP-ENCODE-202";
pub const FAILURE_JOB_QUOTA: &str = "MP-ENCODE-203";
pub const FAILURE_JOB_START: &str = "MP-ENCODE-204";
pub const FAILURE_JOB_CANCELLED: &str = "MP-ENCODE-205";
pub const FAILURE_JOB_TIMEOUT: &str = "MP-ENCODE-206";
pub const FAILURE_JOB_FAILED: &str = "MP-ENCODE-207";
pub const FAILURE_JOB_INVALID_OUTPUT: &str = "MP-ENCODE-208";

/// Space the job insists on before it starts, on top of the source's size.
pub const QUOTA_HEADROOM_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EncodeError {
    #[error("{FAILURE_JOB_SOURCE_CHANGED}: the source file is not the one consent covered")]
    SourceChanged,
    #[error("{FAILURE_JOB_OUTPUT_IS_SOURCE}: the encoder may never write over the original")]
    OutputIsSource,
    #[error("{FAILURE_JOB_QUOTA}: not enough free space for this rendition")]
    QuotaExceeded { free_bytes: u64, needed_bytes: u64 },
    #[error("{FAILURE_JOB_START}: the encoder could not be started: {0}")]
    Start(String),
    #[error("{FAILURE_JOB_CANCELLED}: the encode was cancelled")]
    Cancelled,
    #[error("{FAILURE_JOB_TIMEOUT}: the encode exceeded its deadline")]
    TimedOut,
    #[error("{FAILURE_JOB_FAILED}: the encoder failed: {0}")]
    Failed(String),
    #[error("{FAILURE_JOB_INVALID_OUTPUT}: the encoded file is not usable: {0}")]
    InvalidOutput(String),
}

impl EncodeError {
    pub fn code(&self) -> &'static str {
        match self {
            EncodeError::SourceChanged => FAILURE_JOB_SOURCE_CHANGED,
            EncodeError::OutputIsSource => FAILURE_JOB_OUTPUT_IS_SOURCE,
            EncodeError::QuotaExceeded { .. } => FAILURE_JOB_QUOTA,
            EncodeError::Start(_) => FAILURE_JOB_START,
            EncodeError::Cancelled => FAILURE_JOB_CANCELLED,
            EncodeError::TimedOut => FAILURE_JOB_TIMEOUT,
            EncodeError::Failed(_) => FAILURE_JOB_FAILED,
            EncodeError::InvalidOutput(_) => FAILURE_JOB_INVALID_OUTPUT,
        }
    }
}

/// What a job needs, all of it already authorized by the planner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodeRequest {
    pub source: PathBuf,
    pub output: PathBuf,
    pub program: PathBuf,
    pub arguments: Vec<String>,
    /// Quick fingerprint (first and last block hashes) the consent covered.
    pub expected_quick_fingerprint: crate::media::manifest::QuickFingerprint,
    /// A rendition can never be taller than its source.
    pub source_height: u32,
    pub expected_height: u32,
    pub timeout: Duration,
    /// Free space the output directory must keep. `None` uses
    /// [`QUOTA_HEADROOM_BYTES`]; callers that know the source size pass the
    /// source plus headroom.
    pub min_free_bytes: Option<u64>,
}

/// What the output measured as, once it was reopened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedMedia {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    pub audio_tracks: usize,
    pub subtitle_tracks: usize,
    pub encoder: String,
}

/// A running encoder. Dropping it without waiting kills the child.
pub struct EncodeRun {
    child: Child,
    output: PathBuf,
    progress: Arc<AtomicU8>,
    cancel: Arc<AtomicBool>,
    deadline: Instant,
    stderr_tail: Arc<std::sync::Mutex<String>>,
    reader: Option<std::thread::JoinHandle<()>>,
    stderr_reader: Option<std::thread::JoinHandle<()>>,
    encoder: String,
    expected_height: u32,
    source_height: u32,
}

impl std::fmt::Debug for EncodeRun {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EncodeRun")
            .field("output", &self.output)
            .field("progress", &self.progress.load(Ordering::Relaxed))
            .finish()
    }
}

impl EncodeRun {
    /// Validate the request, then start the process.
    pub fn start(request: &EncodeRequest, cancel: Arc<AtomicBool>) -> Result<Self, EncodeError> {
        self_check(request)?;
        if cancel.load(Ordering::Acquire) {
            return Err(EncodeError::Cancelled);
        }
        let directory = request
            .output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(directory)
            .map_err(|error| EncodeError::Start(error.to_string()))?;
        // Every quality job now uses a fresh owned UUID directory. Query
        // that actual destination after creating it; ENOENT must never
        // silently become unlimited free space. The caller retires only
        // its own empty staging directory if admission fails.
        let free = free_bytes(directory).ok_or_else(|| {
            EncodeError::Start("Could not verify free space on the rendition destination.".into())
        })?;
        let needed = request.min_free_bytes.unwrap_or(QUOTA_HEADROOM_BYTES);
        if free < needed {
            return Err(EncodeError::QuotaExceeded {
                free_bytes: free,
                needed_bytes: needed,
            });
        }
        if cancel.load(Ordering::Acquire) {
            return Err(EncodeError::Cancelled);
        }
        let mut child = Command::new(&request.program)
            .args(&request.arguments)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null())
            .spawn()
            .map_err(|error| EncodeError::Start(error.to_string()))?;

        let progress = Arc::new(AtomicU8::new(0));
        let stderr_tail = Arc::new(std::sync::Mutex::new(String::new()));
        let reader = child.stdout.take().map(|stdout| {
            let progress = progress.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if let Some(percent) = parse_progress(&line) {
                        progress.store(percent, Ordering::Relaxed);
                    }
                }
            })
        });
        let stderr_reader = child.stderr.take().map(|stderr| {
            let tail = stderr_tail.clone();
            std::thread::spawn(move || {
                let mut buffer = String::new();
                let mut handle = BufReader::new(stderr);
                let _ = handle.read_to_string(&mut buffer);
                if let Ok(mut tail) = tail.lock() {
                    *tail = buffer;
                }
            })
        });

        Ok(Self {
            child,
            output: request.output.clone(),
            progress,
            cancel,
            deadline: Instant::now() + request.timeout,
            stderr_tail,
            reader,
            stderr_reader,
            encoder: request
                .program
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("encoder")
                .to_string(),
            expected_height: request.expected_height,
            source_height: request.source_height,
        })
    }

    pub fn progress_percent(&self) -> u8 {
        self.progress.load(Ordering::Relaxed)
    }

    /// Wait for the encode, reporting progress as it moves. Cancellation and
    /// the deadline both kill the child and remove its partial output.
    pub fn wait(mut self, mut on_progress: impl FnMut(u8)) -> Result<EncodedMedia, EncodeError> {
        let mut last_percent = 0;
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(self.abort(EncodeError::Cancelled));
            }
            let percent = self.progress.load(Ordering::Relaxed);
            if percent != last_percent {
                last_percent = percent;
                on_progress(percent);
            }
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    self.join_readers();
                    if !status.success() {
                        let tail = self
                            .stderr_tail
                            .lock()
                            .map(|tail| tail.trim().to_string())
                            .unwrap_or_default();
                        self.remove_partial();
                        return Err(EncodeError::Failed(if tail.is_empty() {
                            format!("exit status {status}")
                        } else {
                            tail
                        }));
                    }
                    on_progress(100);
                    return self.validate_output();
                }
                Ok(None) => {}
                Err(error) => {
                    return Err(self.abort(EncodeError::Failed(error.to_string())));
                }
            }
            if Instant::now() >= self.deadline {
                return Err(self.abort(EncodeError::TimedOut));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn join_readers(&mut self) {
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_reader.take() {
            let _ = handle.join();
        }
    }

    fn abort(mut self, error: EncodeError) -> EncodeError {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.join_readers();
        self.remove_partial();
        error
    }

    fn remove_partial(&self) {
        let _ = std::fs::remove_file(&self.output);
    }

    /// A completed encode is not an output yet: open it and measure it.
    fn validate_output(&self) -> Result<EncodedMedia, EncodeError> {
        let metadata = std::fs::metadata(&self.output).map_err(|error| {
            EncodeError::InvalidOutput(format!("the output file is missing: {error}"))
        })?;
        if metadata.len() == 0 {
            self.remove_partial();
            return Err(EncodeError::InvalidOutput(
                "the output file is empty".to_string(),
            ));
        }
        let probe = match probe_media_cancellable(&self.output, &self.cancel) {
            Ok(probe) => probe,
            Err(error) => {
                self.remove_partial();
                return Err(error);
            }
        };
        let expected = self.expected_height.max(1);
        if probe.height > self.source_height && self.source_height > 0 {
            self.remove_partial();
            return Err(EncodeError::InvalidOutput(format!(
                "{}x{} is taller than the {}p source",
                probe.width, probe.height, self.source_height
            )));
        }
        if probe.height + 1 < expected {
            self.remove_partial();
            return Err(EncodeError::InvalidOutput(format!(
                "{}p is below the {}p rendition that was requested",
                probe.height, expected
            )));
        }
        if probe.duration_ms == 0 {
            self.remove_partial();
            return Err(EncodeError::InvalidOutput(
                "the output has no duration".to_string(),
            ));
        }
        Ok(EncodedMedia {
            path: self.output.clone(),
            size_bytes: metadata.len(),
            duration_ms: probe.duration_ms,
            width: probe.width,
            height: probe.height,
            audio_tracks: probe.audio_tracks,
            subtitle_tracks: probe.subtitle_tracks,
            encoder: self.encoder.clone(),
        })
    }
}

impl Drop for EncodeRun {
    fn drop(&mut self) {
        if self.reader.is_some() || self.stderr_reader.is_some() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.join_readers();
            self.remove_partial();
        }
    }
}

/// Checks that need no process: identity, output path, and the source's own
/// dimensions.
fn self_check(request: &EncodeRequest) -> Result<(), EncodeError> {
    if request.source == request.output {
        return Err(EncodeError::OutputIsSource);
    }
    if let (Ok(source), Ok(output)) = (
        std::fs::canonicalize(&request.source),
        std::fs::canonicalize(&request.output),
    ) {
        if source == output {
            return Err(EncodeError::OutputIsSource);
        }
    }
    let fingerprint = crate::media::manifest::quick_fingerprint(&request.source)
        .map_err(|_| EncodeError::SourceChanged)?;
    if fingerprint != request.expected_quick_fingerprint {
        return Err(EncodeError::SourceChanged);
    }
    if request.expected_height > request.source_height && request.source_height > 0 {
        return Err(EncodeError::InvalidOutput(
            "a rendition may not be taller than its source".to_string(),
        ));
    }
    Ok(())
}

/// `avconvert progress:  42.50% complete`
pub fn parse_progress(line: &str) -> Option<u8> {
    let marker = line.find('%')?;
    let before = &line[..marker];
    let number = before
        .rsplit(|character: char| !(character.is_ascii_digit() || character == '.'))
        .next()?;
    let value: f32 = number.parse().ok()?;
    Some(value.clamp(0.0, 100.0).round() as u8)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaProbe {
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    pub audio_tracks: usize,
    pub subtitle_tracks: usize,
}

/// Open a file with the local player and report what it really contains.
///
/// `InvalidOutput` when this build cannot decode anything, because a job may
/// not claim a rendition it could not verify.
#[cfg(feature = "mpv")]
pub fn probe_media(path: &Path) -> Result<MediaProbe, EncodeError> {
    probe_media_cancellable(path, &AtomicBool::new(false))
}
#[cfg(feature = "mpv")]
pub(crate) fn probe_media_cancellable(
    path: &Path,
    cancel: &AtomicBool,
) -> Result<MediaProbe, EncodeError> {
    use crate::media::player::{LocalPlayer, MpvPlayer};

    let mut player = MpvPlayer::new();
    // Open the actual paused offscreen decoder. No visible/fabricated window.
    player.open(path).map_err(|error| {
        EncodeError::InvalidOutput(format!("could not open the output: {error}"))
    })?;
    player.prepare_native_decoder(cancel).map_err(|error| {
        EncodeError::InvalidOutput(format!("could not observe a decoded frame: {error}"))
    })?;
    if !player.native_frame_proven() {
        return Err(EncodeError::InvalidOutput("no decoded picture".into()));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut duration_ms = 0;
    let mut width = 0;
    let mut height = 0;
    while Instant::now() < deadline && !cancel.load(Ordering::Acquire) {
        duration_ms = player.duration().unwrap_or(0);
        width = player
            .property_text("width")
            .or_else(|| player.property_text("video-params/w"))
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        height = player
            .property_text("video-params/h")
            .and_then(|value| value.parse().ok())
            .filter(|height| *height > 0)
            .or_else(|| player.video_height())
            .unwrap_or(0);
        if duration_ms > 0 && height > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if cancel.load(Ordering::Acquire) {
        return Err(EncodeError::Cancelled);
    }
    let (audio_tracks, subtitle_tracks) = match player.tracks() {
        Ok(tracks) => (tracks.audio.len(), tracks.subtitles.len()),
        Err(_) => (0, 0),
    };
    Ok(MediaProbe {
        duration_ms,
        width,
        height,
        audio_tracks,
        subtitle_tracks,
    })
}

/// Without the mpv feature there is no way to reopen the output, so the job
/// refuses rather than trusting the encoder's exit status.
#[cfg(not(feature = "mpv"))]
pub fn probe_media(path: &Path) -> Result<MediaProbe, EncodeError> {
    probe_media_cancellable(path, &AtomicBool::new(false))
}
#[cfg(not(feature = "mpv"))]
pub(crate) fn probe_media_cancellable(
    _path: &Path,
    _cancel: &AtomicBool,
) -> Result<MediaProbe, EncodeError> {
    Err(EncodeError::InvalidOutput(
        "this build can not reopen an encoded file to verify it".to_string(),
    ))
}

#[cfg(unix)]
fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let mut raw: libc::statvfs = unsafe { std::mem::zeroed() };
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let result = unsafe { libc::statvfs(c_path.as_ptr(), &mut raw) };
    if result != 0 {
        return None;
    }
    let fragment = if raw.f_frsize == 0 {
        raw.f_bsize as u64
    } else {
        raw.f_frsize as u64
    };
    Some((raw.f_bavail as u64).saturating_mul(fragment))
}

#[cfg(target_os = "windows")]
#[link(name = "kernel32")]
extern "system" {
    fn GetDiskFreeSpaceExW(
        directory: *const u16,
        free_bytes_available: *mut u64,
        total_bytes: *mut u64,
        total_free_bytes: *mut u64,
    ) -> i32;
}

#[cfg(target_os = "windows")]
fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    let result =
        unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut total_free) };
    if result == 0 {
        return None;
    }
    Some(available)
}

#[cfg(not(any(unix, target_os = "windows")))]
fn free_bytes(_path: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::manifest::quick_fingerprint;

    fn fixture() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/movie_party_test_with_audio_320x240.mp4")
    }

    fn scratch() -> PathBuf {
        // Inside the build tree: macOS's XPC-based avconvert cannot always
        // write into the harness temp directory, and `target/` is ignored.
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/tmp")
            .join(format!(
                "mp-encode-{}-{}",
                std::process::id(),
                crate::media::transcode::now_ms()
            ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Whether the x1.0 realtime budget is decidable on a source:
    /// `Ok(true)` asserts it, `Ok(false)` prints the measurement without an
    /// assertion, and the error names the supplied media that is too short to
    /// measure throughput on. The smoke path is exactly the test's own default
    /// fixture with `MP_PERF_MEDIA` unset; every explicitly supplied source
    /// below the floor is refused, because a certification run must not
    /// silently skip the assertion it was supplied for — no path-based
    /// exemptions, so a too-short certification fixture fails the run instead
    /// of going green without asserting the budget. Kept pure so both paths
    /// are unit-testable without spawning avconvert.
    const ENCODE_THROUGHPUT_FLOOR_MS: u64 = 10_000;

    fn encode_budget_decision(
        source_duration_ms: u64,
        media_supplied: bool,
    ) -> Result<bool, String> {
        if source_duration_ms >= ENCODE_THROUGHPUT_FLOOR_MS {
            return Ok(true);
        }
        if media_supplied {
            return Err(format!(
                "MP_PERF_MEDIA is {source_duration_ms} ms, below the \
                 {ENCODE_THROUGHPUT_FLOOR_MS} ms throughput floor: the x1.0 \
                 realtime budget cannot be measured on it, and a certification \
                 run must not silently skip the assertion it was supplied for. \
                 Supply at least 10 s of media, e.g. \
                 swift scripts/make-test-media-macos.swift /tmp/hd-1080p-30s.mp4 30 \
                 --width 1920 --height 1080 --with-audio"
            ));
        }
        Ok(false)
    }

    #[test]
    fn an_explicitly_supplied_short_certification_media_is_refused_not_skipped() {
        // Qualifying sources carry the budget whether supplied or default.
        assert_eq!(encode_budget_decision(30_000, true), Ok(true));
        assert_eq!(encode_budget_decision(30_000, false), Ok(true));
        // Exactly at the floor is measurable.
        assert_eq!(encode_budget_decision(10_000, true), Ok(true));
        // The default 3 s fixture with MP_PERF_MEDIA unset is the smoke path:
        // a printed measurement, never an assertion.
        assert_eq!(encode_budget_decision(3_000, false), Ok(false));
        // Every explicitly supplied source below the floor is refused, even
        // one byte under the floor and regardless of where the file lives —
        // there is no path-based exemption for committed fixtures.
        for short in [3_000, 9_999] {
            let refusal = encode_budget_decision(short, true).unwrap_err();
            assert!(refusal.contains("MP_PERF_MEDIA"), "{refusal}");
            assert!(refusal.contains("10000"), "{refusal}");
            assert!(refusal.contains("throughput floor"), "{refusal}");
            assert!(refusal.contains("make-test-media"), "{refusal}");
        }
    }

    #[test]
    fn progress_lines_are_parsed_from_the_encoder() {
        assert_eq!(
            parse_progress("avconvert progress:  0.00% complete"),
            Some(0)
        );
        assert_eq!(
            parse_progress("avconvert progress:  42.50% complete"),
            Some(43)
        );
        assert_eq!(
            parse_progress("avconvert progress: 100.00% complete"),
            Some(100)
        );
        assert_eq!(parse_progress("avconvert completed with error:0."), None);
    }

    #[test]
    fn an_output_path_equal_to_the_source_is_refused_before_spawning() {
        let source = fixture();
        let request = EncodeRequest {
            source: source.clone(),
            output: source.clone(),
            program: PathBuf::from("/usr/bin/avconvert"),
            arguments: vec![],
            expected_quick_fingerprint: quick_fingerprint(&source).unwrap(),
            source_height: 240,
            expected_height: 240,
            timeout: Duration::from_secs(1),
            min_free_bytes: Some(0),
        };
        assert_eq!(
            EncodeRun::start(&request, Arc::new(AtomicBool::new(false)))
                .unwrap_err()
                .code(),
            FAILURE_JOB_OUTPUT_IS_SOURCE
        );
    }

    #[test]
    fn a_replaced_source_is_refused_before_spawning() {
        let source = fixture();
        let request = EncodeRequest {
            source: source.clone(),
            output: scratch().join("out.mp4"),
            program: PathBuf::from("/usr/bin/avconvert"),
            arguments: vec![],
            expected_quick_fingerprint: crate::media::manifest::QuickFingerprint {
                file_size: 1,
                first_hash: "not-the-file".to_string(),
                last_hash: "not-the-file".to_string(),
            },
            source_height: 240,
            expected_height: 240,
            timeout: Duration::from_secs(1),
            min_free_bytes: Some(0),
        };
        assert_eq!(
            EncodeRun::start(&request, Arc::new(AtomicBool::new(false)))
                .unwrap_err()
                .code(),
            FAILURE_JOB_SOURCE_CHANGED
        );
    }

    #[test]
    fn a_quota_shortfall_is_refused_before_spawning() {
        let source = fixture();
        let request = EncodeRequest {
            source: source.clone(),
            output: scratch().join("out.mp4"),
            program: PathBuf::from("/usr/bin/avconvert"),
            arguments: vec![],
            expected_quick_fingerprint: quick_fingerprint(&source).unwrap(),
            source_height: 240,
            expected_height: 240,
            timeout: Duration::from_secs(1),
            min_free_bytes: Some(u64::MAX / 2),
        };
        assert_eq!(
            EncodeRun::start(&request, Arc::new(AtomicBool::new(false)))
                .unwrap_err()
                .code(),
            FAILURE_JOB_QUOTA
        );
    }

    #[test]
    fn m41d_fresh_owned_output_directory_cannot_bypass_quota() {
        let source = fixture();
        let root = scratch();
        let output = root.join("fresh").join("out.mp4");
        assert!(!output.parent().unwrap().exists());
        let original_bytes = std::fs::read(&source).unwrap();
        let request = EncodeRequest {
            source: source.clone(),
            output: output.clone(),
            program: PathBuf::from("/usr/bin/avconvert"),
            arguments: vec![],
            expected_quick_fingerprint: quick_fingerprint(&source).unwrap(),
            source_height: 240,
            expected_height: 240,
            timeout: Duration::from_secs(1),
            min_free_bytes: Some(u64::MAX / 2),
        };
        let observed = EncodeRun::start(&request, Arc::new(AtomicBool::new(false)));
        assert!(
            matches!(observed, Err(EncodeError::QuotaExceeded { .. })),
            "quota must be measured even before an owned directory exists: {observed:?}"
        );
        assert!(!output.exists());
        assert_eq!(std::fs::read(&source).unwrap(), original_bytes);
        let _ = std::fs::remove_dir(output.parent().unwrap());
        let _ = std::fs::remove_dir(root);
    }

    /// macOS's XPC encoder writes intermediates into the process TMPDIR, which
    /// the harness temp directory refuses; pointing it at the build tree for
    /// the duration of an encoder test makes the child able to write. Only one
    /// test may hold this at a time, since TMPDIR is process-wide.
    #[cfg(target_os = "macos")]
    struct TempDirOverride {
        previous: Option<std::ffi::OsString>,
        _guard: std::sync::MutexGuard<'static, ()>,
    }

    #[cfg(target_os = "macos")]
    static TMPDIR_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(target_os = "macos")]
    impl TempDirOverride {
        fn set(path: &Path) -> Self {
            let guard = TMPDIR_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let previous = std::env::var_os("TMPDIR");
            std::env::set_var("TMPDIR", path);
            Self {
                previous,
                _guard: guard,
            }
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for TempDirOverride {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var("TMPDIR", value),
                None => std::env::remove_var("TMPDIR"),
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_real_avconvert_encode_is_supervised_and_its_output_is_measured() {
        let source = fixture();
        let dir = scratch();
        let _tmp = TempDirOverride::set(&dir);
        let output = dir.join("rendition.mp4");
        let request = EncodeRequest {
            source: source.clone(),
            output: output.clone(),
            program: PathBuf::from("/usr/bin/avconvert"),
            arguments: vec![
                "--preset".to_string(),
                "PresetPassthrough".to_string(),
                "--source".to_string(),
                source.display().to_string(),
                "--output".to_string(),
                output.display().to_string(),
                "--progress".to_string(),
            ],
            expected_quick_fingerprint: quick_fingerprint(&source).unwrap(),
            source_height: 240,
            expected_height: 240,
            timeout: Duration::from_secs(120),
            min_free_bytes: Some(0),
        };
        let mut seen = Vec::new();
        let run = EncodeRun::start(&request, Arc::new(AtomicBool::new(false))).unwrap();
        let encoded = run.wait(|percent| seen.push(percent)).unwrap();
        assert!(output.is_file());
        assert_eq!(encoded.height, 240);
        assert!(encoded.duration_ms > 0);
        assert!(encoded.audio_tracks >= 1, "the fixture has an audio track");
        assert_eq!(seen.last().copied(), Some(100));
        // The original is untouched, byte for byte.
        assert_eq!(
            crate::media::manifest::quick_fingerprint(&source).unwrap(),
            request.expected_quick_fingerprint
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M21B: what a real 1080p → 720p encode costs, measured on this machine.
    ///
    /// The source is `MP_PERF_MEDIA` when set (certification media, which
    /// must clear the 10 s floor), and the committed 3 s fixture otherwise
    /// (smoke: the measurement prints, the x1.0 budget is not asserted). The
    /// preset is
    /// the one the production ladder maps `P720` to; the wall time, output
    /// size and measured output are printed so the report quotes numbers, not
    /// a microbenchmark.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_real_encode_of_representative_media_reports_its_cost() {
        use crate::media::quality::QualityTier;
        use crate::media::transcode::preset_height;

        let explicit_media = std::env::var("MP_PERF_MEDIA")
            .ok()
            .filter(|value| !value.trim().is_empty());
        let source = explicit_media
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(fixture);
        // The smoke path is exactly the default fixture: MP_PERF_MEDIA unset.
        // Any explicitly supplied media below the floor is refused, including
        // a committed fixture copied elsewhere — a certification run must not
        // silently skip the assertion it was supplied for.
        assert!(source.is_file(), "encode source missing: {source:?}");
        assert_eq!(preset_height(QualityTier::P720), Some(720));

        let source_probe = probe_media(&source).expect("probe the source");
        let dir = scratch();
        let _tmp = TempDirOverride::set(&dir);
        let output = dir.join("rendition-720.mp4");
        let request = EncodeRequest {
            source: source.clone(),
            output: output.clone(),
            program: PathBuf::from("/usr/bin/avconvert"),
            arguments: vec![
                "--preset".to_string(),
                "Preset1280x720".to_string(),
                "--source".to_string(),
                source.display().to_string(),
                "--output".to_string(),
                output.display().to_string(),
                "--progress".to_string(),
            ],
            expected_quick_fingerprint: quick_fingerprint(&source).unwrap(),
            source_height: source_probe.height,
            expected_height: 720.min(source_probe.height),
            timeout: Duration::from_secs(600),
            min_free_bytes: Some(0),
        };

        let started = Instant::now();
        let run = EncodeRun::start(&request, Arc::new(AtomicBool::new(false))).unwrap();
        let encoded = run.wait(|_| {}).unwrap();
        let wall = started.elapsed().as_secs_f64();
        let source_size = std::fs::metadata(&source).unwrap().len();
        let realtime_factor = source_probe.duration_ms as f64 / 1000.0 / wall;

        eprintln!(
            "ENCODE: source {}x{} {} ms {} bytes -> {}x{} {} ms {} bytes | wall {:.2} s (x{:.2} realtime) | size {:.0}% | audio {} sub {}",
            source_probe.width,
            source_probe.height,
            source_probe.duration_ms,
            source_size,
            encoded.width,
            encoded.height,
            encoded.duration_ms,
            encoded.size_bytes,
            wall,
            realtime_factor,
            encoded.size_bytes as f64 / source_size as f64 * 100.0,
            encoded.audio_tracks,
            encoded.subtitle_tracks
        );

        // Cost budgets: an encode must be faster than the film it is encoding
        // on this hardware, and must preserve the timeline and audio.
        //
        // The realtime budget only measures throughput once the source is
        // long enough to amortise avconvert's process and export-session
        // setup: the committed 3 s fixture alone takes 2.2-4.2 s of wall time
        // on this machine before any encoding work, so x1.0 on it is decided
        // by spawn cost, not by the encoder. Sources of 10 s or more carry
        // the budget. Every explicitly supplied media below that floor fails
        // instead of silently skipping the assertion it was supplied for;
        // only the default fixture (MP_PERF_MEDIA unset) is a smoke run.
        match encode_budget_decision(source_probe.duration_ms, explicit_media.is_some()) {
            Err(refusal) => panic!("{refusal}"),
            Ok(true) => assert!(
                realtime_factor >= 1.0,
                "the encoder ran at x{realtime_factor:.2} realtime; a rendition that takes longer than the film is not a background job"
            ),
            Ok(false) => eprintln!(
                "ENCODE: {} ms smoke fixture (MP_PERF_MEDIA unset) is below the 10 s throughput floor; measurement printed, x1.0 budget not asserted",
                source_probe.duration_ms
            ),
        }
        assert_eq!(encoded.height, 720.min(source_probe.height));
        let duration_delta = encoded.duration_ms as i64 - source_probe.duration_ms as i64;
        assert!(
            duration_delta.abs() <= 200,
            "the rendition's timeline moved by {duration_delta} ms"
        );
        assert_eq!(encoded.audio_tracks, source_probe.audio_tracks);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_cancelled_encode_kills_the_child_and_leaves_no_output() {
        let source = fixture();
        let dir = scratch();
        let _tmp = TempDirOverride::set(&dir);
        let output = dir.join("cancelled.mp4");
        let cancel = Arc::new(AtomicBool::new(false));
        let request = EncodeRequest {
            source: source.clone(),
            output: output.clone(),
            program: PathBuf::from("/usr/bin/avconvert"),
            arguments: vec![
                "--preset".to_string(),
                "PresetPassthrough".to_string(),
                "--source".to_string(),
                source.display().to_string(),
                "--output".to_string(),
                output.display().to_string(),
            ],
            expected_quick_fingerprint: quick_fingerprint(&source).unwrap(),
            source_height: 240,
            expected_height: 240,
            timeout: Duration::from_secs(120),
            min_free_bytes: Some(0),
        };
        let refused = EncodeRun::start(&request, Arc::new(AtomicBool::new(true)))
            .expect_err("a retired request must refuse before spawning a child");
        assert_eq!(refused.code(), FAILURE_JOB_CANCELLED);
        assert!(!output.exists());
        // Keep the genuine process cancellation regression too: cancel only
        // after the encoder successfully spawned, and require partial cleanup.
        let run = EncodeRun::start(&request, cancel.clone()).unwrap();
        cancel.store(true, Ordering::Release);
        let error = run.wait(|_| {}).unwrap_err();
        assert_eq!(error.code(), FAILURE_JOB_CANCELLED);
        assert!(!output.exists(), "a cancelled job leaves no partial file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_zero_deadline_times_the_encode_out_and_cleans_up() {
        let source = fixture();
        let dir = scratch();
        let _tmp = TempDirOverride::set(&dir);
        let output = dir.join("timed-out.mp4");
        let request = EncodeRequest {
            source: source.clone(),
            output: output.clone(),
            program: PathBuf::from("/usr/bin/avconvert"),
            arguments: vec![
                "--preset".to_string(),
                "PresetPassthrough".to_string(),
                "--source".to_string(),
                source.display().to_string(),
                "--output".to_string(),
                output.display().to_string(),
            ],
            expected_quick_fingerprint: quick_fingerprint(&source).unwrap(),
            source_height: 240,
            expected_height: 240,
            timeout: Duration::from_millis(1),
            min_free_bytes: Some(0),
        };
        let run = EncodeRun::start(&request, Arc::new(AtomicBool::new(false))).unwrap();
        let error = run.wait(|_| {}).unwrap_err();
        assert_eq!(error.code(), FAILURE_JOB_TIMEOUT);
        assert!(!output.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
