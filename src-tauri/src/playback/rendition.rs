//! Room-wide rendition switching (M20B follow-up).
//!
//! A rendition switch is a two-phase room decision, not a host-local file
//! change. The host prepares the encoded rendition and announces it; every
//! seated guest fetches that exact rendition (by media id) and proves it can
//! read it before anyone leaves the original. Only when every guest is ready
//! does the host commit. A refusal, a missing acknowledgement or a deadline
//! aborts the switch and the room stays on the original file.
//!
//! This module is the protocol only: no player, no network, no clock. The room
//! coordinator (`app_runtime`) drives it with real peer replies and the
//! authoritative player.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::media::manifest::MediaManifest;

pub const FAILURE_STALE_SWITCH: &str = "MP-RENDITION-001";
pub const FAILURE_NOT_A_GUEST: &str = "MP-RENDITION-002";
pub const FAILURE_WRONG_RENDITION: &str = "MP-RENDITION-003";
pub const FAILURE_UNUSABLE_RENDITION: &str = "MP-RENDITION-004";
pub const FAILURE_PREPARE_TIMEOUT: &str = "MP-RENDITION-005";
pub const FAILURE_PREPARE_REJECTED: &str = "MP-RENDITION-006";

/// How long guests get to prove they can read the announced rendition.
///
/// This covers a manifest fetch and one chunk over the room's own link; it is
/// not a transfer deadline, so it stays well below a user's patience.
pub const DEFAULT_PREPARE_TIMEOUT_MS: u64 = 8_000;

/// The rendition the host is about to make room-wide, as guests see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenditionAnnouncement {
    /// Identifies this attempt; replies for any other id are stale.
    pub switch_id: String,
    /// The prepared rendition's media id (content hash of the encoded file).
    pub media_id: String,
    /// The media id the room is on right now. Used to spot a guest that has
    /// already moved (or never had the original).
    pub source_media_id: String,
    pub height: u32,
    pub duration_ms: u64,
    /// The host playhead when the switch started; the commit restores it.
    pub position_ms: u64,
    pub was_playing: bool,
    /// Bumped whenever the room's authorization changes. A guest whose
    /// generation differs must refuse rather than switch under stale rights.
    pub room_generation: u64,
}

impl RenditionAnnouncement {
    /// The position and play state every participant restores on commit.
    pub fn commit_plan(&self) -> (u64, bool) {
        (self.position_ms, self.was_playing)
    }
}

/// One guest's answer to an announcement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenditionReply {
    pub device_id: String,
    pub switch_id: String,
    /// `true` only when the guest read that exact rendition.
    pub ready: bool,
    /// A coded reason when `ready` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// What the room does once the prepare phase has resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenditionVerdict {
    /// Every seated guest is ready: swap everyone to the rendition.
    Commit { position_ms: u64, was_playing: bool },
    /// Stay on the original file; nobody has left it.
    Abort { code: String, reason: String },
}

/// Collects guest acknowledgements for one announcement.
#[derive(Debug)]
pub struct SwitchCoordinator {
    announcement: RenditionAnnouncement,
    expected: BTreeSet<String>,
    replies: BTreeMap<String, Result<(), String>>,
    deadline_ms: u64,
    settled: Option<RenditionVerdict>,
}

impl SwitchCoordinator {
    /// `guests` is the seated roster at prepare time. A guest that leaves
    /// before committing is still expected until the room reconciles; the
    /// caller drops members through [`Self::forget`] when it is told they
    /// disconnected.
    pub fn new(
        announcement: RenditionAnnouncement,
        guests: impl IntoIterator<Item = String>,
        now_ms: u64,
        timeout_ms: u64,
    ) -> Self {
        Self {
            announcement,
            expected: guests.into_iter().collect(),
            replies: BTreeMap::new(),
            deadline_ms: now_ms.saturating_add(timeout_ms),
            settled: None,
        }
    }

    pub fn announcement(&self) -> &RenditionAnnouncement {
        &self.announcement
    }

    pub fn deadline_ms(&self) -> u64 {
        self.deadline_ms
    }

    /// Guests that have not answered yet, in roster order.
    pub fn pending(&self) -> Vec<String> {
        self.expected
            .iter()
            .filter(|device| !self.replies.contains_key(*device))
            .cloned()
            .collect()
    }

    pub fn is_settled(&self) -> bool {
        self.settled.is_some()
    }

