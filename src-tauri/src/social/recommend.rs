//! Shared movie recommendations and their votes.
//!
//! A recommendation is the M9B watchlist idea with the social part that was
//! missing: every device votes, votes merge per voter, and the ranking is a
//! pure function of the merged records — so two devices looking at the same
//! state show the same order.

use serde::{Deserialize, Serialize};

use super::{
    looks_like_a_link, supersedes, validate_id, validate_source_kind, validate_stamp,
    validate_text, MergeReport, SocialError, MAX_SOCIAL_RECORDS, TOMBSTONE_RETENTION_MS,
};

pub const MAX_TITLE_CHARS: usize = 200;
pub const MAX_NOTE_CHARS: usize = 280;
pub const MAX_NAME_CHARS: usize = 64;
pub const MAX_VOTES_PER_RECOMMENDATION: usize = 32;

/// One device's opinion on one recommendation.
///
/// A vote is a register keyed by `voter_device_id`, not a list of events: two
/// votes from the same voter resolve by their stamp, so a peer that missed the
/// middle of a vote/unvote/vote sequence still converges. `value = 0` is a
/// withdrawn vote — the register stays so an older `+1` cannot come back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Vote {
    pub voter_device_id: String,
    /// `1` up, `-1` down, `0` withdrawn.
    pub value: i8,
    pub updated_at_ms: i64,
    pub updated_by_device_id: String,
}

impl Vote {
    pub fn validate(&self) -> Result<(), SocialError> {
        validate_id(&self.voter_device_id, SocialError::InvalidDevice)?;
        if !matches!(self.value, -1..=1) {
            return Err(SocialError::InvalidVote);
        }
        validate_stamp(self.updated_at_ms, &self.updated_by_device_id)
    }
}

/// A movie someone proposed, with everyone's current votes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recommendation {
    pub recommendation_id: String,
    pub title: String,
    pub year: Option<u16>,
    pub tmdb_id: Option<u64>,
    /// `localFile` when the proposer has a copy, `online` for a provider link.
    pub source_kind: String,
    /// The proposer's local media identity. Advisory: peers cannot resolve it.
    pub media_id: Option<String>,
    /// "Why this one" in one line, from the proposer.
    pub note: Option<String>,
    pub added_by_device_id: String,
    pub added_by_name: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub updated_by_device_id: String,
    pub deleted: bool,
    #[serde(default)]
    pub votes: Vec<Vote>,
}

/// What the UI sends when proposing a movie.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendationInput {
    pub title: String,
    pub year: Option<u16>,
    pub tmdb_id: Option<u64>,
    pub source_kind: String,
    pub media_id: Option<String>,
    pub note: Option<String>,
}

