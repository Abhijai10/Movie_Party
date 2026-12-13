//! M12 — expanded social and discovery.
//!
//! Everything here is local-first and serverless, exactly like the M9B
//! watchlist: each device keeps its own SQLite copy, edits it offline, and
//! merges the copies it exchanges with trusted peers when a room is up. There
//! is no central service, no recommendation API and no analytics endpoint.
//!
//! The four record kinds share one merge contract:
//!
//! * every record carries `updated_at_ms` and `updated_by_device_id`;
//! * a record with a later `(updated_at_ms, updated_by_device_id)` pair wins
//!   the row, so the result never depends on arrival order;
//! * deletion is a tombstone (`deleted = true`), never a hard delete, so a
//!   peer that still holds the live record cannot resurrect it;
//! * votes and episodes are merged per entry, not per row, so two devices that
//!   edited different parts of one list keep both edits.
//!
//! Privacy is a property of the data model rather than of the transport:
//! watch history carries a title, a year and a provider *id* — never a URL,
//! a page title, a file path or a query string — and nothing leaves the device
//! unless the owner opted in (`SharePolicy`).

pub mod episodes;
pub mod history;
pub mod recommend;
pub mod search;
pub mod stats;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use episodes::{Episode, EpisodePlaylist, EpisodeTransition, TransitionHold};
pub use history::{WatchHistoryEntry, WatchHistoryInput};
pub use recommend::{Recommendation, RecommendationInput, Vote};
pub use stats::ViewingStats;

/// Upper bound on anything that crosses the wire in one social frame.
pub const MAX_SOCIAL_RECORDS: usize = 400;
/// The social frame's own byte budget: half the 256 KiB control message
/// budget, leaving room for the envelope and the other fields of a control
/// message that shares the connection.
pub const MAX_SOCIAL_FRAME_BYTES: usize = 128 * 1024;
/// Tombstones are kept this long so a stale peer cannot resurrect a deletion.
pub const TOMBSTONE_RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1_000;

#[derive(Debug, Error, PartialEq, Eq, Clone)]
pub enum SocialError {
    #[error("MP-SOCIAL-001 a title is required")]
    EmptyTitle,
    #[error("MP-SOCIAL-002 that title is too long")]
    TitleTooLong,
    #[error("MP-SOCIAL-003 invalid record id")]
    InvalidId,
    #[error("MP-SOCIAL-004 invalid source kind")]
    InvalidSourceKind,
    #[error("MP-SOCIAL-005 invalid timestamp")]
    InvalidTimestamp,
    #[error("MP-SOCIAL-006 too many records")]
    TooManyRecords,
    #[error("MP-SOCIAL-007 invalid note")]
    InvalidNote,
    #[error("MP-SOCIAL-008 that record is gone")]
    UnknownRecord,
    #[error("MP-SOCIAL-009 invalid vote")]
    InvalidVote,
    #[error("MP-SOCIAL-010 invalid episode list")]
    InvalidEpisodes,
    #[error("MP-SOCIAL-011 invalid device id")]
    InvalidDevice,
    #[error("MP-SOCIAL-012 a title must not be a link")]
    TitleLooksPrivate,
}

/// What one merge accepted, refused and actually changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeReport {
    pub accepted: usize,
    pub rejected: usize,
    pub changed: usize,
}

impl MergeReport {
    pub fn absorb(&mut self, other: MergeReport) {
        self.accepted += other.accepted;
        self.rejected += other.rejected;
        self.changed += other.changed;
    }
}

/// `true` when `candidate` must replace `current` for the same record.
///
/// The device id breaks ties so two devices that edited the same millisecond
/// still converge on one row instead of ping-ponging.
pub(crate) fn supersedes(
    candidate_ms: i64,
    candidate_by: &str,
    current_ms: i64,
    current_by: &str,
) -> bool {
    (candidate_ms, candidate_by) > (current_ms, current_by)
}

/// Reject text that looks like a link, a file path or a query string.
///
/// Watch history and recommendations carry a *title*, never the address the
/// browser was on. A browser tab title that is really a URL is the exact leak
/// M12 must not ship, so it is refused at the edge instead of being filtered
/// deeper in.
pub fn looks_like_a_link(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("://")
        || lower.starts_with("www.")
        || lower.contains("file://")
        || lower.contains("/users/")
        || lower.contains("\\users\\")
    {
        return true;
    }
    // A "?" plus "=" is a query string; a bare "?" is a legitimate title
    // character ("What If?"), so both parts are required.
    lower.contains('?') && lower.contains('=')
}

