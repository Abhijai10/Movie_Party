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
/// M20B: only the host owns the source, so only the host can share it.
pub const FAILURE_SHARE_NOT_HOST: &str = "MP-SHARE-004";
/// M20B: a grant from an older room generation is not reusable.
pub const FAILURE_SHARE_STALE: &str = "MP-SHARE-005";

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
    #[error("{FAILURE_SHARE_NOT_HOST}: only the host can share the room's media")]
    NotHost,
    #[error("{FAILURE_SHARE_STALE}: this consent belongs to an earlier room or source generation")]
    StaleConsent,
}

impl ShareError {
    pub fn code(&self) -> &'static str {
        match self {
            ShareError::NoConsent => FAILURE_SHARE_NO_CONSENT,
            ShareError::Protected => FAILURE_SHARE_PROTECTED,
            ShareError::NotLocal => FAILURE_SHARE_NOT_LOCAL,
            ShareError::NotHost => FAILURE_SHARE_NOT_HOST,
            ShareError::StaleConsent => FAILURE_SHARE_STALE,
        }
    }
}

pub fn share_error_code(error: &ShareError) -> &'static str {
    error.code()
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
    /// The room and source generation the host consented in (M20B). A grant
    /// never outlives that room.
    #[serde(default)]
    pub room_id: Option<String>,
    #[serde(default)]
    pub session_generation: u64,
    /// Revoked grants stay in the history as evidence, and can never be
    /// resumed.
    #[serde(default)]
    pub revoked: bool,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub actor_id: Option<String>,
    #[serde(default)]
    pub grant_id: String,
}

/// Which room generation a grant belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShareConsent {
    pub room_id: Option<String>,
    pub session_generation: u64,
    pub source_id: Option<String>,
    pub actor_id: Option<String>,
}
impl ShareConsent {
    fn complete(&self) -> bool {
        [&self.room_id, &self.source_id, &self.actor_id]
            .into_iter()
            .all(|value| value.as_ref().is_some_and(|value| !value.is_empty()))
    }
}

impl ShareGrant {
    pub fn matches(&self, consent: &ShareConsent) -> bool {
        consent.complete()
            && !self.revoked
            && self.source_id == consent.source_id
            && self.actor_id == consent.actor_id
            && self.session_generation == consent.session_generation
            && self.room_id == consent.room_id
    }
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

    /// The live consent, if the host has granted one in this generation.
    pub fn active(&self) -> Option<ShareGrant> {
        self.state
            .active
            .clone()
            .filter(|grant| !grant.revoked && self.state.sharing)
    }

    /// The host pressed "share this with the room" and confirmed.
    pub fn grant(
        &mut self,
        media: ShareCandidate,
        now_ms: u64,
        consent: ShareConsent,
    ) -> Result<ShareGrant, ShareError> {
        if media.origin != ShareOrigin::LocalFile {
            return Err(ShareError::NotLocal);
        }
        if !media.protection.shareable() {
            return Err(ShareError::Protected);
        }
        if !consent.complete() {
            return Err(ShareError::StaleConsent);
        }
        // A new confirmation retires every previous grant, including one
        // from the same actor and source in the same millisecond.
        self.revoke();
        let grant = ShareGrant {
            fingerprint: media.fingerprint,
            display_name: media.display_name,
            granted_at_ms: now_ms,
            room_id: consent.room_id,
            session_generation: consent.session_generation,
            revoked: false,
            source_id: consent.source_id,
            actor_id: consent.actor_id,
            grant_id: uuid::Uuid::now_v7().to_string(),
        };
        if self.state.history.len() >= 64 {
            self.state.history.remove(0);
        }
        self.state.history.push(grant.clone());
        self.state.active = Some(grant.clone());
        self.state.sharing = true;
        Ok(grant)
    }

    /// Start playing a candidate the host already granted, in the *same* room
    /// generation. A revoked grant, or one from an earlier room, cannot be
    /// reused (M20B).
    pub fn resume(&mut self, fingerprint: &str, consent: &ShareConsent) -> Result<(), ShareError> {
        let known_media = self
            .state
            .history
            .iter()
            .any(|grant| grant.fingerprint == fingerprint);
        if self
            .active()
            .is_some_and(|grant| grant.fingerprint == fingerprint && grant.matches(consent))
        {
            Ok(())
        } else if known_media {
            Err(ShareError::StaleConsent)
        } else {
            Err(ShareError::NoConsent)
        }
    }

    /// Stop sharing. Immediate, and the indicator goes out with it. The grant
    /// itself stays in the history, marked revoked, so a later `resume` fails.
    pub fn revoke(&mut self) {
        self.state.sharing = false;
        if let Some(active) = self.state.active.take() {
            if let Some(recorded) = self
                .state
                .history
                .iter_mut()
                .rev()
                .find(|grant| grant.grant_id == active.grant_id && !grant.revoked)
            {
                recorded.revoked = true;
            }
        }
    }

