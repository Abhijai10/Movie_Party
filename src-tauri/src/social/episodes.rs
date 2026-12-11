//! Synchronized episodic playlists.
//!
//! A playlist is an ordered list of episodes a host assembled for one sitting.
//! Playback stays where it already lives — the host's libmpv/player adapter —
//! and this module owns only the *sequence state machine*: which episode is
//! canonical, when the room may move on, and what a guest must do with an
//! advance message that arrives late, twice, or against a stale copy.
//!
//! The desync rules, in one place:
//!
//! 1. only the host advances (guests never self-advance on end-of-media);
//! 2. an advance never happens while a participant is buffering or the party
//!    is not active — the room holds instead of splitting;
//! 3. the host names the episode it advanced to, and a guest loads *that*
//!    episode, not its own idea of "next" (its copy may be stale);
//! 4. ordinal is monotonic: a late, older advance is ignored, so reordered
//!    packets cannot rewind the room;
//! 5. applying the same advance twice is a no-op.

use serde::{Deserialize, Serialize};

use super::{
    supersedes, validate_id, validate_source_kind, validate_stamp, validate_text, MergeReport,
    SocialError,
};

pub const MAX_EPISODES_PER_PLAYLIST: usize = 200;
pub const MAX_PLAYLIST_TITLE_CHARS: usize = 200;
pub const MAX_EPISODE_TITLE_CHARS: usize = 200;

/// One episode in a playlist.
///
/// `media_id` is the host's local identity for the file (a path the host's
/// native adapter can open). Peers cannot resolve it and never try: they see
/// the title while the host owns the actual media.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Episode {
    pub episode_id: String,
    /// 1-based position the host chose. Sorting is `(ordinal, episode_id)`, so
    /// two episodes that claim the same slot still order deterministically.
    pub ordinal: u32,
    pub title: String,
    pub source_kind: String,
    pub media_id: Option<String>,
    pub duration_ms: Option<i64>,
    pub watched: bool,
    pub deleted: bool,
    pub updated_at_ms: i64,
    pub updated_by_device_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeInput {
    pub title: String,
    pub source_kind: String,
    pub media_id: Option<String>,
    pub duration_ms: Option<i64>,
}

/// An ordered set of episodes, host-owned and peer-merged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodePlaylist {
    pub playlist_id: String,
    pub title: String,
    pub added_by_device_id: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub updated_by_device_id: String,
    pub deleted: bool,
    #[serde(default)]
    pub items: Vec<Episode>,
}

/// What the room should do when the current episode ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum EpisodeTransition {
    /// Load `episode_id` on every participant.
    Advance {
        playlist_id: String,
        episode_id: String,
        ordinal: u32,
        from_episode_id: Option<String>,
    },
    /// Stay on the current episode. The reason is user-facing.
    Hold(TransitionHold),
    /// The playlist is finished.
    Complete { playlist_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransitionHold {
    /// A participant has not reported ready (buffering, reconnecting).
    NotEveryoneReady,
    /// No party is running, so nobody to move.
    PartyInactive,
    /// The caller's idea of "current" is not in the playlist.
    CurrentEpisodeUnknown,
    /// There is nothing after the current episode.
    NoFurtherEpisodes,
}

impl TransitionHold {
    /// User-facing sentence the UI can show as-is.
    pub fn message(self) -> &'static str {
        match self {
            TransitionHold::NotEveryoneReady => "Holding for someone who is still catching up.",
            TransitionHold::PartyInactive => "Start the party before moving to the next episode.",
            TransitionHold::CurrentEpisodeUnknown => {
                "This episode is not in the playlist any more."
            }
            TransitionHold::NoFurtherEpisodes => "That was the last episode.",
        }
    }
}