pub(crate) fn validate_text(
    value: &str,
    max_chars: usize,
    error: SocialError,
) -> Result<(), SocialError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(error);
    }
    if trimmed.chars().count() > max_chars {
        return Err(error);
    }
    Ok(())
}

pub(crate) fn validate_id(value: &str, error: SocialError) -> Result<(), SocialError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 {
        return Err(error);
    }
    Ok(())
}

pub(crate) fn validate_stamp(updated_at_ms: i64, updated_by: &str) -> Result<(), SocialError> {
    if updated_at_ms <= 0 {
        return Err(SocialError::InvalidTimestamp);
    }
    validate_id(updated_by, SocialError::InvalidDevice)
}

pub(crate) fn validate_source_kind(kind: &str) -> Result<(), SocialError> {
    if matches!(kind, "localFile" | "online") {
        Ok(())
    } else {
        Err(SocialError::InvalidSourceKind)
    }
}

/// What the owner allows off this device.
///
/// Both switches default to off: a fresh install shares nothing but the
/// recommendations the owner explicitly proposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharePolicy {
    pub share_history: bool,
    pub share_stats: bool,
}

/// Everything one device has to say to another about social state.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SocialSnapshot {
    #[serde(default)]
    pub recommendations: Vec<Recommendation>,
    #[serde(default)]
    pub history: Vec<WatchHistoryEntry>,
    #[serde(default)]
    pub stats: Vec<ViewingStats>,
    #[serde(default)]
    pub playlists: Vec<EpisodePlaylist>,
}

impl SocialSnapshot {
    pub fn is_empty(&self) -> bool {
        self.recommendations.is_empty()
            && self.history.is_empty()
            && self.stats.is_empty()
            && self.playlists.is_empty()
    }

    /// Build the frame that leaves this device, for `owner`'s records only.
    ///
    /// A device speaks for itself. Rows it received from a peer in an earlier
    /// room stay in its database but out of every frame it builds, so turning
    /// sharing on can never redistribute another person's private records to a
    /// new audience. Group convergence inside one room is not affected: the host
    /// relays what each guest declared in that room, which is that guest's own
    /// frame (`retain_owned_by` on arrival).
    pub fn prepare_for_sharing(
        owner: &str,
        recommendations: &[Recommendation],
        history: &[WatchHistoryEntry],
        stats: &[ViewingStats],
        playlists: &[EpisodePlaylist],
        policy: SharePolicy,
    ) -> SocialSnapshot {
        SocialSnapshot {
            recommendations: recommendations
                .iter()
                .filter(|record| record.added_by_device_id == owner)
                .take(MAX_SOCIAL_RECORDS)
                .map(Recommendation::redacted_for_peers)
                .collect(),
            history: if policy.share_history {
                history
                    .iter()
                    .filter(|entry| entry.device_id == owner && entry.updated_by_device_id == owner)
                    .take(MAX_SOCIAL_RECORDS)
                    .filter_map(history::redact_for_share)
                    .collect()
            } else {
                Vec::new()
            },
            stats: if policy.share_stats {
                let owned: Vec<ViewingStats> = stats
                    .iter()
                    .filter(|row| row.device_id == owner && row.updated_by_device_id == owner)
                    .cloned()
                    .collect();
                stats::outbound(&owned, MAX_SOCIAL_RECORDS)
            } else {
                Vec::new()
            },
            playlists: playlists
                .iter()
                .filter(|playlist| playlist.added_by_device_id == owner)
                .take(MAX_SOCIAL_RECORDS)
                .map(EpisodePlaylist::redacted_for_peers)
                .collect(),
        }
    }

    /// Fit the frame inside a byte budget.
    ///
    /// Shedding order is by value: the oldest history goes first, then peer
    /// statistics, then the last playlists, then the lowest-ranked
    /// recommendations. What is left is always a prefix of the ranked lists, so
    /// dropping a field never invents a different order.
    pub fn fitted(mut self, max_bytes: usize) -> SocialSnapshot {
        if self.encoded_len() <= max_bytes {
            return self;
        }
        while !self.history.is_empty() && self.encoded_len() > max_bytes {
            self.history.pop();
        }
        while !self.stats.is_empty() && self.encoded_len() > max_bytes {
            self.stats.pop();
        }
        while !self.playlists.is_empty() && self.encoded_len() > max_bytes {
            self.playlists.pop();
        }
        while !self.recommendations.is_empty() && self.encoded_len() > max_bytes {
            self.recommendations.pop();
        }
        self
    }