impl Recommendation {
    /// Build a validated recommendation. Ids are UUID v7 so they sort by time.
    pub fn new(
        input: RecommendationInput,
        device_id: &str,
        display_name: &str,
        now_ms: i64,
    ) -> Result<Self, SocialError> {
        let title = input.title.trim().to_string();
        validate_text(&title, MAX_TITLE_CHARS, SocialError::EmptyTitle)?;
        if title.chars().count() > MAX_TITLE_CHARS {
            return Err(SocialError::TitleTooLong);
        }
        if looks_like_a_link(&title) {
            return Err(SocialError::TitleLooksPrivate);
        }
        validate_source_kind(&input.source_kind)?;
        validate_id(device_id, SocialError::InvalidDevice)?;
        validate_text(display_name, MAX_NAME_CHARS, SocialError::InvalidDevice)?;
        if now_ms <= 0 {
            return Err(SocialError::InvalidTimestamp);
        }
        let note = input
            .note
            .map(|note| note.trim().to_string())
            .filter(|note| !note.is_empty());
        if let Some(note) = note.as_deref() {
            if note.chars().count() > MAX_NOTE_CHARS || looks_like_a_link(note) {
                return Err(SocialError::InvalidNote);
            }
        }
        Ok(Self {
            recommendation_id: uuid::Uuid::now_v7().to_string(),
            title,
            year: input.year,
            tmdb_id: input.tmdb_id,
            source_kind: input.source_kind,
            media_id: input.media_id,
            note,
            added_by_device_id: device_id.to_string(),
            added_by_name: display_name.trim().to_string(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            updated_by_device_id: device_id.to_string(),
            deleted: false,
            votes: Vec::new(),
        })
    }

    pub fn validate(&self) -> Result<(), SocialError> {
        validate_id(&self.recommendation_id, SocialError::InvalidId)?;
        validate_text(&self.title, MAX_TITLE_CHARS, SocialError::EmptyTitle)?;
        if self.title.chars().count() > MAX_TITLE_CHARS {
            return Err(SocialError::TitleTooLong);
        }
        if looks_like_a_link(&self.title) {
            return Err(SocialError::TitleLooksPrivate);
        }
        validate_source_kind(&self.source_kind)?;
        validate_stamp(self.updated_at_ms, &self.updated_by_device_id)?;
        if self.created_at_ms <= 0 {
            return Err(SocialError::InvalidTimestamp);
        }
        if self.votes.len() > MAX_VOTES_PER_RECOMMENDATION {
            return Err(SocialError::TooManyRecords);
        }
        for vote in &self.votes {
            vote.validate()?;
        }
        Ok(())
    }

    /// Live votes for this recommendation: up and down counts.
    pub fn tally(&self) -> (i32, i32) {
        let mut up = 0;
        let mut down = 0;
        for vote in &self.votes {
            match vote.value {
                1 => up += 1,
                -1 => down += 1,
                _ => {}
            }
        }
        (up, down)
    }

    /// Net score used for ranking: upvotes minus downvotes.
    pub fn score(&self) -> i32 {
        let (up, down) = self.tally();
        up - down
    }

    /// This device's current vote, if any (`0` is a withdrawn vote).
    pub fn vote_by(&self, device_id: &str) -> i8 {
        self.votes
            .iter()
            .find(|vote| vote.voter_device_id == device_id)
            .map(|vote| vote.value)
            .unwrap_or(0)
    }

    /// Record this device's vote. Voting the same value twice is a no-op, so
    /// a double tap does not churn the stamp the peers merge on.
    pub fn apply_vote(
        &mut self,
        device_id: &str,
        value: i8,
        now_ms: i64,
    ) -> Result<bool, SocialError> {
        if !matches!(value, -1..=1) {
            return Err(SocialError::InvalidVote);
        }
        validate_id(device_id, SocialError::InvalidDevice)?;
        if now_ms <= 0 {
            return Err(SocialError::InvalidTimestamp);
        }
        if self.deleted {
            return Err(SocialError::UnknownRecord);
        }
        if let Some(existing) = self
            .votes
            .iter_mut()
            .find(|vote| vote.voter_device_id == device_id)
        {
            if existing.value == value {
                return Ok(false);
            }
            existing.value = value;
            existing.updated_at_ms = now_ms;
            existing.updated_by_device_id = device_id.to_string();
        } else {
            if self.votes.len() >= MAX_VOTES_PER_RECOMMENDATION {
                return Err(SocialError::TooManyRecords);
            }
            self.votes.push(Vote {
                voter_device_id: device_id.to_string(),
                value,
                updated_at_ms: now_ms,
                updated_by_device_id: device_id.to_string(),
            });
        }
        self.updated_at_ms = now_ms;
        self.updated_by_device_id = device_id.to_string();
        Ok(true)
    }

    /// Tombstone this recommendation; the row stays so peers cannot revive it.
    pub fn mark_deleted(&mut self, device_id: &str, now_ms: i64) -> Result<(), SocialError> {
        validate_id(device_id, SocialError::InvalidDevice)?;
        if now_ms <= 0 {
            return Err(SocialError::InvalidTimestamp);
        }
        self.deleted = true;
        self.updated_at_ms = now_ms;
        self.updated_by_device_id = device_id.to_string();
        Ok(())
    }

    pub fn is_tombstone_expired(&self, now_ms: i64) -> bool {
        self.deleted && now_ms.saturating_sub(self.updated_at_ms) > TOMBSTONE_RETENTION_MS
    }

    /// Latest activity on this recommendation — the freshness input of the
    /// ranking.
    pub fn last_activity_ms(&self) -> i64 {
        self.votes
            .iter()
            .map(|vote| vote.updated_at_ms)
            .chain(std::iter::once(self.updated_at_ms))
            .max()
            .unwrap_or(self.updated_at_ms)
    }
}

/// Merge two copies of the same recommendation.
///
/// The row (title, note, tombstone) is last-writer-wins. Votes are merged per
/// voter regardless of which row wins, so a device that added a vote while the
/// proposer edited the note keeps both changes.
pub fn merge_one(current: &Recommendation, incoming: &Recommendation) -> Recommendation {
    let incoming_wins = supersedes(
        incoming.updated_at_ms,
        &incoming.updated_by_device_id,
        current.updated_at_ms,
        &current.updated_by_device_id,
    );
    let mut merged = if incoming_wins {
        incoming.clone()
    } else {
        current.clone()
    };
    merged.votes = merge_votes(&current.votes, &incoming.votes);
    // The proposing device's handle is never merged away: peers relay rows
    // without one, and the proposer still has to be able to open its own file.
    if merged.media_id.is_none() {
        merged.media_id = current
            .media_id
            .clone()
            .or_else(|| incoming.media_id.clone());
    }
    merged
}

impl Recommendation {
    /// This recommendation with the proposing device's private handle removed.
    ///
    /// Title, year, note and votes travel; a local path or provider handle does
    /// not, because a peer has no way to use it and every way to misuse it.
    pub fn redacted_for_peers(&self) -> Recommendation {
        let mut shared = self.clone();
        shared.media_id = None;
        shared
    }
}

/// Union of vote registers keyed by voter, newer stamp wins.
pub fn merge_votes(left: &[Vote], right: &[Vote]) -> Vec<Vote> {
    let mut merged: Vec<Vote> = Vec::with_capacity(left.len().max(right.len()));
    for vote in left {
        merged.push(vote.clone());
    }
    for candidate in right {
        match merged
            .iter_mut()
            .find(|existing| existing.voter_device_id == candidate.voter_device_id)
        {
            Some(existing) => {
                if supersedes(
                    candidate.updated_at_ms,
                    &candidate.updated_by_device_id,
                    existing.updated_at_ms,
                    &existing.updated_by_device_id,
                ) {
                    *existing = candidate.clone();
                }
            }
            None => {
                if merged.len() < MAX_VOTES_PER_RECOMMENDATION {
                    merged.push(candidate.clone());
                }
            }
        }
    }
    merged.sort_by(|a, b| a.voter_device_id.cmp(&b.voter_device_id));
    merged
}

/// Merge an inbound list into the local one, in place.
pub fn merge_into(local: &mut Vec<Recommendation>, incoming: &[Recommendation]) -> MergeReport {
    let mut report = MergeReport::default();
    for candidate in incoming.iter().take(MAX_SOCIAL_RECORDS) {
        if candidate.validate().is_err() {
            report.rejected += 1;
            continue;
        }
        report.accepted += 1;
        match local
            .iter_mut()
            .find(|existing| existing.recommendation_id == candidate.recommendation_id)
        {
            Some(existing) => {
                let merged = merge_one(existing, candidate);
                if *existing != merged {
                    *existing = merged;
                    report.changed += 1;
                }
            }
            None => {
                if local.len() >= MAX_SOCIAL_RECORDS {
                    report.rejected += 1;
                    continue;
                }
                local.push(candidate.clone());
                report.changed += 1;
            }
        }
    }
    sort_for_display(local);
    report
}

/// Rank recommendations the way the list is shown everywhere.
///
/// 1. Net vote score — the group's opinion.
/// 2. Upvotes — between equal net scores, more people agreeing wins.
/// 3. Latest activity — a burst of votes lifts an item, and the ordering is
///    still a pure function of the records, so every device agrees.
/// 4. Oldest proposal first, then id — a total order for the last tie.
pub fn sort_for_display(entries: &mut [Recommendation]) {
    entries.sort_by(|a, b| {
        b.score()
            .cmp(&a.score())
            .then_with(|| b.tally().0.cmp(&a.tally().0))
            .then_with(|| b.last_activity_ms().cmp(&a.last_activity_ms()))
            .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
            .then_with(|| a.recommendation_id.cmp(&b.recommendation_id))
    });
}

/// Drop expired tombstones; live rows are never pruned here.
pub fn prune(entries: &mut Vec<Recommendation>, now_ms: i64) {
    entries.retain(|entry| !entry.is_tombstone_expired(now_ms));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(title: &str) -> RecommendationInput {
        RecommendationInput {
            title: title.into(),
            year: Some(2016),
            tmdb_id: None,
            source_kind: "localFile".into(),
            media_id: None,
            note: None,
        }
    }

    #[test]
    fn a_link_is_refused_as_a_recommendation_title() {
        let error = Recommendation::new(
            input("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            "device-a",
            "Abhi",
            1_000,
        )
        .unwrap_err();
        assert_eq!(error, SocialError::TitleLooksPrivate);
    }

    #[test]
    fn votes_merge_per_voter_so_one_device_cannot_vote_twice() {
        let mut left = Recommendation::new(input("Arrival"), "device-a", "Abhi", 1_000).unwrap();
        left.apply_vote("device-b", 1, 2_000).unwrap();
        let mut right = left.clone();
        right.apply_vote("device-b", -1, 3_000).unwrap();
        right.apply_vote("device-c", 1, 3_100).unwrap();

        let merged = merge_one(&left, &right);
        assert_eq!(merged.votes.len(), 2);
        assert_eq!(merged.vote_by("device-b"), -1);
        assert_eq!(merged.vote_by("device-c"), 1);
        assert_eq!(merged.score(), 0);

        // Commutative: the other direction gives the same votes.
        let other = merge_one(&right, &left);
        assert_eq!(other.votes, merged.votes);
    }

    #[test]
    fn a_peer_cannot_resurrect_a_deleted_recommendation() {
        let mut live = Recommendation::new(input("Heat"), "device-a", "Abhi", 1_000).unwrap();
        live.apply_vote("device-b", 1, 1_500).unwrap();
        let stale = live.clone();
        live.mark_deleted("device-a", 2_000).unwrap();

        let merged = merge_one(&live, &stale);
        assert!(merged.deleted, "the tombstone has the later stamp");
        // The vote still merges, so the deleted row is not a time machine.
        assert_eq!(merged.votes.len(), 1);
    }

    #[test]
    fn an_older_row_loses_even_when_it_arrives_last() {
        let mut current = Recommendation::new(input("Heat"), "device-a", "Abhi", 1_000).unwrap();
        current.note = Some("the diner scene".into());
        current.updated_at_ms = 5_000;
        current.updated_by_device_id = "device-b".into();

        let mut stale = current.clone();
        stale.note = None;
        stale.updated_at_ms = 4_000;
        stale.updated_by_device_id = "device-b".into();

        let merged = merge_one(&current, &stale);
        assert_eq!(merged.note.as_deref(), Some("the diner scene"));
    }

    #[test]
    fn new_votes_cannot_be_planted_on_a_deleted_row() {
        let mut entry = Recommendation::new(input("Heat"), "device-a", "Abhi", 1_000).unwrap();
        entry.mark_deleted("device-a", 2_000).unwrap();
        assert_eq!(
            entry.apply_vote("device-b", 1, 3_000),
            Err(SocialError::UnknownRecord)
        );
    }

    #[test]
    fn ranking_is_total_and_identical_on_every_device() {
        let mut a = Recommendation::new(input("A"), "device-a", "Abhi", 1_000).unwrap();
        let mut b = Recommendation::new(input("B"), "device-a", "Abhi", 2_000).unwrap();
        let mut c = Recommendation::new(input("C"), "device-a", "Abhi", 3_000).unwrap();
        a.apply_vote("device-b", 1, 4_000).unwrap();
        b.apply_vote("device-b", 1, 5_000).unwrap();
        b.apply_vote("device-c", 1, 5_000).unwrap();
        c.apply_vote("device-b", -1, 6_000).unwrap();

        let mut left = vec![a.clone(), b.clone(), c.clone()];
        let mut right = vec![c, a, b];
        sort_for_display(&mut left);
        sort_for_display(&mut right);
        let left_ids: Vec<_> = left.iter().map(|r| r.title.clone()).collect();
        let right_ids: Vec<_> = right.iter().map(|r| r.title.clone()).collect();
        assert_eq!(left_ids, right_ids);
        assert_eq!(left_ids, vec!["B", "A", "C"]);
    }

    #[test]
    fn a_duplicate_vote_does_not_churn_the_stamp() {
        let mut entry = Recommendation::new(input("Heat"), "device-a", "Abhi", 1_000).unwrap();
        assert!(entry.apply_vote("device-a", 1, 2_000).unwrap());
        let stamp = entry.updated_at_ms;
        assert!(!entry.apply_vote("device-a", 1, 9_000).unwrap());
        assert_eq!(entry.updated_at_ms, stamp);
    }

    #[test]
    fn invalid_inbound_rows_are_rejected_not_stored() {
        let mut local = Vec::new();
        let mut bad = Recommendation::new(input("Heat"), "device-a", "Abhi", 1_000).unwrap();
        bad.title = "https://example.com/watch".into();
        let report = merge_into(&mut local, &[bad]);
        assert_eq!(report.rejected, 1);
        assert!(local.is_empty());
    }

    #[test]
    fn tombstones_expire_but_live_rows_do_not() {
        let mut live = Recommendation::new(input("Heat"), "device-a", "Abhi", 1_000).unwrap();
        let mut gone = Recommendation::new(input("Dune"), "device-a", "Abhi", 1_000).unwrap();
        gone.mark_deleted("device-a", 2_000).unwrap();
        let mut entries = vec![live.clone(), gone];
        prune(&mut entries, 2_000 + TOMBSTONE_RETENTION_MS + 1);
        assert_eq!(entries.len(), 1);
        live.deleted = false;
        assert!(!live.is_tombstone_expired(i64::MAX / 2));
    }
}
