//! Authorized transcoding (M15).
//!
//! A host may offer guests a lighter rendition of a file *the host owns and is
//! already sharing through Local Perfect*. Transcoding never touches DRM or a
//! protected stream: only a plain local file that the user explicitly consented
//! to re-encode, one session at a time, with the original always kept.
//!
//! This module is the decision layer: consent, authorization and the plan.
//! The encode itself runs through an [`EncoderBackend`]; the libmpv re-encode
//! wiring is not part of this module and the shipped backend reports itself
//! unavailable until it lands, so a plan can never silently become "did
//! nothing but said yes".
//!
//! Error codes: `MP-TRANSCODE-001` no consent, `-002` unauthorized source,
//! `-003` tier above the source, `-004` encoder unavailable.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::media::quality::QualityTier;

pub const FAILURE_NO_CONSENT: &str = "MP-TRANSCODE-001";
pub const FAILURE_UNAUTHORIZED_SOURCE: &str = "MP-TRANSCODE-002";
pub const FAILURE_TIER_ABOVE_SOURCE: &str = "MP-TRANSCODE-003";
pub const FAILURE_ENCODER_UNAVAILABLE: &str = "MP-TRANSCODE-004";

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TranscodeError {
    #[error("{FAILURE_NO_CONSENT}: no revocable consent covers this media and tier")]
    NoConsent,
    #[error("{FAILURE_UNAUTHORIZED_SOURCE}: only a local file the host owns may be transcoded")]
    UnauthorizedSource,
    #[error("{FAILURE_TIER_ABOVE_SOURCE}: a transcode never exceeds the source")]
    TierAboveSource,
    #[error("{FAILURE_ENCODER_UNAVAILABLE}: no encoder backend can run this plan")]
    EncoderUnavailable,
}

impl TranscodeError {
    pub fn code(&self) -> &'static str {
        match self {
            TranscodeError::NoConsent => FAILURE_NO_CONSENT,
            TranscodeError::UnauthorizedSource => FAILURE_UNAUTHORIZED_SOURCE,
            TranscodeError::TierAboveSource => FAILURE_TIER_ABOVE_SOURCE,
            TranscodeError::EncoderUnavailable => FAILURE_ENCODER_UNAVAILABLE,
        }
    }
}

/// Where a request to transcode came from. Only sources that are plainly the
/// host's own local files are eligible, ever.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscodeSource {
    /// A file on the host's disk, identified by its content fingerprint.
    LocalFile { path: PathBuf, fingerprint: String },
    /// Anything else — a URL, a browser tab, a provider page, a disc.
    NotEligible(&'static str),
}

/// Revocable, scoped consent. One grant covers one fingerprint at one tier and
/// dies with the session; the UI surfaces it and can revoke it any moment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodeConsent {
    pub fingerprint: String,
    pub tier: QualityTier,
    pub granted_at_ms: u64,
    pub revoked: bool,
}

impl TranscodeConsent {
    pub fn grant(fingerprint: impl Into<String>, tier: QualityTier, now_ms: u64) -> Self {
        Self {
            fingerprint: fingerprint.into(),
            tier,
            granted_at_ms: now_ms,
            revoked: false,
        }
    }

    pub fn revoke(&mut self) {
        self.revoked = true;
    }

    fn covers(&self, fingerprint: &str, tier: QualityTier) -> bool {
        !self.revoked && self.fingerprint == fingerprint && self.tier == tier
    }
}

/// The thing that would actually do the encode.
pub trait EncoderBackend {
    fn can_encode(&self) -> bool;

    /// Short name for the report and refusal text.
    fn name(&self) -> &'static str {
        "unavailable"
    }

    /// The exact process that would encode this plan, or `None` when the
    /// backend cannot express it (for example an input container its decoder
    /// does not open).
    fn command(&self, _plan: &TranscodePlan) -> Option<EncodeCommand> {
        None
    }
}

/// A concrete encode process. Nothing in this module runs it; the caller
/// decides when to start the host's encode and reports its result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodeCommand {
    pub program: PathBuf,
    pub arguments: Vec<String>,
}

/// The backend as it ships: honest about not being wired yet.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableEncoder;

impl EncoderBackend for UnavailableEncoder {
    fn can_encode(&self) -> bool {
        false
    }
}

/// Apple's built-in AVFoundation encoder. It ships with every macOS install,
/// so an authorized local file can be re-encoded without bundling or
/// installing an external tool. It opens the MP4/MOV family only, and it
/// never sees a DRM-protected source because none can enter a plan.
#[derive(Debug, Clone, Copy, Default)]
pub struct AvConvertEncoder;

