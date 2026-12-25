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
pub const FAILURE_GUEST_OPEN_FAILED: &str = "MP-RENDITION-007";
pub const FAILURE_RECONCILE_FAILED: &str = "MP-RENDITION-008";
/// An intentional host cancellation is not a decoder or guest failure.
pub const RENDITION_CANCELLED: &str = "MP-RENDITION-009";

/// How many applied switches a guest remembers for idempotent commit replay.
pub const MAX_APPLIED_RENDITION_SWITCHES: usize = 8;

/// Bounded proof that a rendition was actually applied on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedRenditionSwitch {
    pub room_generation: u64,
    pub media_id: String,
    pub switch_id: String,
}

/// What a real readiness preflight observed before a guest reports ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenditionPreflight {
    pub opened: bool,
    pub decode_ok: bool,
    pub audio_tracks: Option<usize>,
    pub video_height: Option<u32>,
    pub timeline_ms: Option<u64>,
    pub seek_ok: bool,
    pub buffer_ok: bool,
    pub error: Option<String>,
}

impl RenditionPreflight {
    pub fn ready(video_height: u32, timeline_ms: u64, audio_tracks: Option<usize>) -> Self {
        Self {
            opened: true,
            decode_ok: true,
            audio_tracks,
            video_height: Some(video_height),
            timeline_ms: Some(timeline_ms),
            seek_ok: true,
            buffer_ok: true,
            error: None,
        }
    }
}

/// Check every readiness dimension; one successful chunk read is not proof.
pub fn validate_rendition_preflight(
    report: &RenditionPreflight,
    expected_height: u32,
    expected_duration_ms: u64,
) -> Result<(), String> {
    if let Some(error) = &report.error {
        return Err(format!(
            "{FAILURE_GUEST_OPEN_FAILED} preflight failed: {error}"
        ));
    }
    if !report.opened {
        return Err(format!(
            "{FAILURE_GUEST_OPEN_FAILED} the rendition would not open"
        ));
    }
    if !report.decode_ok {
        return Err(format!(
            "{FAILURE_GUEST_OPEN_FAILED} the rendition opened but did not decode"
        ));
    }
    let Some(height) = report.video_height.filter(|height| *height > 0) else {
        return Err(format!(
            "{FAILURE_GUEST_OPEN_FAILED} the rendition decoded no video picture"
        ));
    };
    if expected_height > 0
        && (height > expected_height.saturating_add(16) || height + 16 < expected_height)
    {
        return Err(format!(
            "{FAILURE_GUEST_OPEN_FAILED} the rendition decoded {height}p, not the committed {expected_height}p"
        ));
    }
    if let Some(audio_tracks) = report.audio_tracks {
        if audio_tracks == 0 {
            return Err(format!(
                "{FAILURE_GUEST_OPEN_FAILED} the rendition decoded no audio track"
            ));
        }
    }
    let Some(timeline_ms) = report.timeline_ms.filter(|duration| *duration > 0) else {
        return Err(format!(
            "{FAILURE_GUEST_OPEN_FAILED} the rendition reported no timeline"
        ));
    };
    if expected_duration_ms > 0 {
        let tolerance = (expected_duration_ms / 20).max(1_000);
        let differs = timeline_ms.abs_diff(expected_duration_ms);
        if differs > tolerance {
            return Err(format!(
                "{FAILURE_GUEST_OPEN_FAILED} the rendition timeline {timeline_ms}ms does not match the committed {expected_duration_ms}ms"
            ));
        }
    }
    if !report.seek_ok {
        return Err(format!(
            "{FAILURE_GUEST_OPEN_FAILED} the rendition timeline would not seek"
        ));
    }
    if !report.buffer_ok {
        return Err(format!(
            "{FAILURE_GUEST_OPEN_FAILED} the rendition did not deliver playable buffer"
        ));
    }
    Ok(())
}

/// Open a player target and prove open, decode, audio, timeline, seek and
/// buffer before it may be called playback-ready (M28A).
pub fn preflight_local_player<P: crate::media::player::LocalPlayer>(
    player: &mut P,
    target: &str,
    _expected_height: u32,
    expected_duration_ms: u64,
) -> Result<RenditionPreflight, String> {
    player
        .open(std::path::Path::new(target))
        .map_err(|error| format!("{FAILURE_GUEST_OPEN_FAILED} open failed: {error}"))?;
    Ok(inspect_open_local_player(player, expected_duration_ms))
}