    /// Keep only the records a peer may speak for: its own.
    ///
    /// A frame that names a third device is a forged record, and accepting it
    /// would let one participant's consent redistribute another participant's
    /// history to the room. This is applied to what a guest sends the host; the
    /// host's converged relay is authoritative and is merged as it stands.
    pub fn retain_owned_by(&mut self, sender: &str) -> bool {
        let before = self.recommendations.len()
            + self.history.len()
            + self.stats.len()
            + self.playlists.len();
        self.recommendations
            .retain(|record| record.added_by_device_id == sender);
        self.history
            .retain(|entry| entry.device_id == sender && entry.updated_by_device_id == sender);
        self.stats
            .retain(|stats| stats.device_id == sender && stats.updated_by_device_id == sender);
        self.playlists
            .retain(|playlist| playlist.added_by_device_id == sender);
        let after = self.recommendations.len()
            + self.history.len()
            + self.stats.len()
            + self.playlists.len();
        before != after
    }

    pub fn encoded_len(&self) -> usize {
        serde_json::to_vec(self)
            .map(|bytes| bytes.len())
            .unwrap_or(0)
    }

    /// Merge an inbound frame into the local copy. Idempotent: merging the
    /// same frame twice reports no change the second time.
    pub fn merge(&mut self, incoming: &SocialSnapshot) -> MergeReport {
        let mut report = MergeReport::default();
        report.absorb(recommend::merge_into(
            &mut self.recommendations,
            &incoming.recommendations,
        ));
        report.absorb(history::merge_into(&mut self.history, &incoming.history));
        report.absorb(stats::merge_into(&mut self.stats, &incoming.stats));
        report.absorb(episodes::merge_into(
            &mut self.playlists,
            &incoming.playlists,
        ));
        report
    }

