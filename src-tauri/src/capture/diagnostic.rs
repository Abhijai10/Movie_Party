//! Historical observations from the retired whole-display diagnostic.
//!
//! Its frame statistics never identified the requested window or title,
//! measured guest playback, or established whether capture was allowed.
//! Existing records may be shown as historical evidence only; this module
//! does not spawn a sampler, request permission or acquire a picture.

use crate::capture::{
    classify_video_capture, failure_action, CaptureAvailability, CaptureFailureAction,
    FrameSampleStats,
};

/// The documented V1 diagnostic sample window (PRD §109).
pub const DIAGNOSTIC_SAMPLE_SECONDS: u16 = 30;

#[derive(Debug, thiserror::Error)]
pub enum DiagnosticError {
    #[error("MP-DIAG-002 No frames were observed. Shared playback is unavailable.")]
    NoFrames,
    #[error("MP-DIAG-003 diagnostic command failed: {0}")]
    Command(String),
}

/// What a completed diagnostic concluded for one provider on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticOutcome {
    pub provider_id: String,
    pub shared_available: bool,
    /// Human-readable reason — always honest, never empty on failure.
    pub reason: String,
    pub sample_seconds: u16,
}

/// Historical frame statistics. The former ffmpeg bridge reported
/// `signalstats` luma summaries; this struct keeps the honest measured
/// values that feed `classify_video_capture`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasuredSample {
    pub frame_count: u32,
    pub mean_luma: f32,
    pub luma_variance: f32,
    pub changed_frame_ratio: f32,
}

/// Classify a measured sample for a provider whose page reports playing.
/// Thin wrapper so callers stay decoupled from the capture module's enum.
pub fn classify_sample(sample: MeasuredSample, provider_playing: bool) -> CaptureAvailability {
    classify_video_capture(FrameSampleStats {
        frame_count: sample.frame_count,
        mean_luma: sample.mean_luma,
        luma_variance: sample.luma_variance,
        changed_frame_ratio: sample.changed_frame_ratio,
        provider_reports_playing: provider_playing,
    })
}

/// Map a classification to the diagnostic outcome, applying the §69
/// failure policy surface (the caller drives the retry count).
pub fn outcome_for_classification(
    provider_id: &str,
    availability: CaptureAvailability,
    attempt: u8,
) -> DiagnosticOutcome {
    use CaptureAvailability::*;
    let evidence = match availability {
        Available => "Display sample observed. It does not verify the selected title or enable shared playback.",
        ProtectedOrBlackFrame => "MP-CAPTURE-002 No usable picture was observed (dark or static sample). Content protection is unknown. Shared playback is unavailable.",
        NoFrames => "MP-DIAG-002 No frames were observed. Shared playback is unavailable.",
        ExternalVerificationPending => "No verified result. Shared playback is unavailable.",
    };
    let reason = match (availability, failure_action(attempt)) {
        (ProtectedOrBlackFrame | NoFrames, CaptureFailureAction::RetryDiagnosticOnce) => {
            format!("{evidence} One diagnostic retry is available.")
        }
        (ProtectedOrBlackFrame | NoFrames, CaptureFailureAction::OfferProviderSyncMode) => format!(
            "{evidence} For a separate-site session, each person controls their own player."
        ),
        _ => evidence.to_owned(),
    };
    DiagnosticOutcome {
        provider_id: provider_id.to_owned(),
        shared_available: false,
        reason,
        sample_seconds: DIAGNOSTIC_SAMPLE_SECONDS,
    }
}

/// Older builds stored a display observation as a provider capability. Keep
/// its original timestamp and duration, but never expose it as playback proof.
/// The database need not be rewritten or the diagnostic repeated.
pub fn present_stored_diagnostic(
    mut record: crate::storage::sqlite::StoredProviderDiagnostic,
) -> crate::storage::sqlite::StoredProviderDiagnostic {
    let legacy = record.shared_available
        || record
            .shared_reason
            .starts_with("MP-CAPTURE-002 protected video could not be captured")
        || record
            .shared_reason
            .starts_with("MP-DIAG-002 no frames captured");
    if legacy {
        record.shared_available = false;
        record.shared_reason = "Earlier display diagnostic. It did not verify the selected title, content protection or shared playback.".to_owned();
    }
    record
}