    /// Stop waiting for a member (they disconnected mid-prepare). Their
    /// absence can only ever remove a requirement: with everyone else ready
    /// the switch commits, and with nobody left it aborts rather than
    /// committing to an empty room.
    pub fn forget(&mut self, device_id: &str) -> Option<RenditionVerdict> {
        if self.settled.is_some() {
            return self.settled.clone();
        }
        self.expected.remove(device_id);
        self.replies.remove(device_id);
        self.resolve()
    }

    /// Record one guest reply. Foreign, stale and duplicate replies are
    /// ignored. Returns a verdict only once the prepare phase resolves.
    pub fn record(&mut self, reply: RenditionReply) -> Option<RenditionVerdict> {
        if self.settled.is_some() || reply.switch_id != self.announcement.switch_id {
            return None;
        }
        if !self.expected.contains(&reply.device_id) {
            return None;
        }
        if self.replies.contains_key(&reply.device_id) {
            return None;
        }
        let outcome = if reply.ready {
            Ok(())
        } else {
            Err(reply
                .reason
                .unwrap_or_else(|| FAILURE_PREPARE_REJECTED.to_string()))
        };
        self.replies.insert(reply.device_id, outcome);
        self.resolve()
    }

    /// Give up at the deadline. A guest that has not answered by then has not
    /// proved it can read the rendition, so the room does not switch.
    pub fn verdict_at(&mut self, now_ms: u64) -> Option<RenditionVerdict> {
        if self.settled.is_some() {
            return self.settled.clone();
        }
        if now_ms < self.deadline_ms {
            return None;
        }
        let missing = self.pending();
        let verdict = if missing.is_empty() {
            self.settled.clone()
        } else {
            Some(self.abort(
                FAILURE_PREPARE_TIMEOUT,
                format!(
                    "no acknowledgement from {} before the deadline; the room kept the original",
                    missing.join(", ")
                ),
            ))
        };
        self.settled = verdict.clone();
        verdict
    }

    fn resolve(&mut self) -> Option<RenditionVerdict> {
        if self.settled.is_some() {
            return self.settled.clone();
        }
        if let Some((device, reason)) = self
            .replies
            .iter()
            .find_map(|(device, outcome)| outcome.as_ref().err().map(|e| (device, e)))
        {
            let verdict = self.abort(
                FAILURE_PREPARE_REJECTED,
                format!("{device} refused the rendition: {reason}"),
            );
            self.settled = Some(verdict.clone());
            return Some(verdict);
        }
        if self.expected.is_empty() {
            let verdict = self.abort(
                FAILURE_PREPARE_REJECTED,
                "no guest was left to confirm the rendition".to_string(),
            );
            self.settled = Some(verdict.clone());
            return Some(verdict);
        }
        if self.replies.len() == self.expected.len() {
            let (position_ms, was_playing) = self.announcement.commit_plan();
            let verdict = RenditionVerdict::Commit {
                position_ms,
                was_playing,
            };
            self.settled = Some(verdict.clone());
            return Some(verdict);
        }
        None
    }

    fn abort(&self, code: &str, reason: String) -> RenditionVerdict {
        RenditionVerdict::Abort {
            code: code.to_string(),
            reason,
        }
    }
}

/// Everything a guest must check before it acknowledges an announcement.
#[derive(Debug, Clone, Copy)]
pub struct GuestSwitchCheck<'a> {
    pub announced: &'a RenditionAnnouncement,
    /// The local room generation the guest is authorized under.
    pub room_generation: u64,
    /// The media id the guest is playing right now.
    pub current_media_id: Option<&'a str>,
    /// What the host actually served when asked for the announced media id.
    pub manifest: &'a MediaManifest,
    /// Whether this device's adapter can decode the announced height.
    pub height_supported: bool,
}

