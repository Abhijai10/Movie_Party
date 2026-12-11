//! Sharing unprotected media (M15).
//!
//! "Share" here means one narrow thing: the host plays a local, unprotected
//! file through Local Perfect and lets the people in the room watch it. It is
//! never screen capture, never a stream of a provider page, never a re-upload,
//! and never a way around DRM or a platform's capture protection.
//!
//! Consent is explicit, per media, session-scoped and revocable, and while it
//! is active the desktop shows a visible indicator. Revoking it stops future
//! grants immediately; the audit trail records what was granted and when.

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const FAILURE_SHARE_NO_CONSENT: &str = "MP-SHARE-001";
pub const FAILURE_SHARE_PROTECTED: &str = "MP-SHARE-002";
pub const FAILURE_SHARE_NOT_LOCAL: &str = "MP-SHARE-003";

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ShareError {
    #[error("{FAILURE_SHARE_NO_CONSENT}: the host has not consented to share this media")]
    NoConsent,
    #[error(
        "{FAILURE_SHARE_PROTECTED}: DRM-protected or unknown-protection media is never shared"
    )]
    Protected,
    #[error("{FAILURE_SHARE_NOT_LOCAL}: only a local file can be shared")]
    NotLocal,
}

impl ShareError {
    pub fn code(&self) -> &'static str {
        match self {
            ShareError::NoConsent => FAILURE_SHARE_NO_CONSENT,
            ShareError::Protected => FAILURE_SHARE_PROTECTED,
            ShareError::NotLocal => FAILURE_SHARE_NOT_LOCAL,
        }
    }
}

/// What we know about a file's protection. Unknown is refused: the safe answer
/// to "may I share this?" is never.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Protection {
    /// A plain file the host owns.
    Unprotected,
    /// DRM, or a platform that forbids capture.
    Protected,
    /// Not inspected yet.
    Unknown,
}

impl Protection {
    fn shareable(self) -> bool {
        matches!(self, Protection::Unprotected)
    }
}

/// Where the media came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShareOrigin {
    /// A local file on the host's disk.
    LocalFile,
    /// A provider page, a browser tab or a remote URL.
    Remote,
}

/// One media the host may share, with what is known about it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareCandidate {
    pub fingerprint: String,
    pub display_name: String,
    pub origin: ShareOrigin,
    pub protection: Protection,
}

/// A consent record the host granted, kept for the audit trail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareGrant {
    pub fingerprint: String,
    pub display_name: String,
    pub granted_at_ms: u64,
}

/// The visible privacy state of the room, shown on the desktop while anything
/// is being shared.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharePrivacyState {
    pub sharing: bool,
    pub active: Option<ShareGrant>,
    /// Every grant of this session, revoked or not.
    pub history: Vec<ShareGrant>,
}

/// Session-scoped sharing consent.
#[derive(Debug, Clone, Default)]
pub struct SharePolicy {
    state: SharePrivacyState,
}

impl SharePolicy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn state(&self) -> &SharePrivacyState {
        &self.state
    }

    /// The host pressed "share this with the room" and confirmed.
    pub fn grant(&mut self, media: ShareCandidate, now_ms: u64) -> Result<ShareGrant, ShareError> {
        if media.origin != ShareOrigin::LocalFile {
            return Err(ShareError::NotLocal);
        }
        if !media.protection.shareable() {
            return Err(ShareError::Protected);
        }
        let grant = ShareGrant {
            fingerprint: media.fingerprint,
            display_name: media.display_name,
            granted_at_ms: now_ms,
        };
        self.state.history.push(grant.clone());
        self.state.active = Some(grant.clone());
        self.state.sharing = true;
        Ok(grant)
    }

    /// Start playing a candidate the host already granted.
    pub fn resume(&mut self, fingerprint: &str) -> Result<(), ShareError> {
        match self
            .state
            .history
            .iter()
            .find(|grant| grant.fingerprint == fingerprint)
        {
            Some(grant) => {
                self.state.active = Some(grant.clone());
                self.state.sharing = true;
                Ok(())
            }
            None => Err(ShareError::NoConsent),
        }
    }

    /// Stop sharing. Immediate, and the indicator goes out with it.
    pub fn revoke(&mut self) {
        self.state.sharing = false;
        self.state.active = None;
    }

    /// Whether this fingerprint is still covered by a live grant.
    pub fn may_share(&self, fingerprint: &str) -> bool {
        self.state.sharing
            && self
                .state
                .active
                .as_ref()
                .is_some_and(|grant| grant.fingerprint == fingerprint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_file() -> ShareCandidate {
        ShareCandidate {
            fingerprint: "blake3-film".to_string(),
            display_name: "Film (2019).mkv".to_string(),
            origin: ShareOrigin::LocalFile,
            protection: Protection::Unprotected,
        }
    }

    #[test]
    fn nothing_is_shared_before_the_host_consents() {
        let mut policy = SharePolicy::new();
        assert!(!policy.state().sharing);
        assert!(!policy.may_share("blake3-film"));
        assert!(policy.state().active.is_none());
        assert_eq!(
            policy.resume("blake3-film").unwrap_err(),
            ShareError::NoConsent
        );
    }

    #[test]
    fn drm_protected_or_unknown_media_is_never_shareable() {
        for protection in [Protection::Protected, Protection::Unknown] {
            let mut policy = SharePolicy::new();
            let mut media = local_file();
            media.protection = protection;
            let error = policy.grant(media, 1_000).unwrap_err();
            assert_eq!(error, ShareError::Protected);
            assert_eq!(error.code(), "MP-SHARE-002");
            assert!(!policy.state().sharing);
        }
    }

    #[test]
    fn a_provider_page_or_tab_is_never_shareable() {
        let mut policy = SharePolicy::new();
        let mut media = local_file();
        media.origin = ShareOrigin::Remote;
        assert_eq!(
            policy.grant(media, 1_000).unwrap_err(),
            ShareError::NotLocal
        );
        assert!(!policy.state().sharing);
    }

    #[test]
    fn a_grant_turns_the_indicator_on_and_is_scope_limited_to_that_media() {
        let mut policy = SharePolicy::new();
        let grant = policy.grant(local_file(), 5_000).expect("grant");
        assert_eq!(grant.granted_at_ms, 5_000);
        assert!(policy.state().sharing);
        assert!(policy.may_share("blake3-film"));
        assert!(!policy.may_share("another-film"));
    }

    #[test]
    fn revoking_stops_sharing_and_keeps_the_audit_trail() {
        let mut policy = SharePolicy::new();
        policy.grant(local_file(), 1_000).expect("grant");
        policy.revoke();
        assert!(!policy.state().sharing);
        assert!(!policy.may_share("blake3-film"));
        assert!(policy.state().active.is_none());
        assert_eq!(policy.state().history.len(), 1, "the grant stays on record");

        assert_eq!(policy.resume("blake3-film"), Ok(()));
        assert!(policy.may_share("blake3-film"));
        assert_eq!(policy.state().history.len(), 1);
    }

    #[test]
    fn every_refusal_carries_a_stable_code() {
        assert_eq!(ShareError::NoConsent.code(), "MP-SHARE-001");
        assert_eq!(ShareError::Protected.code(), "MP-SHARE-002");
        assert_eq!(ShareError::NotLocal.code(), "MP-SHARE-003");
    }
}