impl EpisodePlaylist {
    pub fn new(
        title: &str,
        episodes: Vec<EpisodeInput>,
        device_id: &str,
        now_ms: i64,
    ) -> Result<Self, SocialError> {
        let title = title.trim().to_string();
        validate_text(&title, MAX_PLAYLIST_TITLE_CHARS, SocialError::EmptyTitle)?;
        if title.chars().count() > MAX_PLAYLIST_TITLE_CHARS {
            return Err(SocialError::TitleTooLong);
        }
        validate_id(device_id, SocialError::InvalidDevice)?;
        if now_ms <= 0 {
            return Err(SocialError::InvalidTimestamp);
        }
        let items = build_items(episodes, device_id, now_ms)?;
        Ok(Self {
            playlist_id: uuid::Uuid::now_v7().to_string(),
            title,
            added_by_device_id: device_id.to_string(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            updated_by_device_id: device_id.to_string(),
            deleted: false,
            items,
        })
    }

    pub fn validate(&self) -> Result<(), SocialError> {
        validate_id(&self.playlist_id, SocialError::InvalidId)?;
        validate_text(
            &self.title,
            MAX_PLAYLIST_TITLE_CHARS,
            SocialError::EmptyTitle,
        )?;
        validate_id(&self.added_by_device_id, SocialError::InvalidDevice)?;
        validate_stamp(self.updated_at_ms, &self.updated_by_device_id)?;
        if self.created_at_ms <= 0 {
            return Err(SocialError::InvalidTimestamp);
        }
        if self.items.len() > MAX_EPISODES_PER_PLAYLIST {
            return Err(SocialError::TooManyRecords);
        }
        for item in &self.items {
            item.validate()?;
        }
        Ok(())
    }

    /// Live episodes in playback order.
    pub fn ordered(&self) -> Vec<&Episode> {
        let mut live: Vec<&Episode> = self.items.iter().filter(|item| !item.deleted).collect();
        live.sort_by(|a, b| {
            a.ordinal
                .cmp(&b.ordinal)
                .then_with(|| a.episode_id.cmp(&b.episode_id))
        });
        live
    }

    pub fn episode(&self, episode_id: &str) -> Option<&Episode> {
        self.items
            .iter()
            .find(|item| item.episode_id == episode_id && !item.deleted)
    }

    /// The episode after `current`, or the first one when nothing played yet.
    pub fn next_after(&self, current_episode_id: Option<&str>) -> Option<&Episode> {
        let ordered = self.ordered();
        match current_episode_id {
            None => ordered.first().copied(),
            Some(current) => {
                let position = ordered.iter().position(|item| item.episode_id == current)?;
                ordered.get(position + 1).copied()
            }
        }
    }

    /// Host-side: append an episode to the end of the order.
    pub fn push_episode(
        &mut self,
        input: EpisodeInput,
        device_id: &str,
        now_ms: i64,
    ) -> Result<String, SocialError> {
        if self.items.len() >= MAX_EPISODES_PER_PLAYLIST {
            return Err(SocialError::TooManyRecords);
        }
        let ordinal = self
            .ordered()
            .last()
            .map(|item| item.ordinal + 1)
            .unwrap_or(1);
        let item = build_episode(input, ordinal, device_id, now_ms)?;
        let id = item.episode_id.clone();
        self.items.push(item);
        self.updated_at_ms = now_ms;
        self.updated_by_device_id = device_id.to_string();
        Ok(id)
    }

    /// Tombstone one episode; the row stays so a stale peer cannot revive it.
    pub fn remove_episode(
        &mut self,
        episode_id: &str,
        device_id: &str,
        now_ms: i64,
    ) -> Result<(), SocialError> {
        let item = self
            .items
            .iter_mut()
            .find(|item| item.episode_id == episode_id)
            .ok_or(SocialError::UnknownRecord)?;
        item.deleted = true;
        item.updated_at_ms = now_ms;
        item.updated_by_device_id = device_id.to_string();
        self.updated_at_ms = now_ms;
        self.updated_by_device_id = device_id.to_string();
        Ok(())
    }

    pub fn mark_watched(
        &mut self,
        episode_id: &str,
        device_id: &str,
        now_ms: i64,
    ) -> Result<(), SocialError> {
        let item = self
            .items
            .iter_mut()
            .find(|item| item.episode_id == episode_id)
            .ok_or(SocialError::UnknownRecord)?;
        item.watched = true;
        item.updated_at_ms = now_ms;
        item.updated_by_device_id = device_id.to_string();
        self.updated_at_ms = now_ms;
        self.updated_by_device_id = device_id.to_string();
        Ok(())
    }

    pub fn mark_deleted(&mut self, device_id: &str, now_ms: i64) -> Result<(), SocialError> {
        self.deleted = true;
        self.updated_at_ms = now_ms;
        self.updated_by_device_id = device_id.to_string();
        Ok(())
    }
}

impl Episode {
    pub fn validate(&self) -> Result<(), SocialError> {
        validate_id(&self.episode_id, SocialError::InvalidId)?;
        validate_text(
            &self.title,
            MAX_EPISODE_TITLE_CHARS,
            SocialError::EmptyTitle,
        )?;
        if self.title.chars().count() > MAX_EPISODE_TITLE_CHARS {
            return Err(SocialError::TitleTooLong);
        }
        if super::looks_like_a_link(&self.title) {
            return Err(SocialError::TitleLooksPrivate);
        }
        validate_source_kind(&self.source_kind)?;
        validate_stamp(self.updated_at_ms, &self.updated_by_device_id)?;
        if self.ordinal == 0 {
            return Err(SocialError::InvalidEpisodes);
        }
        if self.duration_ms.is_some_and(|duration| duration <= 0) {
            return Err(SocialError::InvalidTimestamp);
        }
        Ok(())
    }
}

fn build_episode(
    input: EpisodeInput,
    ordinal: u32,
    device_id: &str,
    now_ms: i64,
) -> Result<Episode, SocialError> {
    let title = input.title.trim().to_string();
    validate_text(&title, MAX_EPISODE_TITLE_CHARS, SocialError::EmptyTitle)?;
    if title.chars().count() > MAX_EPISODE_TITLE_CHARS {
        return Err(SocialError::TitleTooLong);
    }
    if super::looks_like_a_link(&title) {
        return Err(SocialError::TitleLooksPrivate);
    }
    validate_source_kind(&input.source_kind)?;
    validate_id(device_id, SocialError::InvalidDevice)?;
    Ok(Episode {
        episode_id: uuid::Uuid::now_v7().to_string(),
        ordinal,
        title,
        source_kind: input.source_kind,
        media_id: input.media_id,
        duration_ms: input.duration_ms,
        watched: false,
        deleted: false,
        updated_at_ms: now_ms.max(1),
        updated_by_device_id: device_id.to_string(),
    })
}

fn build_items(
    episodes: Vec<EpisodeInput>,
    device_id: &str,
    now_ms: i64,
) -> Result<Vec<Episode>, SocialError> {
    if episodes.len() > MAX_EPISODES_PER_PLAYLIST {
        return Err(SocialError::TooManyRecords);
    }
    episodes
        .into_iter()
        .enumerate()
        .map(|(index, input)| build_episode(input, index as u32 + 1, device_id, now_ms))
        .collect()
}

/// Decide what the room does when the current episode ends.
///
/// Called on the host, which then broadcasts the answer. Every guard is a
/// reason to *hold*, never to guess: holding keeps participants together.
pub fn plan_transition(
    playlist: &EpisodePlaylist,
    current_episode_id: Option<&str>,
    party_active: bool,
    everyone_ready: bool,
) -> EpisodeTransition {
    if !party_active {
        return EpisodeTransition::Hold(TransitionHold::PartyInactive);
    }
    if playlist.deleted {
        return EpisodeTransition::Hold(TransitionHold::CurrentEpisodeUnknown);
    }
    if !everyone_ready {
        return EpisodeTransition::Hold(TransitionHold::NotEveryoneReady);
    }
    if let Some(current) = current_episode_id {
        if playlist.episode(current).is_none() {
            return EpisodeTransition::Hold(TransitionHold::CurrentEpisodeUnknown);
        }
    }
    match playlist.next_after(current_episode_id) {
        Some(next) => EpisodeTransition::Advance {
            playlist_id: playlist.playlist_id.clone(),
            episode_id: next.episode_id.clone(),
            ordinal: next.ordinal,
            from_episode_id: current_episode_id.map(str::to_string),
        },
        None => {
            if current_episode_id.is_none() {
                EpisodeTransition::Hold(TransitionHold::NoFurtherEpisodes)
            } else {
                EpisodeTransition::Complete {
                    playlist_id: playlist.playlist_id.clone(),
                }
            }
        }
    }
}

/// Guest side: which episode to load for an advance the host announced.
///
/// The host names the episode. If this device's copy does not contain it (a
/// stale merge), the answer is `None` — the guest waits for the next sync
/// instead of inventing a different episode, which is exactly how two devices
/// end up playing different things.
pub fn reconcile_advance<'a>(
    playlist: &'a EpisodePlaylist,
    host_episode_id: &str,
) -> Option<&'a Episode> {
    playlist.episode(host_episode_id)
}