/// M28A §4: inspect a player that is already open (the guest's staged
/// rendition) and report open/decode/audio/timeline/seek/buffer readiness.
pub fn inspect_open_local_player(
    player: &mut dyn crate::media::player::LocalPlayer,
    expected_duration_ms: u64,
) -> RenditionPreflight {
    inspect_open_local_player_with_budget(
        player,
        expected_duration_ms,
        std::time::Duration::from_millis(3_000),
    )
}

fn inspect_open_local_player_with_budget(
    player: &mut dyn crate::media::player::LocalPlayer,
    expected_duration_ms: u64,
    budget: std::time::Duration,
) -> RenditionPreflight {
    use crate::media::player::PlayerState;
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + budget;
    let mut snapshot = player.snapshot();
    while snapshot.duration_ms.is_none() && Instant::now() < deadline {
        if snapshot.state == PlayerState::Error {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
        snapshot = player.snapshot();
    }
    if let Some(error) = snapshot.error_message.clone() {
        return RenditionPreflight {
            opened: true,
            decode_ok: false,
            audio_tracks: None,
            video_height: player.video_height(),
            timeline_ms: snapshot.duration_ms,
            seek_ok: false,
            buffer_ok: false,
            error: Some(error),
        };
    }
    let audio_tracks = player.tracks().ok().map(|tracks| tracks.audio.len());
    let video_height = player.video_height();
    let duration = snapshot.duration_ms.unwrap_or(expected_duration_ms);
    let seek_target = (duration / 10).clamp(100, duration.max(100));
    let decode_ok = snapshot.state != PlayerState::Error && snapshot.duration_ms.is_some();
    let seek_submitted = player.seek(seek_target).is_ok();
    let mut before = player.snapshot();
    // A decoder may still expose the old cached position/buffer while an
    // asynchronous exact seek is pending. Observe the intended timeline
    // before letting the readiness probe play, within the original budget.
    let seek_observed = |s: &crate::media::player::PlayerSnapshot| {
        s.state != PlayerState::Seeking
            && s.state != PlayerState::Error
            && s.error_message.is_none()
            && s.position_ms.abs_diff(seek_target) <= 750
    };
    while seek_submitted
        && !seek_observed(&before)
        && Instant::now() < deadline
        && before.error_message.is_none()
        && before.state != PlayerState::Error
    {
        std::thread::sleep(Duration::from_millis(25));
        before = player.snapshot();
    }
    let seek_ok = seek_submitted && seek_observed(&before);
    let play_ok = seek_ok && player.play().is_ok();
    let mut after = player.snapshot();
    let buffer_observed = |s: &crate::media::player::PlayerSnapshot| {
        !matches!(
            s.state,
            PlayerState::Seeking | PlayerState::Error | PlayerState::Buffering
        ) && s.error_message.is_none()
            && (s.buffered_ahead_ms.is_some_and(|ms| ms > 0) || s.position_ms > before.position_ms)
    };
    while play_ok
        && !buffer_observed(&after)
        && Instant::now() < deadline
        && after.error_message.is_none()
        && after.state != PlayerState::Error
    {
        std::thread::sleep(Duration::from_millis(25));
        after = player.snapshot();
    }
    let _ = player.pause();
    let seek_ok = seek_ok && after.error_message.is_none();
    let buffer_ok = play_ok && buffer_observed(&after);
    let timeline_ms = player.duration().or(after.duration_ms);
    RenditionPreflight {
        opened: true,
        decode_ok,
        audio_tracks,
        video_height,
        timeline_ms,
        seek_ok,
        buffer_ok,
        error: after.error_message,
    }
}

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

    #[test]
    fn preflight_validation_rejects_each_unready_dimension() {
        let ready = RenditionPreflight::ready(720, 90_000, Some(1));
        assert_eq!(validate_rendition_preflight(&ready, 720, 90_000), Ok(()));

        let mut cases: Vec<(RenditionPreflight, &str)> = Vec::new();
        let mut report = ready.clone();
        report.error = Some("decoder failed".into());
        cases.push((report, "preflight failed"));
        let mut report = ready.clone();
        report.opened = false;
        cases.push((report, "would not open"));
        let mut report = ready.clone();
        report.decode_ok = false;
        cases.push((report, "did not decode"));
        let mut report = ready.clone();
        report.video_height = None;
        cases.push((report, "no video picture"));
        let mut report = ready.clone();
        report.video_height = Some(0);
        cases.push((report, "no video picture"));
        let mut report = ready.clone();
        report.video_height = Some(480);
        cases.push((report, "not the committed 720p"));
        let mut report = ready.clone();
        report.audio_tracks = Some(0);
        cases.push((report, "no audio track"));
        let mut report = ready.clone();
        report.timeline_ms = None;
        cases.push((report, "no timeline"));
        let mut report = ready.clone();
        report.timeline_ms = Some(1_000);
        cases.push((report, "does not match the committed"));
        let mut report = ready.clone();
        report.seek_ok = false;
        cases.push((report, "seek"));
        let mut report = ready.clone();
        report.buffer_ok = false;
        cases.push((report, "playable buffer"));

        for (report, expected) in cases {
            let error = validate_rendition_preflight(&report, 720, 90_000)
                .expect_err("an unready rendition must be refused");
            assert!(
                error.starts_with(FAILURE_GUEST_OPEN_FAILED),
                "unexpected code: {error}"
            );
            assert!(
                error.contains(expected),
                "expected {expected:?} in {error:?}"
            );
        }
    }

    struct FakePreflightPlayer {
        snapshot: crate::media::player::PlayerSnapshot,
        height: Option<u32>,
        audio: usize,
        seek_ok: bool,
        play_ok: bool,
        advance_on_play: bool,
        delay_seek_reads: std::cell::Cell<u8>,
        pending_seek: Option<u64>,
    }

    impl FakePreflightPlayer {
        fn ready() -> Self {
            Self {
                snapshot: crate::media::player::PlayerSnapshot {
                    state: crate::media::player::PlayerState::Playing,
                    position_ms: 0,
                    duration_ms: Some(90_000),
                    volume: 1.0,
                    playback_rate: 1.0,
                    buffered_ahead_ms: Some(4_000),
                    error_message: None,
                },
                height: Some(720),
                audio: 1,
                seek_ok: true,
                play_ok: true,
                advance_on_play: true,
                delay_seek_reads: std::cell::Cell::new(0),
                pending_seek: None,
            }
        }
    }

    impl crate::media::player::LocalPlayer for FakePreflightPlayer {
        fn open(
            &mut self,
            _path: &std::path::Path,
        ) -> Result<(), crate::media::player::PlayerError> {
            Ok(())
        }
        fn play(&mut self) -> Result<(), crate::media::player::PlayerError> {
            if !self.play_ok {
                return Err(crate::media::player::PlayerError::NotReady);
            }
            if self.delay_seek_reads.get() == 0 {
                if let Some(position) = self.pending_seek.take() {
                    self.snapshot.position_ms = position;
                }
                if self.advance_on_play {
                    self.snapshot.position_ms = self.snapshot.position_ms.saturating_add(500);
                }
            }
            Ok(())
        }
        fn pause(&mut self) -> Result<(), crate::media::player::PlayerError> {
            Ok(())
        }
        fn seek(&mut self, position_ms: u64) -> Result<(), crate::media::player::PlayerError> {
            if !self.seek_ok {
                return Err(crate::media::player::PlayerError::NotReady);
            }
            if self.delay_seek_reads.get() > 0 {
                self.pending_seek = Some(position_ms);
            } else {
                self.snapshot.position_ms = position_ms;
            }
            Ok(())
        }
        fn set_volume(&mut self, _volume: f32) -> Result<(), crate::media::player::PlayerError> {
            Ok(())
        }
        fn set_playback_rate(
            &mut self,
            _rate: f32,
        ) -> Result<(), crate::media::player::PlayerError> {
            Ok(())
        }
        fn snapshot(&self) -> crate::media::player::PlayerSnapshot {
            let mut value = self.snapshot.clone();
            if let Some(target) = self.pending_seek {
                let reads = self.delay_seek_reads.get();
                if reads > 0 {
                    self.delay_seek_reads.set(reads - 1);
                    value.state = crate::media::player::PlayerState::Seeking;
                } else {
                    value.position_ms = target;
                    value.state = crate::media::player::PlayerState::Paused;
                }
            }
            value
        }
        fn tracks(
            &mut self,
        ) -> Result<crate::media::player::PlayerTracks, crate::media::player::PlayerError> {
            let audio = (0..self.audio)
                .map(|index| crate::media::player::PlayerTrack {
                    id: index as i64,
                    kind: crate::media::player::TrackKind::Audio,
                    language: Some("eng".into()),
                    title: None,
                    codec: Some("aac".into()),
                })
                .collect();
            Ok(crate::media::player::PlayerTracks {
                audio,
                subtitles: Vec::new(),
                selected_audio: (self.audio > 0).then_some(0),
                selected_subtitle: None,
            })
        }
        fn duration(&self) -> Option<u64> {
            self.snapshot.duration_ms
        }
        fn video_height(&self) -> Option<u32> {
            self.height
        }
        fn buffered_ahead_ms(&self) -> Option<u64> {
            self.snapshot.buffered_ahead_ms
        }
        fn error_message(&self) -> Option<String> {
            self.snapshot.error_message.clone()
        }
        fn close(&mut self) {}
    }

    #[test]
    fn inspect_open_local_player_proves_all_readiness_dimensions() {
        let mut player = FakePreflightPlayer::ready();
        let report = inspect_open_local_player_with_budget(
            &mut player,
            90_000,
            std::time::Duration::from_millis(50),
        );
        assert!(report.opened && report.decode_ok && report.seek_ok && report.buffer_ok);
        assert_eq!(report.audio_tracks, Some(1));
        assert_eq!(report.video_height, Some(720));
        assert_eq!(report.timeline_ms, Some(90_000));
        assert_eq!(validate_rendition_preflight(&report, 720, 90_000), Ok(()));
    }

    #[test]
    fn m41d_preflight_waits_for_actual_seek_not_old_buffer_and_refuses_zero_buffer() {
        let mut player = FakePreflightPlayer::ready();
        player.snapshot.position_ms = 42_000;
        player.delay_seek_reads.set(3);
        let report = inspect_open_local_player_with_budget(
            &mut player,
            90_000,
            std::time::Duration::from_millis(200),
        );
        assert!(
            report.seek_ok && report.buffer_ok,
            "the old positive buffer is not seek proof"
        );
        assert_eq!(player.snapshot.position_ms, 9_500);
        let mut still_seeking = FakePreflightPlayer::ready();
        still_seeking.snapshot.position_ms = 42_000;
        still_seeking.delay_seek_reads.set(255);
        let report = inspect_open_local_player_with_budget(
            &mut still_seeking,
            90_000,
            std::time::Duration::from_millis(50),
        );
        assert!(!report.seek_ok && !report.buffer_ok);
        let mut empty = FakePreflightPlayer::ready();
        empty.snapshot.buffered_ahead_ms = Some(0);
        empty.advance_on_play = false;
        let report = inspect_open_local_player_with_budget(
            &mut empty,
            90_000,
            std::time::Duration::from_millis(50),
        );
        assert!(
            report.seek_ok && !report.buffer_ok,
            "zero cached duration is not a playable buffer"
        );
    }

    #[test]
    fn inspect_open_local_player_refuses_error_seek_and_starved_buffer() {
        let mut errored = FakePreflightPlayer::ready();
        errored.snapshot.error_message = Some("MP-MEDIA-006 decode failed".into());
        let report = inspect_open_local_player_with_budget(
            &mut errored,
            90_000,
            std::time::Duration::from_millis(50),
        );
        assert!(validate_rendition_preflight(&report, 720, 90_000).is_err());

        let mut no_seek = FakePreflightPlayer::ready();
        no_seek.seek_ok = false;
        let report = inspect_open_local_player_with_budget(
            &mut no_seek,
            90_000,
            std::time::Duration::from_millis(50),
        );
        assert!(!report.seek_ok);
        assert!(validate_rendition_preflight(&report, 720, 90_000)
            .unwrap_err()
            .contains("seek"));

        // Cache exhaustion / partial transfer: the file opened and decoded,
        // but play never delivers buffer or advances the positions.
        let mut starved = FakePreflightPlayer::ready();
        starved.snapshot.buffered_ahead_ms = None;
        starved.advance_on_play = false;
        let report = inspect_open_local_player_with_budget(
            &mut starved,
            90_000,
            std::time::Duration::from_millis(50),
        );
        assert!(report.decode_ok);
        assert!(!report.buffer_ok);
        assert!(validate_rendition_preflight(&report, 720, 90_000)
            .unwrap_err()
            .contains("playable buffer"));
    }
}