pub const AV_CONVERT_PATH: &str = "/usr/bin/avconvert";

impl EncoderBackend for AvConvertEncoder {
    fn can_encode(&self) -> bool {
        cfg!(target_os = "macos") && Path::new(AV_CONVERT_PATH).is_file()
    }

    fn name(&self) -> &'static str {
        "avconvert"
    }

    fn command(&self, plan: &TranscodePlan) -> Option<EncodeCommand> {
        if !self.can_encode() {
            return None;
        }
        let preset = avconvert_preset(plan.tier)?;
        let extension = plan
            .original
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())?;
        if !matches!(extension.as_str(), "mp4" | "mov" | "m4v" | "m4a") {
            return None;
        }
        Some(EncodeCommand {
            program: PathBuf::from(AV_CONVERT_PATH),
            arguments: vec![
                "--preset".to_string(),
                preset.to_string(),
                "--source".to_string(),
                plan.original.display().to_string(),
                "--output".to_string(),
                plan.output.display().to_string(),
                "--progress".to_string(),
            ],
        })
    }
}

/// The ladder mapped onto AVFoundation's own presets, and only where the
/// preset's height is no taller than the tier asked for. AVFoundation has no
/// preset below 640x480, so 360p is refused rather than quietly delivered as
/// 480p (M20B).
fn avconvert_preset(tier: QualityTier) -> Option<&'static str> {
    match tier {
        QualityTier::P360 => None,
        QualityTier::P480 => Some("Preset640x480"),
        QualityTier::P720 => Some("Preset1280x720"),
        QualityTier::P1080 => Some("Preset1920x1080"),
        QualityTier::P2160 => Some("Preset3840x2160"),
        QualityTier::Original => None,
    }
}

/// The picture height each preset really produces.
pub fn preset_height(tier: QualityTier) -> Option<u32> {
    match tier {
        QualityTier::P360 => None,
        QualityTier::P480 => Some(480),
        QualityTier::P720 => Some(720),
        QualityTier::P1080 => Some(1080),
        QualityTier::P2160 => Some(2160),
        QualityTier::Original => None,
    }
}

/// Where re-encoded renditions go. Never over the original.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodePlan {
    /// The original file, untouched. It stays the head of the ladder.
    pub original: PathBuf,
    /// Scratch output for this session's rendition.
    pub output: PathBuf,
    pub tier: QualityTier,
    pub fingerprint: String,
}

/// Decides whether a transcode may happen, and to what.
#[derive(Debug, Default)]
pub struct TranscodePlanner {
    consent: Option<TranscodeConsent>,
}