/// Guest side: should a received advance be applied at all?
///
/// Ordinal is monotonic, so a late packet from an earlier transition can never
/// rewind the room. Re-applying the current ordinal is a no-op.
pub fn should_apply_advance(current_ordinal: Option<u32>, incoming_ordinal: u32) -> bool {
    match current_ordinal {
        None => incoming_ordinal > 0,
        Some(current) => incoming_ordinal > current,
    }
}

/// Merge two copies of one playlist.
///
/// Row fields are last-writer-wins; episodes merge individually, so a host
/// that appended episode 4 and a guest that marked episode 2 watched keep both
/// edits instead of one overwriting the other.
pub fn merge_one(current: &EpisodePlaylist, incoming: &EpisodePlaylist) -> EpisodePlaylist {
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
    merged.items = merge_items(&current.items, &incoming.items);
    merged
}

pub fn merge_items(left: &[Episode], right: &[Episode]) -> Vec<Episode> {
    let mut merged: Vec<Episode> = left.to_vec();
    for candidate in right {
        match merged
            .iter_mut()
            .find(|existing| existing.episode_id == candidate.episode_id)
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
                if merged.len() < MAX_EPISODES_PER_PLAYLIST {
                    merged.push(candidate.clone());
                }
            }
        }
    }
    merged.sort_by(|a, b| {
        a.ordinal
            .cmp(&b.ordinal)
            .then_with(|| a.episode_id.cmp(&b.episode_id))
    });
    merged
}