    /// Whether this fingerprint is still covered by a live grant.
    pub fn may_share(&self, fingerprint: &str, consent: &ShareConsent) -> bool {
        self.state.sharing
            && self
                .state
                .active
                .as_ref()
                .is_some_and(|grant| grant.fingerprint == fingerprint && grant.matches(consent))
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

    fn consent() -> ShareConsent {
        ShareConsent {
            room_id: Some("room-1".to_string()),
            session_generation: 7,
            source_id: Some("source-1".into()),
            actor_id: Some("host-1".into()),
        }
    }

    #[test]
    fn nothing_is_shared_before_the_host_consents() {
        let mut policy = SharePolicy::new();
        assert!(!policy.state().sharing);
        assert!(!policy.may_share("blake3-film", &consent()));
        assert!(policy.state().active.is_none());
        assert_eq!(
            policy.resume("blake3-film", &consent()).unwrap_err(),
            ShareError::NoConsent
        );
    }

    #[test]
    fn drm_protected_or_unknown_media_is_never_shareable() {
        for protection in [Protection::Protected, Protection::Unknown] {
            let mut policy = SharePolicy::new();
            let mut media = local_file();
            media.protection = protection;
            let error = policy.grant(media, 1_000, consent()).unwrap_err();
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
            policy.grant(media, 1_000, consent()).unwrap_err(),
            ShareError::NotLocal
        );
        assert!(!policy.state().sharing);
    }

    #[test]
    fn a_grant_turns_the_indicator_on_and_is_scope_limited_to_that_media() {
        let mut policy = SharePolicy::new();
        let grant = policy.grant(local_file(), 5_000, consent()).expect("grant");
        assert_eq!(grant.granted_at_ms, 5_000);
        assert_eq!(grant.session_generation, 7);
        assert!(policy.state().sharing);
        assert!(policy.may_share("blake3-film", &consent()));
        assert!(!policy.may_share("another-film", &consent()));
    }

    #[test]
    fn revoking_stops_sharing_and_a_revoked_grant_can_never_be_reused() {
        let mut policy = SharePolicy::new();
        policy.grant(local_file(), 1_000, consent()).expect("grant");
        policy.revoke();
        assert!(!policy.state().sharing);
        assert!(!policy.may_share("blake3-film", &consent()));
        assert!(policy.state().active.is_none());
        assert_eq!(policy.state().history.len(), 1, "the grant stays on record");

        // M20B reverses the old "resume revives it" behaviour on purpose:
        // revoking must stop the future transfer, not pause it.
        assert_eq!(
            policy.resume("blake3-film", &consent()),
            Err(ShareError::StaleConsent)
        );
        assert!(!policy.may_share("blake3-film", &consent()));
        assert_eq!(policy.state().history.len(), 1);
    }

    #[test]
    fn a_grant_from_an_earlier_room_generation_is_not_reused() {
        let mut policy = SharePolicy::new();
        policy.grant(local_file(), 1_000, consent()).expect("grant");
        let later_room = ShareConsent {
            room_id: Some("room-1".to_string()),
            session_generation: 8,
            ..consent()
        };
        assert_eq!(
            policy.resume("blake3-film", &later_room),
            Err(ShareError::StaleConsent)
        );
        assert_eq!(
            policy.resume(
                "blake3-film",
                &ShareConsent {
                    room_id: Some("room-2".to_string()),
                    session_generation: 7,
                    ..consent()
                }
            ),
            Err(ShareError::StaleConsent)
        );
        assert!(policy.resume("blake3-film", &consent()).is_ok());
    }

    #[test]
    fn m41d_duplicate_grant_same_clock_old_actor_source_and_history_bound() {
        let mut policy = SharePolicy::new();
        let first = policy.grant(local_file(), 1000, consent()).unwrap();
        let second = policy.grant(local_file(), 1000, consent()).unwrap();
        assert_ne!(first.grant_id, second.grant_id);
        assert!(policy.state().history[0].revoked);
        assert!(policy.active().unwrap().matches(&consent()));
        for stale in [
            ShareConsent {
                source_id: Some("new-source".into()),
                ..consent()
            },
            ShareConsent {
                actor_id: Some("new-host".into()),
                ..consent()
            },
        ] {
            assert_eq!(
                policy.resume("blake3-film", &stale),
                Err(ShareError::StaleConsent)
            );
        }
        policy.revoke();
        assert_eq!(
            policy.resume("blake3-film", &consent()),
            Err(ShareError::StaleConsent)
        );
        for _ in 0..100 {
            policy.grant(local_file(), 1000, consent()).unwrap();
        }
        assert_eq!(policy.state().history.len(), 64);
        assert_eq!(
            policy.state().history.iter().filter(|g| !g.revoked).count(),
            1
        );
        policy.revoke();
        assert!(policy.state().history.iter().all(|g| g.revoked));
    }

    #[test]
    fn every_refusal_carries_a_stable_code() {
        assert_eq!(ShareError::NoConsent.code(), "MP-SHARE-001");
        assert_eq!(ShareError::Protected.code(), "MP-SHARE-002");
        assert_eq!(ShareError::NotLocal.code(), "MP-SHARE-003");
        assert_eq!(ShareError::NotHost.code(), "MP-SHARE-004");
        assert_eq!(ShareError::StaleConsent.code(), "MP-SHARE-005");
    }
}