/// Verify that the rendition the host served is exactly the announced one.
///
/// The manifest comes from the host and its id is the encoded file's content
/// hash, so id equality is the proof that host and guest prepared the same
/// rendition. A guest never acknowledges a rendition it could not read.
pub fn verify_guest_rendition(check: GuestSwitchCheck<'_>) -> Result<(), String> {
    let announced = check.announced;
    if check.room_generation != announced.room_generation {
        return Err(format!(
            "{FAILURE_STALE_SWITCH} this switch was announced under another room generation"
        ));
    }
    let manifest = check.manifest;
    if manifest.validate_for_guest().is_err() {
        return Err(format!(
            "{FAILURE_WRONG_RENDITION} the host served an unusable rendition manifest"
        ));
    }
    if manifest.media_id != announced.media_id {
        return Err(format!(
            "{FAILURE_WRONG_RENDITION} the host served {} but the room announced {}",
            manifest.media_id, announced.media_id
        ));
    }
    if Some(manifest.media_id.as_str()) == check.current_media_id {
        return Err(format!(
            "{FAILURE_WRONG_RENDITION} the announced rendition is already the loaded media"
        ));
    }
    if !check.height_supported {
        return Err(format!(
            "{FAILURE_UNUSABLE_RENDITION} this device cannot decode {}p",
            announced.height
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::manifest::{build_manifest, MediaManifest};

    fn manifest_for(bytes: &[u8], name: &str) -> MediaManifest {
        let dir = std::env::temp_dir().join(format!("mp-rendition-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        let manifest = build_manifest(&path).unwrap();
        std::fs::remove_file(&path).ok();
        manifest
    }

    fn announcement(rendition: &MediaManifest) -> RenditionAnnouncement {
        RenditionAnnouncement {
            switch_id: "switch-1".into(),
            media_id: rendition.media_id.clone(),
            source_media_id: "original-media".into(),
            height: 720,
            duration_ms: 90_000,
            position_ms: 42_500,
            was_playing: true,
            room_generation: 7,
        }
    }

    fn reply(device: &str, ready: bool, reason: Option<&str>) -> RenditionReply {
        RenditionReply {
            device_id: device.into(),
            switch_id: "switch-1".into(),
            ready,
            reason: reason.map(str::to_string),
        }
    }

    fn coordinator(rendition: &MediaManifest, guests: &[&str]) -> SwitchCoordinator {
        SwitchCoordinator::new(
            announcement(rendition),
            guests.iter().map(|guest| guest.to_string()),
            1_000,
            DEFAULT_PREPARE_TIMEOUT_MS,
        )
    }

    #[test]
    fn a_group_switch_commits_only_when_every_seated_guest_is_ready() {
        let rendition = manifest_for(b"rendition-720p", "720p.mp4");
        let mut switch = coordinator(&rendition, &["guest-a", "guest-b"]);

        assert_eq!(switch.record(reply("guest-a", true, None)), None);
        assert_eq!(switch.pending(), vec!["guest-b".to_string()]);
        assert_eq!(
            switch.record(reply("guest-b", true, None)),
            Some(RenditionVerdict::Commit {
                position_ms: 42_500,
                was_playing: true
            })
        );
        assert!(switch.is_settled());
        assert_eq!(switch.pending(), Vec::<String>::new());
    }

    #[test]
    fn one_rejection_aborts_and_no_guest_is_ever_moved() {
        let rendition = manifest_for(b"rendition-720p", "720p.mp4");
        let mut switch = coordinator(&rendition, &["guest-a", "guest-b"]);

        assert_eq!(switch.record(reply("guest-a", true, None)), None);
        let verdict = switch
            .record(reply(
                "guest-b",
                false,
                Some(&format!("{FAILURE_UNUSABLE_RENDITION} cannot decode 720p")),
            ))
            .expect("a rejection settles the switch");
        match verdict {
            RenditionVerdict::Abort { code, reason } => {
                assert_eq!(code, FAILURE_PREPARE_REJECTED);
                assert!(reason.contains("guest-b"));
                assert!(reason.contains(FAILURE_UNUSABLE_RENDITION));
            }
            other => panic!("expected an abort, got {other:?}"),
        }
        assert_eq!(switch.verdict_at(9_000), switch.settled);
    }

    #[test]
    fn a_guest_that_never_answers_times_the_switch_out() {
        let rendition = manifest_for(b"rendition-720p", "720p.mp4");
        let mut switch = coordinator(&rendition, &["guest-a", "guest-b"]);

        switch.record(reply("guest-a", true, None));
        assert_eq!(
            switch.verdict_at(1_000 + DEFAULT_PREPARE_TIMEOUT_MS - 1),
            None
        );
        let verdict = switch
            .verdict_at(1_000 + DEFAULT_PREPARE_TIMEOUT_MS)
            .expect("the deadline settles the switch");
        match verdict {
            RenditionVerdict::Abort { code, reason } => {
                assert_eq!(code, FAILURE_PREPARE_TIMEOUT);
                assert!(reason.contains("guest-b"));
            }
            other => panic!("expected a timeout abort, got {other:?}"),
        }
    }

    #[test]
    fn stale_foreign_and_duplicate_replies_cannot_drive_the_switch() {
        let rendition = manifest_for(b"rendition-720p", "720p.mp4");
        let mut switch = coordinator(&rendition, &["guest-a"]);

        let mut foreign = reply("stranger", true, None);
        assert_eq!(switch.record(foreign.clone()), None);
        foreign.device_id = "guest-a".into();
        foreign.switch_id = "switch-0".into();
        assert_eq!(switch.record(foreign), None);
        assert_eq!(
            switch.record(reply("guest-a", true, None)),
            Some(RenditionVerdict::Commit {
                position_ms: 42_500,
                was_playing: true
            })
        );
        // A duplicate after settling is ignored, never a second commit.
        assert_eq!(switch.record(reply("guest-a", true, None)), None);
    }

    #[test]
    fn a_two_person_party_switches_with_one_guest() {
        let rendition = manifest_for(b"rendition-540p", "540p.mp4");
        let mut switch = coordinator(&rendition, &["only-guest"]);
        assert_eq!(
            switch.record(reply("only-guest", true, None)),
            Some(RenditionVerdict::Commit {
                position_ms: 42_500,
                was_playing: true
            })
        );
    }

    #[test]
    fn a_roster_that_empties_mid_prepare_aborts_instead_of_committing_to_an_empty_room() {
        let rendition = manifest_for(b"rendition-720p", "720p.mp4");
        let mut switch = coordinator(&rendition, &["guest-a", "guest-b"]);
        switch.record(reply("guest-a", true, None));
        // guest-a is gone too, so no guest is left to confirm the rendition.
        assert_eq!(switch.forget("guest-a"), None);
        match switch.forget("guest-b").expect("an empty roster settles") {
            RenditionVerdict::Abort { code, .. } => assert_eq!(code, FAILURE_PREPARE_REJECTED),
            other => panic!("expected an abort, got {other:?}"),
        }
    }

    #[test]
    fn a_guest_leaving_only_stops_being_waited_for() {
        let rendition = manifest_for(b"rendition-720p", "720p.mp4");
        let mut switch = coordinator(&rendition, &["guest-a", "guest-b"]);
        switch.record(reply("guest-a", true, None));
        assert_eq!(
            switch.forget("guest-b"),
            Some(RenditionVerdict::Commit {
                position_ms: 42_500,
                was_playing: true
            })
        );
    }

    #[test]
    fn a_guest_acknowledges_only_the_exact_announced_rendition() {
        let rendition = manifest_for(b"rendition-720p", "720p.mp4");
        let announced = announcement(&rendition);
        let check = GuestSwitchCheck {
            announced: &announced,
            room_generation: 7,
            current_media_id: Some("original-media"),
            manifest: &rendition,
            height_supported: true,
        };
        assert_eq!(verify_guest_rendition(check), Ok(()));

        let other = manifest_for(b"some-other-file", "other.mp4");
        let wrong = GuestSwitchCheck {
            manifest: &other,
            ..check
        };
        assert!(verify_guest_rendition(wrong)
            .unwrap_err()
            .starts_with(FAILURE_WRONG_RENDITION));

        let already_loaded = GuestSwitchCheck {
            current_media_id: Some(&announced.media_id),
            ..check
        };
        assert!(verify_guest_rendition(already_loaded)
            .unwrap_err()
            .starts_with(FAILURE_WRONG_RENDITION));
    }

    #[test]
    fn a_stale_generation_or_unsupported_height_is_refused() {
        let rendition = manifest_for(b"rendition-2160p", "2160p.mp4");
        let mut announced = announcement(&rendition);
        announced.height = 2_160;
        let check = GuestSwitchCheck {
            announced: &announced,
            room_generation: 6,
            current_media_id: Some("original-media"),
            manifest: &rendition,
            height_supported: true,
        };
        assert!(verify_guest_rendition(check)
            .unwrap_err()
            .starts_with(FAILURE_STALE_SWITCH));

        let unsupported = GuestSwitchCheck {
            room_generation: 7,
            height_supported: false,
            ..check
        };
        assert!(verify_guest_rendition(unsupported)
            .unwrap_err()
            .starts_with(FAILURE_UNUSABLE_RENDITION));
    }
}