impl TranscodePlanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// The host grants (or re-grants) consent. Revocable at any moment.
    pub fn grant_consent(&mut self, consent: TranscodeConsent) {
        self.consent = Some(consent);
    }

    pub fn revoke_consent(&mut self) {
        if let Some(consent) = self.consent.as_mut() {
            consent.revoke();
        }
    }

    pub fn consent(&self) -> Option<&TranscodeConsent> {
        self.consent.as_ref()
    }

    /// Plan a rendition, or say exactly why not.
    pub fn plan(
        &self,
        source: &TranscodeSource,
        tier: QualityTier,
        source_height: u32,
        encoder: &dyn EncoderBackend,
        scratch_dir: &Path,
    ) -> Result<TranscodePlan, TranscodeError> {
        let (path, fingerprint) = match source {
            TranscodeSource::LocalFile { path, fingerprint } => (path, fingerprint),
            TranscodeSource::NotEligible(_) => return Err(TranscodeError::UnauthorizedSource),
        };

        match tier.max_height() {
            Some(height) if height > source_height => return Err(TranscodeError::TierAboveSource),
            None => return Err(TranscodeError::TierAboveSource),
            Some(_) => {}
        }

        match &self.consent {
            Some(consent) if consent.covers(fingerprint, tier) => {}
            _ => return Err(TranscodeError::NoConsent),
        }

        if !encoder.can_encode() {
            return Err(TranscodeError::EncoderUnavailable);
        }

        Ok(TranscodePlan {
            original: path.clone(),
            // A movie container the built-in encoder can open; the tier is in
            // the name so two renditions of one file never collide.
            output: scratch_dir.join(format!(
                "mp-transcode-{}-{}.mp4",
                fingerprint,
                tier.as_str()
            )),
            tier,
            fingerprint: fingerprint.clone(),
        })
    }

    /// The exact process for an accepted plan, or the honest refusal. Kept
    /// separate from [`TranscodePlanner::plan`] so a plan can be shown (with
    /// its consent trail) even when this host has no usable encoder.
    pub fn encode_command(
        &self,
        plan: &TranscodePlan,
        encoder: &dyn EncoderBackend,
    ) -> Result<EncodeCommand, TranscodeError> {
        encoder
            .command(plan)
            .ok_or(TranscodeError::EncoderUnavailable)
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_file() -> TranscodeSource {
        TranscodeSource::LocalFile {
            path: PathBuf::from("/movies/film.mkv"),
            fingerprint: "blake3-abc123".to_string(),
        }
    }

    fn working_encoder() -> impl EncoderBackend {
        struct Available;
        impl EncoderBackend for Available {
            fn can_encode(&self) -> bool {
                true
            }
        }
        Available
    }

    #[test]
    fn a_provider_tab_or_url_is_never_eligible_for_transcoding() {
        let planner = TranscodePlanner::new();
        for source in [
            TranscodeSource::NotEligible("youtube"),
            TranscodeSource::NotEligible("netflix"),
            TranscodeSource::NotEligible("browser_tab"),
        ] {
            assert_eq!(
                planner
                    .plan(
                        &source,
                        QualityTier::P720,
                        1080,
                        &working_encoder(),
                        Path::new("/tmp")
                    )
                    .unwrap_err(),
                TranscodeError::UnauthorizedSource
            );
        }
    }

    #[test]
    fn no_plan_exists_without_revocable_consent() {
        let planner = TranscodePlanner::new();
        assert_eq!(
            planner
                .plan(
                    &local_file(),
                    QualityTier::P720,
                    1080,
                    &working_encoder(),
                    Path::new("/tmp")
                )
                .unwrap_err(),
            TranscodeError::NoConsent
        );
    }

    #[test]
    fn consent_covers_one_fingerprint_and_tier_only() {
        let mut planner = TranscodePlanner::new();
        planner.grant_consent(TranscodeConsent::grant(
            "blake3-abc123",
            QualityTier::P720,
            1_000,
        ));

        assert!(planner
            .plan(
                &local_file(),
                QualityTier::P720,
                1080,
                &working_encoder(),
                Path::new("/tmp")
            )
            .is_ok());
        assert_eq!(
            planner
                .plan(
                    &local_file(),
                    QualityTier::P480,
                    1080,
                    &working_encoder(),
                    Path::new("/tmp")
                )
                .unwrap_err(),
            TranscodeError::NoConsent
        );

        let other_file = TranscodeSource::LocalFile {
            path: PathBuf::from("/movies/other.mkv"),
            fingerprint: "blake3-other".to_string(),
        };
        assert_eq!(
            planner
                .plan(
                    &other_file,
                    QualityTier::P720,
                    1080,
                    &working_encoder(),
                    Path::new("/tmp")
                )
                .unwrap_err(),
            TranscodeError::NoConsent
        );
    }

    #[test]
    fn revoked_consent_stops_every_later_plan() {
        let mut planner = TranscodePlanner::new();
        planner.grant_consent(TranscodeConsent::grant(
            "blake3-abc123",
            QualityTier::P720,
            1_000,
        ));
        assert!(planner
            .plan(
                &local_file(),
                QualityTier::P720,
                1080,
                &working_encoder(),
                Path::new("/tmp")
            )
            .is_ok());

        planner.revoke_consent();
        assert_eq!(
            planner
                .plan(
                    &local_file(),
                    QualityTier::P720,
                    1080,
                    &working_encoder(),
                    Path::new("/tmp")
                )
                .unwrap_err(),
            TranscodeError::NoConsent
        );
        assert!(
            planner
                .consent()
                .expect("consent kept for the audit trail")
                .revoked
        );
    }

    #[test]
    fn a_plan_never_targets_a_tier_at_or_above_the_source() {
        let mut planner = TranscodePlanner::new();
        planner.grant_consent(TranscodeConsent::grant(
            "blake3-abc123",
            QualityTier::Original,
            1_000,
        ));
        assert_eq!(
            planner
                .plan(
                    &local_file(),
                    QualityTier::Original,
                    1080,
                    &working_encoder(),
                    Path::new("/tmp")
                )
                .unwrap_err(),
            TranscodeError::TierAboveSource
        );
        assert_eq!(
            planner
                .plan(
                    &local_file(),
                    QualityTier::P2160,
                    1080,
                    &working_encoder(),
                    Path::new("/tmp")
                )
                .unwrap_err(),
            TranscodeError::TierAboveSource
        );
    }

    #[test]
    fn the_plan_names_a_scratch_output_and_keeps_the_original() {
        let mut planner = TranscodePlanner::new();
        planner.grant_consent(TranscodeConsent::grant(
            "blake3-abc123",
            QualityTier::P720,
            1_000,
        ));
        let plan = planner
            .plan(
                &local_file(),
                QualityTier::P720,
                1080,
                &working_encoder(),
                Path::new("/tmp/scratch"),
            )
            .expect("plan");
        assert_eq!(plan.original, PathBuf::from("/movies/film.mkv"));
        assert_eq!(
            plan.output,
            PathBuf::from("/tmp/scratch/mp-transcode-blake3-abc123-720p.mp4")
        );
        assert_ne!(plan.original, plan.output);
    }

    #[test]
    fn an_unavailable_encoder_refuses_with_its_own_code() {
        let mut planner = TranscodePlanner::new();
        planner.grant_consent(TranscodeConsent::grant(
            "blake3-abc123",
            QualityTier::P720,
            1_000,
        ));
        let error = planner
            .plan(
                &local_file(),
                QualityTier::P720,
                1080,
                &UnavailableEncoder,
                Path::new("/tmp"),
            )
            .unwrap_err();
        assert_eq!(error, TranscodeError::EncoderUnavailable);
        assert_eq!(error.code(), FAILURE_ENCODER_UNAVAILABLE);
    }

    #[test]
    fn every_error_carries_its_stable_code() {
        assert_eq!(TranscodeError::NoConsent.code(), "MP-TRANSCODE-001");
        assert_eq!(
            TranscodeError::UnauthorizedSource.code(),
            "MP-TRANSCODE-002"
        );
        assert_eq!(TranscodeError::TierAboveSource.code(), "MP-TRANSCODE-003");
        assert_eq!(
            TranscodeError::EncoderUnavailable.code(),
            "MP-TRANSCODE-004"
        );
    }

    #[test]
    fn every_tier_maps_to_an_avconvert_preset() {
        assert_eq!(avconvert_preset(QualityTier::P480), Some("Preset640x480"));
        assert_eq!(avconvert_preset(QualityTier::P720), Some("Preset1280x720"));
        assert_eq!(
            avconvert_preset(QualityTier::P1080),
            Some("Preset1920x1080")
        );
        assert_eq!(
            avconvert_preset(QualityTier::P2160),
            Some("Preset3840x2160")
        );
        assert_eq!(
            avconvert_preset(QualityTier::Original),
            None,
            "original quality is never re-encoded"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_built_in_encoder_builds_the_exact_avconvert_arguments() {
        let plan = TranscodePlan {
            original: PathBuf::from("/movies/film.mp4"),
            output: PathBuf::from("/tmp/scratch/mp-transcode-abc-720p.mp4"),
            tier: QualityTier::P720,
            fingerprint: "abc".to_string(),
        };
        let command = AvConvertEncoder
            .command(&plan)
            .expect("avconvert ships with macOS");
        assert_eq!(command.program, PathBuf::from(AV_CONVERT_PATH));
        assert_eq!(
            command.arguments.join(" "),
            "--preset Preset1280x720 --source /movies/film.mp4 \
             --output /tmp/scratch/mp-transcode-abc-720p.mp4 --progress"
        );
        assert!(
            !command
                .arguments
                .iter()
                .any(|argument| argument == "--replace"),
            "a rendition must never replace the original movie"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_smallest_tier_has_no_encoder_preset_because_avconvert_would_upscale() {
        let plan = TranscodePlan {
            original: PathBuf::from("/movies/film.mp4"),
            output: PathBuf::from("/tmp/scratch/mp-transcode-abc-360p.mp4"),
            tier: QualityTier::P360,
            fingerprint: "abc".to_string(),
        };
        assert_eq!(AvConvertEncoder.command(&plan), None);
        assert_eq!(preset_height(QualityTier::P360), None);
        assert_eq!(preset_height(QualityTier::P720), Some(720));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_container_the_built_in_encoder_cannot_open_is_refused() {
        let plan = TranscodePlan {
            original: PathBuf::from("/movies/film.mkv"),
            output: PathBuf::from("/tmp/scratch/mp-transcode-abc-720p.mp4"),
            tier: QualityTier::P720,
            fingerprint: "abc".to_string(),
        };
        assert_eq!(AvConvertEncoder.command(&plan), None);
        assert_eq!(
            TranscodePlanner::new()
                .encode_command(&plan, &AvConvertEncoder)
                .unwrap_err(),
            TranscodeError::EncoderUnavailable
        );
    }
}