    /// Replace the local lists with a validated, merged copy.
    pub fn absorb_into(
        recommendations: &mut Vec<Recommendation>,
        history: &mut Vec<WatchHistoryEntry>,
        stats: &mut Vec<ViewingStats>,
        playlists: &mut Vec<EpisodePlaylist>,
        incoming: &SocialSnapshot,
    ) -> MergeReport {
        let mut report = MergeReport::default();
        report.absorb(recommend::merge_into(
            recommendations,
            &incoming.recommendations,
        ));
        report.absorb(history::merge_into(history, &incoming.history));
        report.absorb(stats::merge_into(stats, &incoming.stats));
        report.absorb(episodes::merge_into(playlists, &incoming.playlists));
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_never_a_title() {
        assert!(looks_like_a_link("https://youtube.com/watch?v=abc"));
        assert!(looks_like_a_link("www.example.com"));
        assert!(looks_like_a_link("/Users/me/Movies/film.mkv"));
        assert!(looks_like_a_link("pasted?token=abc"));
        // Legitimate titles keep their punctuation.
        assert!(!looks_like_a_link("What If?"));
        assert!(!looks_like_a_link("Blade Runner 2049"));
        assert!(!looks_like_a_link("Spider-Man: Across the Spider-Verse"));
    }

    #[test]
    fn later_stamp_wins_and_the_device_breaks_ties() {
        assert!(supersedes(200, "a", 100, "z"));
        assert!(supersedes(100, "b", 100, "a"));
        assert!(!supersedes(100, "a", 100, "b"));
        assert!(!supersedes(50, "z", 100, "a"));
    }

    #[test]
    fn a_fresh_device_shares_nothing_private() {
        let policy = SharePolicy::default();
        let history = vec![history::WatchHistoryEntry {
            history_id: "h1".into(),
            title: "Arrival".into(),
            year: Some(2016),
            tmdb_id: None,
            provider: Some("youtube".into()),
            source_kind: "online".into(),
            media_id: Some("/Users/me/film.mkv".into()),
            party_id: Some("party-1".into()),
            device_id: "device-a".into(),
            started_at_ms: 1_000,
            ended_at_ms: 2_000,
            watched_ms: 1_000,
            duration_ms: Some(1_000),
            completed: true,
            deleted: false,
            updated_at_ms: 2_000,
            updated_by_device_id: "device-a".into(),
        }];
        let snapshot =
            SocialSnapshot::prepare_for_sharing("device-a", &[], &history, &[], &[], policy);
        assert!(snapshot.history.is_empty());
        assert!(snapshot.stats.is_empty());

        let shared = SocialSnapshot::prepare_for_sharing(
            "device-a",
            &[],
            &history,
            &[],
            &[],
            SharePolicy {
                share_history: true,
                share_stats: false,
            },
        );
        assert_eq!(shared.history.len(), 1);
        // The local file path and the party id never leave the device.
        assert_eq!(shared.history[0].media_id, None);
        assert_eq!(shared.history[0].party_id, None);
        assert_eq!(shared.history[0].title, "Arrival");
    }

    /// One history row, as the share path sees it.
    fn owned_history(id: &str, device: &str, stamp: i64) -> history::WatchHistoryEntry {
        history::WatchHistoryEntry {
            history_id: id.into(),
            title: format!("Film {id}"),
            year: Some(2016),
            tmdb_id: None,
            provider: None,
            source_kind: "online".into(),
            media_id: None,
            party_id: None,
            device_id: device.into(),
            started_at_ms: stamp,
            ended_at_ms: stamp + 100,
            watched_ms: 100,
            duration_ms: Some(100),
            completed: false,
            deleted: false,
            updated_at_ms: stamp,
            updated_by_device_id: device.into(),
        }
    }

    #[test]
    fn a_device_never_retransmits_another_devices_records() {
        // B holds A's row because A shared it in an earlier room. B's own
        // sharing policy is B's consent, not A's, so the row stays behind.
        let policy = SharePolicy {
            share_history: true,
            share_stats: false,
        };
        let history = vec![
            owned_history("h-a", "device-a", 1_000),
            owned_history("h-b", "device-b", 2_000),
        ];
        let snapshot =
            SocialSnapshot::prepare_for_sharing("device-b", &[], &history, &[], &[], policy);
        assert_eq!(snapshot.history.len(), 1);
        assert_eq!(snapshot.history[0].device_id, "device-b");
        assert_eq!(snapshot.history[0].history_id, "h-b");
    }

    #[test]
    fn a_frame_is_fitted_inside_the_control_budget() {
        let mut recs = Vec::new();
        for index in 0..MAX_SOCIAL_RECORDS {
            let rec = recommend::Recommendation::new(
                recommend::RecommendationInput {
                    title: format!("A moderately long title number {index}"),
                    year: Some(2020),
                    tmdb_id: None,
                    source_kind: "localFile".into(),
                    media_id: None,
                    note: Some("x".repeat(200)),
                },
                "device-a",
                "Abhi",
                1_000 + index as i64,
            )
            .expect("valid recommendation");
            recs.push(rec);
        }
        let big = SocialSnapshot {
            recommendations: recs,
            ..Default::default()
        };
        assert!(
            big.encoded_len() > MAX_SOCIAL_FRAME_BYTES,
            "the fixture must overflow"
        );
        let fitted = big.fitted(MAX_SOCIAL_FRAME_BYTES);
        assert!(fitted.encoded_len() <= MAX_SOCIAL_FRAME_BYTES);
        // What survives is a prefix of the ranked list, never a reordering.
        assert!(!fitted.recommendations.is_empty());
        assert_eq!(
            fitted.recommendations[0].title,
            "A moderately long title number 0"
        );
    }

    #[test]
    fn two_devices_that_edited_offline_converge_after_one_exchange() {
        // Both devices start from the same shared state and then edit while
        // disconnected: A proposes and votes, B proposes and votes.
        let shared = recommend::Recommendation::new(
            recommend::RecommendationInput {
                title: "Arrival".into(),
                year: Some(2016),
                tmdb_id: None,
                source_kind: "localFile".into(),
                media_id: None,
                note: None,
            },
            "device-a",
            "Abhi",
            1_000,
        )
        .expect("valid");
        let mut device_a = SocialSnapshot {
            recommendations: vec![shared.clone()],
            ..Default::default()
        };
        let mut device_b = SocialSnapshot {
            recommendations: vec![shared],
            ..Default::default()
        };

        let mine = recommend::Recommendation::new(
            recommend::RecommendationInput {
                title: "Heat".into(),
                year: Some(1995),
                tmdb_id: None,
                source_kind: "online".into(),
                media_id: None,
                note: None,
            },
            "device-a",
            "Abhi",
            2_000,
        )
        .expect("valid");
        device_a.recommendations.push(mine);
        device_a.recommendations[1]
            .apply_vote("device-a", 1, 2_100)
            .expect("vote");

        let theirs = recommend::Recommendation::new(
            recommend::RecommendationInput {
                title: "Dune".into(),
                year: Some(2021),
                tmdb_id: None,
                source_kind: "localFile".into(),
                media_id: None,
                note: None,
            },
            "device-b",
            "Sam",
            2_200,
        )
        .expect("valid");
        device_b.recommendations.push(theirs);
        device_b.recommendations[1]
            .apply_vote("device-b", 1, 2_300)
            .expect("vote");
        // B also downvotes the shared entry A created.
        device_b.recommendations[0]
            .apply_vote("device-b", -1, 2_400)
            .expect("vote");

        // One exchange in each direction (the host merges, then rebroadcasts).
        device_a.merge(&device_b);
        device_b.merge(&device_a);
        device_a.merge(&device_b);

        let titles_a: Vec<_> = device_a
            .recommendations
            .iter()
            .map(|r| r.title.clone())
            .collect();
        let titles_b: Vec<_> = device_b
            .recommendations
            .iter()
            .map(|r| r.title.clone())
            .collect();
        assert_eq!(titles_a, titles_b, "both devices show the same order");
        assert_eq!(titles_a.len(), 3);
        let arrival = device_a
            .recommendations
            .iter()
            .find(|r| r.title == "Arrival")
            .expect("arrival present");
        assert_eq!(arrival.vote_by("device-b"), -1);
        assert_eq!(arrival.score(), -1);
    }

    #[test]
    fn merging_the_same_frame_twice_changes_nothing_the_second_time() {
        let mut rec = recommend::Recommendation::new(
            recommend::RecommendationInput {
                title: "Dune".into(),
                year: Some(2021),
                tmdb_id: None,
                source_kind: "localFile".into(),
                media_id: None,
                note: None,
            },
            "device-a",
            "Abhi",
            1_000,
        )
        .expect("valid recommendation");
        rec.votes = vec![Vote {
            voter_device_id: "device-b".into(),
            value: 1,
            updated_at_ms: 900,
            updated_by_device_id: "device-b".into(),
        }];
        let frame = SocialSnapshot {
            recommendations: vec![rec],
            ..Default::default()
        };
        let mut local = SocialSnapshot::default();
        let first = local.merge(&frame);
        assert_eq!(first.changed, 1);
        let second = local.merge(&frame);
        assert_eq!(second.changed, 0);
        assert_eq!(second.rejected, 0);
        assert_eq!(local.recommendations.len(), 1);
        assert_eq!(local.recommendations[0].votes.len(), 1);
    }

    /// M19A: the proposing device's handle never leaves it, and the episode
    /// playlists keep only what a peer can actually use.
    #[test]
    fn shared_frames_carry_no_private_source_handles() {
        let rec = Recommendation::new(
            RecommendationInput {
                title: "Heat".into(),
                year: Some(1995),
                tmdb_id: None,
                source_kind: "localFile".into(),
                media_id: Some("/Users/host/Movies/Heat.mkv".into()),
                note: None,
            },
            "device-a",
            "Ayush",
            1,
        )
        .expect("recommendation");
        let playlist = EpisodePlaylist::new(
            "Season one",
            vec![crate::social::episodes::EpisodeInput {
                title: "Pilot".into(),
                source_kind: "localFile".into(),
                media_id: Some("/Users/host/TV/pilot.mkv".into()),
                duration_ms: Some(2_400_000),
            }],
            "device-a",
            1,
        )
        .expect("playlist");

        let shared = SocialSnapshot::prepare_for_sharing(
            "device-a",
            std::slice::from_ref(&rec),
            &[],
            &[],
            std::slice::from_ref(&playlist),
            SharePolicy {
                share_history: false,
                share_stats: false,
            },
        );

        assert_eq!(shared.recommendations[0].media_id, None);
        assert_eq!(shared.playlists[0].items[0].media_id, None);
        assert!(
            shared.playlists[0].items[0].source_fingerprint.is_some(),
            "the fingerprint travels so peers can still verify an announcement"
        );
        // The local copies are untouched: this device can still play them.
        assert!(rec.media_id.is_some());
        assert!(playlist.items[0].media_id.is_some());
    }

    /// M19A: consent is per owner. A device that shares nothing sends nothing,
    /// however much it holds locally.
    #[test]
    fn a_device_that_shares_nothing_sends_nothing() {
        let shared = SocialSnapshot::prepare_for_sharing(
            "device-a",
            &[],
            &[],
            &[],
            &[],
            SharePolicy {
                share_history: false,
                share_stats: false,
            },
        );
        assert!(shared.history.is_empty());
        assert!(shared.stats.is_empty());
    }
}