pub fn merge_into(local: &mut Vec<EpisodePlaylist>, incoming: &[EpisodePlaylist]) -> MergeReport {
    let mut report = MergeReport::default();
    for candidate in incoming {
        if candidate.validate().is_err() {
            report.rejected += 1;
            continue;
        }
        report.accepted += 1;
        match local
            .iter_mut()
            .find(|existing| existing.playlist_id == candidate.playlist_id)
        {
            Some(existing) => {
                let merged = merge_one(existing, candidate);
                if *existing != merged {
                    *existing = merged;
                    report.changed += 1;
                }
            }
            None => {
                local.push(candidate.clone());
                report.changed += 1;
            }
        }
    }
    local.sort_by(|a, b| a.playlist_id.cmp(&b.playlist_id));
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn episode_input(title: &str) -> EpisodeInput {
        EpisodeInput {
            title: title.into(),
            source_kind: "localFile".into(),
            media_id: Some(format!("/Users/host/{title}.mkv")),
            duration_ms: Some(1_500_000),
        }
    }

    fn playlist() -> EpisodePlaylist {
        EpisodePlaylist::new(
            "Season 1",
            vec![
                episode_input("Pilot"),
                episode_input("Second"),
                episode_input("Third"),
            ],
            "device-host",
            1_000,
        )
        .unwrap()
    }

    #[test]
    fn the_sequence_walks_forward_and_completes() {
        let playlist = playlist();
        let pilot = playlist.ordered()[0].episode_id.clone();
        let second = playlist.ordered()[1].episode_id.clone();
        let third = playlist.ordered()[2].episode_id.clone();

        match plan_transition(&playlist, None, true, true) {
            EpisodeTransition::Advance {
                episode_id,
                ordinal,
                ..
            } => {
                assert_eq!(episode_id, pilot);
                assert_eq!(ordinal, 1);
            }
            other => panic!("expected a first advance, got {other:?}"),
        }
        match plan_transition(&playlist, Some(&second), true, true) {
            EpisodeTransition::Advance {
                episode_id,
                ordinal,
                from_episode_id,
                ..
            } => {
                assert_eq!(episode_id, third);
                assert_eq!(ordinal, 3);
                assert_eq!(from_episode_id.as_deref(), Some(second.as_str()));
            }
            other => panic!("expected an advance, got {other:?}"),
        }
        assert_eq!(
            plan_transition(&playlist, Some(&third), true, true),
            EpisodeTransition::Complete {
                playlist_id: playlist.playlist_id.clone()
            }
        );
    }

    #[test]
    fn a_buffering_participant_holds_the_room_instead_of_splitting_it() {
        let playlist = playlist();
        let pilot = playlist.ordered()[0].episode_id.clone();
        assert_eq!(
            plan_transition(&playlist, Some(&pilot), true, false),
            EpisodeTransition::Hold(TransitionHold::NotEveryoneReady)
        );
    }

    #[test]
    fn no_party_means_no_transition() {
        let playlist = playlist();
        assert_eq!(
            plan_transition(&playlist, None, false, true),
            EpisodeTransition::Hold(TransitionHold::PartyInactive)
        );
    }

    #[test]
    fn a_removed_episode_is_skipped_not_played() {
        let mut playlist = playlist();
        let second = playlist.ordered()[1].episode_id.clone();
        playlist
            .remove_episode(&second, "device-host", 5_000)
            .unwrap();
        let pilot = playlist.ordered()[0].episode_id.clone();
        match plan_transition(&playlist, Some(&pilot), true, true) {
            EpisodeTransition::Advance { ordinal, .. } => assert_eq!(ordinal, 3),
            other => panic!("expected a skip, got {other:?}"),
        }
    }

    #[test]
    fn a_guest_loads_the_episode_the_host_named_not_its_own_guess() {
        let host = playlist();
        let pilot = host.ordered()[0].episode_id.clone();
        let third = host.ordered()[2].episode_id.clone();

        // The guest's copy missed a merge, so its own "next" is wrong.
        let mut stale = host.clone();
        stale.items.retain(|item| item.episode_id != third);
        assert_ne!(
            stale.next_after(Some(&pilot)).map(|item| &item.episode_id),
            Some(&third)
        );
        // The host's word settles it.
        let applied = reconcile_advance(&stale, &third);
        assert!(
            applied.is_none(),
            "a stale copy must not guess another episode"
        );

        // With a fresh copy the named episode is applied exactly.
        let applied = reconcile_advance(&host, &third).expect("episode present");
        assert_eq!(applied.episode_id, third);
    }

    #[test]
    fn a_late_advance_never_rewinds_the_room() {
        assert!(!should_apply_advance(Some(3), 1));
        assert!(!should_apply_advance(Some(3), 3));
        assert!(should_apply_advance(Some(3), 4));
        assert!(should_apply_advance(None, 1));
        assert!(!should_apply_advance(None, 0));
    }

    #[test]
    fn both_devices_edits_survive_the_merge() {
        let host = playlist();
        let mut guest = host.clone();
        // Guest marks the pilot watched; host appends a fourth episode later.
        let pilot = host.ordered()[0].episode_id.clone();
        guest.mark_watched(&pilot, "device-guest", 2_000).unwrap();

        let mut host = host;
        host.push_episode(episode_input("Fourth"), "device-host", 3_000)
            .unwrap();

        let merged_a = merge_one(&host, &guest);
        let merged_b = merge_one(&guest, &host);
        assert_eq!(merged_a.items.len(), 4);
        assert_eq!(merged_a.items, merged_b.items);
        assert!(merged_a.episode(&pilot).expect("pilot present").watched);
        assert!(merged_a.ordered().iter().any(|item| item.title == "Fourth"));
    }

    #[test]
    fn an_episode_tombstone_survives_and_blocks_revival() {
        let live = playlist();
        let second = live.ordered()[1].episode_id.clone();
        let mut deleted = live.clone();
        deleted
            .remove_episode(&second, "device-host", 9_000)
            .unwrap();
        let merged = merge_one(&deleted, &live);
        assert!(merged.episode(&second).is_none());
        assert_eq!(merged.ordered().len(), 2);
    }

    #[test]
    fn a_playlist_row_tombstone_holds_rather_than_plays() {
        let mut playlist = playlist();
        playlist.mark_deleted("device-host", 4_000).unwrap();
        assert_eq!(
            plan_transition(&playlist, None, true, true),
            EpisodeTransition::Hold(TransitionHold::CurrentEpisodeUnknown)
        );
    }

    #[test]
    fn an_unknown_current_episode_holds() {
        let playlist = playlist();
        assert_eq!(
            plan_transition(&playlist, Some("gone"), true, true),
            EpisodeTransition::Hold(TransitionHold::CurrentEpisodeUnknown)
        );
    }

    #[test]
    fn an_empty_playlist_has_nothing_to_advance_to() {
        let empty = EpisodePlaylist::new("Empty", vec![], "device-host", 1_000).unwrap();
        assert_eq!(
            plan_transition(&empty, None, true, true),
            EpisodeTransition::Hold(TransitionHold::NoFurtherEpisodes)
        );
    }

    #[test]
    fn a_link_is_refused_as_an_episode_title() {
        let error = EpisodePlaylist::new(
            "Season 1",
            vec![EpisodeInput {
                title: "https://example.com/e1".into(),
                source_kind: "online".into(),
                media_id: None,
                duration_ms: None,
            }],
            "device-host",
            1_000,
        )
        .unwrap_err();
        assert_eq!(error, SocialError::TitleLooksPrivate);
    }

    #[test]
    fn ordering_is_stable_when_two_episodes_claim_one_slot() {
        let mut playlist = playlist();
        playlist.items[1].ordinal = 1;
        let ordered: Vec<_> = playlist.ordered().iter().map(|i| i.ordinal).collect();
        assert_eq!(ordered, vec![1, 1, 3]);
        // Ties break by id, so every device shows the same order.
        let mut shuffled = playlist.clone();
        shuffled.items.reverse();
        let a: Vec<_> = playlist
            .ordered()
            .iter()
            .map(|i| i.episode_id.clone())
            .collect();
        let b: Vec<_> = shuffled
            .ordered()
            .iter()
            .map(|i| i.episode_id.clone())
            .collect();
        assert_eq!(a, b);
    }
}