/// Parse the signalstats output into the measured sample. Frame count is
/// the number of YAVG lines; mean/variance from the luma series; the
/// changed-frame ratio is the fraction of frames whose luma moved more
/// than a small epsilon (static video → ~0).
pub fn parse_luma_stats(path: &std::path::Path) -> Result<MeasuredSample, DiagnosticError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| DiagnosticError::Command(format!("read stats: {e}")))?;
    let lumas: Vec<f32> = text
        .lines()
        .filter_map(|line| {
            line.split("YAVG=").nth(1).and_then(|rest| {
                rest.split_whitespace()
                    .next()
                    .and_then(|value| value.parse::<f32>().ok())
            })
        })
        .collect();
    if lumas.is_empty() {
        return Err(DiagnosticError::NoFrames);
    }
    let frame_count = lumas.len() as u32;
    let mean = lumas.iter().sum::<f32>() / lumas.len() as f32;
    let variance = lumas.iter().map(|luma| (luma - mean).powi(2)).sum::<f32>() / lumas.len() as f32;
    // A frame "changed" when its luma differs from the previous by > 2.0.
    let changed = lumas
        .windows(2)
        .filter(|pair| (pair[0] - pair[1]).abs() > 2.0)
        .count() as f32;
    let changed_ratio = if lumas.len() > 1 {
        changed / (lumas.len() as f32 - 1.0)
    } else {
        0.0
    };
    Ok(MeasuredSample {
        frame_count,
        mean_luma: mean,
        luma_variance: variance,
        changed_frame_ratio: changed_ratio,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b4_no_display_classification_grants_shared_playback() {
        use CaptureAvailability::*;
        for class in [
            Available,
            ProtectedOrBlackFrame,
            NoFrames,
            ExternalVerificationPending,
        ] {
            for attempt in [0, 1, 2] {
                let v = outcome_for_classification("owned-fixture", class, attempt);
                assert!(!v.shared_available);
                assert!(!v.reason.contains("Provider Sync Mode"));
                assert_eq!(v.provider_id, "owned-fixture");
                if matches!(class, ProtectedOrBlackFrame | NoFrames) {
                    assert_eq!(v.reason.contains("One diagnostic retry"), attempt == 0);
                    assert_eq!(v.reason.contains("each person controls"), attempt > 0);
                }
                match class {
                    Available => assert!(v.reason.contains("does not verify")),
                    ProtectedOrBlackFrame => {
                        assert!(v.reason.contains("Content protection is unknown"))
                    }
                    NoFrames => assert!(v.reason.contains("No frames were observed")),
                    ExternalVerificationPending => assert!(v.reason.contains("No verified result")),
                }
            }
        }
    }

    #[test]
    fn b4_visual_metrics_are_not_source_or_protection_evidence() {
        for (luma, variance, change, expected) in [
            (0.1, 0.1, 0.0, "Content protection is unknown"),
            (70.0, 5.0, 0.0, "Content protection is unknown"),
            (70.0, 20.0, 0.8, "does not verify"),
        ] {
            let class = classify_sample(
                MeasuredSample {
                    frame_count: 5,
                    mean_luma: luma,
                    luma_variance: variance,
                    changed_frame_ratio: change,
                },
                true,
            );
            let v = outcome_for_classification("owned-fixture", class, 1);
            assert!(!v.shared_available);
            assert!(v.reason.contains(expected));
        }
    }

    #[test]
    fn b4_old_observations_stay_historical_on_read() {
        use crate::storage::sqlite::StoredProviderDiagnostic;
        for (flag, reason, legacy) in [
            (
                true,
                "Capture verified on this device (sample classified as real video)",
                true,
            ),
            (
                false,
                "MP-CAPTURE-002 protected video could not be captured (black/static frames)",
                true,
            ),
            (
                false,
                "MP-DIAG-002 no frames captured — Shared Mode is unavailable",
                true,
            ),
            (
                false,
                "MP-DIAG-002 No frames were observed. Shared playback is unavailable.",
                false,
            ),
        ] {
            let raw = StoredProviderDiagnostic {
                provider_id: "owned-fixture".into(),
                display_name: "Fixture".into(),
                shared_available: flag,
                shared_reason: reason.into(),
                verified_at_ms: Some(123),
                sample_seconds: 30,
            };
            let shown = present_stored_diagnostic(raw.clone());
            assert!(!shown.shared_available);
            assert_eq!(shown.verified_at_ms, raw.verified_at_ms);
            assert_eq!(shown.sample_seconds, raw.sample_seconds);
            assert_eq!(shown.provider_id, raw.provider_id);
            assert_eq!(shown.display_name, raw.display_name);
            assert_eq!(
                shown
                    .shared_reason
                    .starts_with("Earlier display diagnostic"),
                legacy
            );
            if !legacy {
                assert_eq!(shown, raw);
            }
            assert_eq!(present_stored_diagnostic(shown.clone()), shown);
        }
    }

    #[test]
    fn luma_stats_parse_derives_real_measures() {
        let dir = std::env::temp_dir().join("mp-diag-parse-test");
        std::fs::create_dir_all(&dir).expect("tempdir");
        let path = dir.join("stats.txt");
        // 5 frames: YAVG values 10.0, 12.0, 11.0, 30.0, 32.0
        std::fs::write(
            &path,
            "frame:0 pts:0 lavfi.signalstats.YAVG=10.0\n\
             frame:1 pts:33 lavfi.signalstats.YAVG=12.0\n\
             frame:2 pts:66 lavfi.signalstats.YAVG=11.0\n\
             frame:3 pts:99 lavfi.signalstats.YAVG=30.0\n\
             frame:4 pts:132 lavfi.signalstats.YAVG=32.0\n",
        )
        .expect("write stats");
        let sample = parse_luma_stats(&path).expect("parse");
        assert_eq!(sample.frame_count, 5);
        assert!((sample.mean_luma - 19.0).abs() < 0.01);
        // Deltas |10-12|=2.0, |12-11|=1.0, |11-30|=19.0, |30-32|=2.0 —
        // only the 19.0 delta exceeds the >2.0 threshold → 1 of 4 = 0.25.
        assert!((sample.changed_frame_ratio - 0.25).abs() < 0.01);
        assert!(sample.luma_variance > 0.0);
    }

    #[test]
    fn empty_stats_file_is_no_frames_not_a_crash() {
        let dir = std::env::temp_dir().join("mp-diag-empty-test");
        std::fs::create_dir_all(&dir).expect("tempdir");
        let path = dir.join("stats.txt");
        std::fs::write(&path, "").expect("write stats");
        assert!(matches!(
            parse_luma_stats(&path),
            Err(DiagnosticError::NoFrames)
        ));
    }

    #[test]
    fn classify_sample_feeds_the_existing_black_frame_detector() {
        // Real, changing video on a playing provider → Available.
        assert_eq!(
            classify_sample(
                MeasuredSample {
                    frame_count: 900,
                    mean_luma: 78.0,
                    luma_variance: 320.0,
                    changed_frame_ratio: 0.74,
                },
                true,
            ),
            CaptureAvailability::Available
        );
        // Black frames while playing: no usable picture, not proof of protection.
        assert_eq!(
            classify_sample(
                MeasuredSample {
                    frame_count: 900,
                    mean_luma: 0.4,
                    luma_variance: 0.1,
                    changed_frame_ratio: 0.0,
                },
                true,
            ),
            CaptureAvailability::ProtectedOrBlackFrame
        );
    }
}
