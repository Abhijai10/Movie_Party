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

/// The thing that would actually do the encode. Shipped as unavailable; the
/// libmpv re-encode wiring reports here when it exists.
pub trait EncoderBackend {
    fn can_encode(&self) -> bool;
}

/// The backend as it ships: honest about not being wired yet.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableEncoder;

impl EncoderBackend for UnavailableEncoder {
    fn can_encode(&self) -> bool {
        false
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
            output: scratch_dir.join(format!("mp-transcode-{}.{}", fingerprint, tier.as_str())),
            tier,
            fingerprint: fingerprint.clone(),
        })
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
            PathBuf::from("/tmp/scratch/mp-transcode-blake3-abc123.720p")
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
}
