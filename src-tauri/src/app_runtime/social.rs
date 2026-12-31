//! M12 runtime surface: the IPC entry points, the peer sync path and the
//! episode cursor.
//!
//! SQLite is the source of truth. Every mutation is a write to the local
//! database followed by a rebuild of the in-memory mirror and a rebroadcast of
//! the shareable snapshot, so an edit made offline is already in the database
//! and travels as soon as a room connects — there is no separate outbox to
//! rot.

use std::{path::PathBuf, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};

use super::{
    snapshot_from_state, sync_room_snapshot, wall_now_ms, AppRuntime, AppRuntimeState, AppSnapshot,
    QuicServerEvent, READY_MINIMUM_BUFFER_MS,
};
use crate::media::manifest::MediaManifest;
use crate::social::{
    episodes::{EpisodeInput, EpisodePlaylist, EpisodeTransition},
    history::{self, WatchHistoryEntry, WatchHistoryInput},
    recommend::{Recommendation, RecommendationInput},
    stats::{self, RoomTotals, ViewingStats},
    MergeReport, SharePolicy, SocialSnapshot,
};
use crate::storage::sqlite::MoviePartyDb;
use crate::sync::state_machine::RoomState;

/// The converged rows one merge produced, and what it changed.
pub(crate) struct MergedSocial {
    pub report: MergeReport,
    pub recommendations: Vec<Recommendation>,
    pub history: Vec<WatchHistoryEntry>,
    pub stats: Vec<ViewingStats>,
    pub playlists: Vec<EpisodePlaylist>,
}

/// Where the live party sits in an episodic playlist. Host-authoritative.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeCursor {
    pub playlist_id: String,
    pub episode_id: String,
    pub ordinal: u32,
}

/// A transition owns effects only while its original room and launch do.
#[derive(Clone, Debug)]
pub(crate) struct EpisodeTransitionOwner {
    room_generation: u64,
    transition_id: String,
}

impl EpisodeTransitionOwner {
    pub(super) fn current(state: &AppRuntimeState) -> Option<Self> {
        Some(Self {
            room_generation: state.session_generation,
            transition_id: state.episode_launch.as_ref()?.transition_id.clone(),
        })
    }

    fn owns(&self, state: &AppRuntimeState) -> bool {
        state.session_generation == self.room_generation
            && state
                .episode_launch
                .as_ref()
                .is_some_and(|launch| launch.transition_id == self.transition_id)
    }
}

const EPISODE_OVERTAKEN: &str = "MP-EP-016 that episode or room is no longer current";

/// Everything the Discover screen renders in one payload.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SocialView {
    pub recommendations: Vec<Recommendation>,
    pub history: Vec<WatchHistoryEntry>,
    pub local_stats: Option<ViewingStats>,
    pub peer_stats: Vec<ViewingStats>,
    pub totals: RoomTotals,
    pub playlists: Vec<EpisodePlaylist>,
    pub share_policy: SharePolicy,
    pub current_episode: Option<EpisodeCursor>,
}

impl AppRuntime {
    fn social_db(&self) -> Result<Arc<MoviePartyDb>, String> {
        let state = self.lock();
        state
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())
    }

    fn social_device(&self) -> (String, String) {
        (self.inner.identity().device_id, self.current_display_name())
    }

    /// Read the database, settle the derived state (stats, pruning, ordering),
    /// update the in-memory mirror and return the view.
    fn rebuild_social(&self, db: &MoviePartyDb) -> Result<SocialView, String> {
        let _history = self.inner.social_history_guard();
        self.rebuild_social_in_history_gate(db)
    }

    // Caller holds the local social-history guard throughout read, changes to
    // derived rows, mirror update and reindex. A clear cannot overtake a stale
    // read and then have that read restore history or index rows.
    fn rebuild_social_in_history_gate(&self, db: &MoviePartyDb) -> Result<SocialView, String> {
        let (device_id, display_name) = self.social_device();
        let now_ms = wall_now_ms();

        let mut recommendations = db
            .list_recommendations()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        crate::social::recommend::prune(&mut recommendations, now_ms);
        db.replace_recommendations(&recommendations)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;

        let mut stored_history = db
            .list_watch_history_with_tombstones()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        history::prune(&mut stored_history, now_ms);
        db.replace_watch_history(&stored_history)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;

        let local_stats = stats::compute_local(&stored_history, &device_id, &display_name, now_ms);
        let mut stored_stats = db
            .list_viewing_stats()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        stats::merge_into(&mut stored_stats, std::slice::from_ref(&local_stats));
        db.replace_viewing_stats(&stored_stats)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;

        let playlists = db
            .list_episode_playlists()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        let share_policy = db
            .social_share_policy()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;

        let peer_stats = stored_stats
            .iter()
            .filter(|row| row.device_id != device_id)
            .cloned()
            .collect::<Vec<_>>();
        let totals = stats::room_totals(&stored_stats);
        let history_view: Vec<WatchHistoryEntry> = stored_history
            .into_iter()
            .filter(|entry| !entry.deleted)
            .collect();

        let view = {
            let mut state = self.lock();
            state.recommendations = recommendations
                .iter()
                .filter(|entry| !entry.deleted)
                .cloned()
                .collect();
            state.recommendations = {
                let mut live = state.recommendations.clone();
                crate::social::recommend::sort_for_display(&mut live);
                live
            };
            state.watch_history = history_view.clone();
            state.viewing_stats = {
                let mut rows = peer_stats.clone();
                rows.push(local_stats.clone());
                rows
            };
            state.episode_playlists = playlists.clone();
            state.share_policy = share_policy;
            SocialView {
                recommendations: state.recommendations.clone(),
                history: history_view,
                local_stats: Some(local_stats),
                peer_stats,
                totals,
                playlists,
                share_policy,
                current_episode: state.current_episode.clone(),
            }
        };
        self.refresh_search_index(db, &view)?;
        Ok(view)
    }

    /// Restate the discovery index from the state that was just read, so the
    /// index is a function of the social tables and can never drift from them.
    fn refresh_search_index(&self, db: &MoviePartyDb, view: &SocialView) -> Result<(), String> {
        let mut docs: Vec<crate::social::search::SearchDoc> = Vec::new();
        for entry in &view.recommendations {
            docs.push(crate::social::search::SearchDoc {
                kind: crate::social::search::SearchKind::Recommendation,
                document_id: entry.recommendation_id.clone(),
                title: entry.title.clone(),
                note: entry.note.clone().unwrap_or_default(),
                provider: entry.source_kind.clone(),
                updated_at_ms: entry.updated_at_ms,
            });
        }
        for entry in &view.history {
            docs.push(crate::social::search::SearchDoc {
                kind: crate::social::search::SearchKind::History,
                document_id: entry.history_id.clone(),
                title: entry.title.clone(),
                note: String::new(),
                provider: entry.provider.clone().unwrap_or_default(),
                updated_at_ms: entry.ended_at_ms,
            });
        }
        for entry in &view.playlists {
            docs.push(crate::social::search::SearchDoc {
                kind: crate::social::search::SearchKind::Playlist,
                document_id: entry.playlist_id.clone(),
                title: entry.title.clone(),
                note: entry
                    .items
                    .iter()
                    .map(|item| item.title.clone())
                    .collect::<Vec<_>>()
                    .join(" "),
                provider: String::new(),
                updated_at_ms: entry.updated_at_ms,
            });
        }
        db.reindex_social(&docs)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        Ok(())
    }

    /// Search the local discovery index, optionally limited to some kinds.
    pub fn search_social(
        &self,
        query: String,
        kinds: Vec<String>,
        limit: Option<u32>,
    ) -> Result<Vec<crate::social::search::SearchHit>, String> {
        let db = self.social_db()?;
        let kinds: Vec<crate::social::search::SearchKind> = kinds
            .iter()
            .filter_map(|raw| crate::social::search::SearchKind::parse(raw))
            .collect();
        let limit = limit
            .map(|value| usize::try_from(value).unwrap_or(usize::MAX))
            .unwrap_or(crate::social::search::SEARCH_LIMIT_DEFAULT);
        db.search_social(&query, &kinds, limit)
            .map_err(|e| format!("MP-STORE-001 {e}"))
    }

    /// Refresh from storage; a storage failure falls back to the last mirror
    /// so the screen still renders something true rather than an error page.
    pub fn get_social_view(&self) -> SocialView {
        let _history = self.inner.social_history_guard();
        match self.social_db() {
            Ok(db) => match self.rebuild_social_in_history_gate(&db) {
                Ok(view) => view,
                Err(_) => self.social_mirror(),
            },
            Err(_) => self.social_mirror(),
        }
    }

    fn social_mirror(&self) -> SocialView {
        // social_device() also reads the display name under the state lock.
        // The mirror only needs the device ID, so do not re-enter that lock.
        let device_id = self.inner.identity().device_id;
        let state = self.lock();
        let totals = stats::room_totals(&state.viewing_stats);
        let local = state
            .viewing_stats
            .iter()
            .find(|row| row.device_id == device_id)
            .cloned();
        SocialView {
            recommendations: state.recommendations.clone(),
            history: state.watch_history.clone(),
            local_stats: local,
            peer_stats: state
                .viewing_stats
                .iter()
                .filter(|row| row.device_id != device_id)
                .cloned()
                .collect(),
            totals,
            playlists: state.episode_playlists.clone(),
            share_policy: state.share_policy,
            current_episode: state.current_episode.clone(),
        }
    }

    // ── Recommendations and votes ──────────────────────────────────────────

    pub fn add_recommendation(&self, input: RecommendationInput) -> Result<SocialView, String> {
        // Serialize the write with the older rebuild's read/replace interval.
        let _history = self.inner.social_history_guard();
        let db = self.social_db()?;
        let (device_id, display_name) = self.social_device();
        let entry = Recommendation::new(input, &device_id, &display_name, wall_now_ms().max(1))
            .map_err(|error| error.to_string())?;
        db.upsert_recommendation(&entry)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.broadcast_social();
        self.rebuild_social_in_history_gate(&db)
    }

    pub fn vote_recommendation(
        &self,
        recommendation_id: &str,
        value: i8,
    ) -> Result<SocialView, String> {
        // Serialize the write with the older rebuild's read/replace interval.
        let _history = self.inner.social_history_guard();
        let db = self.social_db()?;
        let (device_id, _) = self.social_device();
        let mut entries = db
            .list_recommendations()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        let entry = entries
            .iter_mut()
            .find(|entry| entry.recommendation_id == recommendation_id && !entry.deleted)
            .ok_or_else(|| crate::social::SocialError::UnknownRecord.to_string())?;
        entry
            .apply_vote(&device_id, value, wall_now_ms().max(1))
            .map_err(|error| error.to_string())?;
        db.upsert_recommendation(entry)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.broadcast_social();
        self.rebuild_social_in_history_gate(&db)
    }

    pub fn remove_recommendation(&self, recommendation_id: &str) -> Result<SocialView, String> {
        // Serialize the write with the older rebuild's read/replace interval.
        let _history = self.inner.social_history_guard();
        let db = self.social_db()?;
        let (device_id, _) = self.social_device();
        let mut entries = db
            .list_recommendations()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        let entry = entries
            .iter_mut()
            .find(|entry| entry.recommendation_id == recommendation_id)
            .ok_or_else(|| crate::social::SocialError::UnknownRecord.to_string())?;
        entry
            .mark_deleted(&device_id, wall_now_ms().max(1))
            .map_err(|error| error.to_string())?;
        db.upsert_recommendation(entry)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.broadcast_social();
        self.rebuild_social_in_history_gate(&db)
    }

    // ── Watch history ──────────────────────────────────────────────────────

    pub fn record_watch_history(&self, input: WatchHistoryInput) -> Result<SocialView, String> {
        let _history = self.inner.social_history_guard();
        let db = self.social_db()?;
        let (device_id, _) = self.social_device();
        let entry = WatchHistoryEntry::new(input, &device_id, wall_now_ms().max(1))
            .map_err(|error| error.to_string())?;
        db.upsert_watch_history(&entry)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.broadcast_social();
        self.rebuild_social_in_history_gate(&db)
    }

    pub fn clear_watch_history(&self) -> Result<SocialView, String> {
        let _history = self.inner.social_history_guard();
        let db = self.social_db()?;
        let (device_id, display_name) = self.social_device();
        let (policy, cleared) = db
            .clear_history_and_sharing(&device_id, &display_name, wall_now_ms())
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        // The clear and policy are durable together. Even if unrelated display
        // rebuilding fails, a fallback must not revive the cleared local mirror.
        {
            let mut state = self.lock();
            state.watch_history.clear();
            state
                .viewing_stats
                .retain(|row| row.device_id != device_id);
            state.viewing_stats.push(cleared);
            state.share_policy = policy;
        }
        let view = self.rebuild_social_in_history_gate(&db)?;
        self.broadcast_social();
        Ok(view)
    }

    // ── Privacy switches ───────────────────────────────────────────────────

    pub fn set_social_share_policy(&self, policy: SharePolicy) -> Result<SocialView, String> {
        let _history = self.inner.social_history_guard();
        let db = self.social_db()?;
        db.save_social_share_policy(policy)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.lock().share_policy = policy;
        self.broadcast_social();
        self.rebuild_social_in_history_gate(&db)
    }

    // ── Episodic playlists ─────────────────────────────────────────────────

    pub fn create_episode_playlist(
        &self,
        title: &str,
        episodes: Vec<EpisodeInput>,
    ) -> Result<SocialView, String> {
        let db = self.social_db()?;
        let (device_id, _) = self.social_device();
        let playlist = EpisodePlaylist::new(title, episodes, &device_id, wall_now_ms().max(1))
            .map_err(|error| error.to_string())?;
        db.upsert_episode_playlist(&playlist)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.broadcast_social();
        self.rebuild_social(&db)
    }

    pub fn add_playlist_episode(
        &self,
        playlist_id: &str,
        input: EpisodeInput,
    ) -> Result<SocialView, String> {
        let db = self.social_db()?;
        let (device_id, _) = self.social_device();
        let mut playlist = self.load_playlist(&db, playlist_id)?;
        playlist
            .push_episode(input, &device_id, wall_now_ms().max(1))
            .map_err(|error| error.to_string())?;
        db.upsert_episode_playlist(&playlist)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.broadcast_social();
        self.rebuild_social(&db)
    }

    pub fn remove_playlist_episode(
        &self,
        playlist_id: &str,
        episode_id: &str,
    ) -> Result<SocialView, String> {
        let db = self.social_db()?;
        let (device_id, _) = self.social_device();
        let mut playlist = self.load_playlist(&db, playlist_id)?;
        playlist
            .remove_episode(episode_id, &device_id, wall_now_ms().max(1))
            .map_err(|error| error.to_string())?;
        db.upsert_episode_playlist(&playlist)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.broadcast_social();
        self.rebuild_social(&db)
    }

    pub fn delete_episode_playlist(&self, playlist_id: &str) -> Result<SocialView, String> {
        let db = self.social_db()?;
        let (device_id, _) = self.social_device();
        let mut playlist = self.load_playlist(&db, playlist_id)?;
        playlist
            .mark_deleted(&device_id, wall_now_ms().max(1))
            .map_err(|error| error.to_string())?;
        db.upsert_episode_playlist(&playlist)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        let mut state = self.lock();
        if state
            .current_episode
            .as_ref()
            .is_some_and(|cursor| cursor.playlist_id == playlist_id)
        {
            state.current_episode = None;
        }
        drop(state);
        self.broadcast_social();
        self.rebuild_social(&db)
    }

    fn load_playlist(
        &self,
        db: &MoviePartyDb,
        playlist_id: &str,
    ) -> Result<EpisodePlaylist, String> {
        db.list_episode_playlists_with_tombstones()
            .map_err(|e| format!("MP-STORE-001 {e}"))?
            .into_iter()
            .find(|playlist| playlist.playlist_id == playlist_id)
            .ok_or_else(|| crate::social::SocialError::UnknownRecord.to_string())
    }

    // ── Episode transitions ────────────────────────────────────────────────

    /// Host: move to the next episode if the room is together and ready.
    ///
    /// The decision comes from `plan_transition`, which holds rather than
    /// guessing; the resulting advance is broadcast so every participant
    /// loads the episode the host named.
    pub fn advance_episode(
        &self,
        playlist_id: &str,
        current_episode_id: Option<&str>,
    ) -> Result<EpisodeTransition, String> {
        let db = self.social_db()?;
        let is_host = { Self::is_host_role(&self.lock()) };
        // M19A: the playlist is the host's authority. A guest that asks for an
        // advance is refused before anything else is even read, so the refusal
        // never depends on what this device happens to have cached.
        if !is_host {
            return Err(
                "MP-EP-002 only the host can move the playlist on; this device is a guest"
                    .to_string(),
            );
        }
        let playlist = self.load_playlist(&db, playlist_id)?;
        let (party_active, everyone_ready) = {
            let state = self.lock();
            let active = matches!(
                state.room_state,
                RoomState::Playing
                    | RoomState::Paused
                    | RoomState::Pausing
                    | RoomState::Seeking
                    | RoomState::Buffering
                    // After the credits the room is `Ended`; choosing the next
                    // episode from there is the normal way a sitting continues.
                    | RoomState::Ended
            );
            let local_ready = state.local_readiness.player_ready && !state.local_readiness.stalled;
            // M13: "everyone" is the whole roster, not one peer slot. A member
            // that has not reported ready holds the transition, which is what
            // stops an episode change from desynchronising the party.
            let peers_ready = state
                .peers
                .iter()
                .filter(|participant| participant.connected)
                .all(|participant| participant.media_ready);
            // The finished episode has deliberately consumed its buffer;
            // it cannot prove readiness for a different file. A genuine
            // native EOF on this exact current episode authorizes staging
            // the next source, not playback of it. Retirement clears every
            // old vote; host_begin_transition_playback still requires fresh
            // actual readiness on the new identity.
            let stage_after_eof = state.room_state == RoomState::Ended
                && state.player_snapshot.state == "COMPLETED"
                && state.current_episode.as_ref().is_some_and(|cursor| {
                    cursor.playlist_id == playlist_id
                        && current_episode_id == Some(cursor.episode_id.as_str())
                });
            (active, stage_after_eof || (local_ready && peers_ready))
        };

        // M19A: the playlist is the host's authority. A guest that asks for an
        // advance must not move its own cursor and claim the room agreed.
        if !is_host {
            return Err(format!(
                "MP-EP-002 only the host can move the playlist on; this device is a guest ({})",
                crate::social::episodes::SourceVerdict::Missing.code()
            ));
        }

        let transition = crate::social::episodes::plan_transition(
            &playlist,
            current_episode_id,
            party_active,
            everyone_ready,
        );
        if let EpisodeTransition::Advance {
            episode_id,
            ordinal,
            from_episode_id,
            ..
        } = &transition
        {
            let episode = playlist
                .episode(episode_id)
                .ok_or_else(|| crate::social::SocialError::UnknownRecord.to_string())?;
            let identity = episode.source_identity();
            let at_ms = wall_now_ms().max(1);
            let transition_id =
                crate::social::episodes::EpisodeLaunch::mint_id(playlist_id, episode_id, at_ms);
            let owner = {
                let mut state = self.lock();
                state.episode_launch = Some(crate::social::episodes::EpisodeLaunch {
                    transition_id: transition_id.clone(),
                    playlist_id: playlist_id.to_string(),
                    identity: identity.clone(),
                    from_episode_id: from_episode_id.clone(),
                    announced_at_ms: at_ms,
                    phase: crate::social::episodes::LaunchPhase::Announced,
                    refusal: None,
                });
                state.current_episode = Some(EpisodeCursor {
                    playlist_id: playlist_id.to_string(),
                    episode_id: episode_id.clone(),
                    ordinal: *ordinal,
                });
                EpisodeTransitionOwner::current(&state).expect("launch just announced")
            };
            // The old session is over before anything new is announced: no
            // media from the finished episode may leak into the next one.
            if !self.end_session_for_episode_transition(&owner) {
                return Err(EPISODE_OVERTAKEN.into());
            }
            // Host loading may hash/open asynchronously. Publish the
            // announcement only when its exact manifest is served (below),
            // not while the previous file still answers unqualified requests.
            // Nothing is marked watched here: an episode that was only chosen
            // is not an episode that was played. `mark_episode_played` does
            // that once the room is actually playing it.
        }
        Ok(transition)
    }

    /// Guest: apply an advance the host announced, after checking the source.
    ///
    /// Returns the cursor actually in force and the verdict reached. A stale
    /// frame, a missing episode or a different copy behind the same slot is
    /// refused: the room must never follow a different episode than the host,
    /// and it must never claim it is ready for one it cannot play.
    pub fn apply_peer_episode_advance(
        &self,
        playlist_id: &str,
        episode_id: &str,
        ordinal: u32,
        source: Option<&crate::social::episodes::EpisodeSourceIdentity>,
        transition_id: Option<&str>,
    ) -> (
        Option<EpisodeCursor>,
        crate::social::episodes::SourceVerdict,
    ) {
        use crate::social::episodes::{should_apply_advance, verify_source, SourceVerdict};
        let mut state = self.lock();
        if Self::is_host_role(&state) {
            // The host is the authority; it never follows its own echo.
            return (state.current_episode.clone(), SourceVerdict::Stale);
        }
        let current_ordinal = state
            .current_episode
            .as_ref()
            .filter(|cursor| cursor.playlist_id == playlist_id)
            .map(|cursor| cursor.ordinal);
        if !should_apply_advance(current_ordinal, ordinal) {
            return (state.current_episode.clone(), SourceVerdict::Stale);
        }
        let local = state
            .episode_playlists
            .iter()
            .find(|playlist| playlist.playlist_id == playlist_id)
            .and_then(|playlist| playlist.episode(episode_id))
            .cloned();
        let verdict = match source {
            Some(identity) => verify_source(identity, local.as_ref(), current_ordinal),
            // An announcement with no identity can only match on metadata.
            None => match local {
                Some(_) => SourceVerdict::MetadataOnlyMatch,
                None => SourceVerdict::Missing,
            },
        };
        if !verdict.follows() {
            return (state.current_episode.clone(), verdict);
        }
        let transition_id = transition_id.map(str::to_string).unwrap_or_else(|| {
            crate::social::episodes::EpisodeLaunch::mint_id(playlist_id, episode_id, 0)
        });
        state.episode_launch = Some(crate::social::episodes::EpisodeLaunch {
            transition_id,
            playlist_id: playlist_id.to_string(),
            identity: source
                .cloned()
                .or_else(|| local.as_ref().map(|episode| episode.source_identity()))
                .unwrap_or_else(|| crate::social::episodes::EpisodeSourceIdentity {
                    episode_id: episode_id.to_string(),
                    ordinal,
                    title: episode_id.to_string(),
                    source_kind: String::new(),
                    duration_ms: None,
                    fingerprint: None,
                    canonical_media: None,
                }),
            from_episode_id: state
                .current_episode
                .as_ref()
                .filter(|cursor| cursor.playlist_id == playlist_id)
                .map(|cursor| cursor.episode_id.clone()),
            announced_at_ms: wall_now_ms().max(1),
            phase: crate::social::episodes::LaunchPhase::Announced,
            refusal: None,
        });
        state.current_episode = Some(EpisodeCursor {
            playlist_id: playlist_id.to_string(),
            episode_id: episode_id.to_string(),
            ordinal,
        });
        // An older staged fetch loses ownership at acceptance, not only when
        // the newly scheduled async follow happens to run.
        state.guest_media_epoch = state.guest_media_epoch.wrapping_add(1);
        state.rendition_prepare_epoch = state.rendition_prepare_epoch.wrapping_add(1);
        (state.current_episode.clone(), verdict)
    }

    /// The host marks an episode watched once the room is playing it.
    ///
    /// Called from the playback path, never from the moment of selection.
    pub fn mark_episode_played(&self, transition_id: &str) -> bool {
        use crate::social::episodes::LaunchPhase;
        let (playlist_id, episode_id) = {
            let mut state = self.lock();
            let Some(launch) = state.episode_launch.clone() else {
                return false;
            };
            if launch.transition_id != transition_id || launch.phase == LaunchPhase::Playing {
                return false;
            }
            if let Some(current) = state.episode_launch.as_mut() {
                current.phase = LaunchPhase::Playing;
            }
            (launch.playlist_id, launch.identity.episode_id)
        };
        let Ok(db) = self.social_db() else {
            return false;
        };
        let Ok(mut playlist) = self.load_playlist(&db, &playlist_id) else {
            return false;
        };
        let (device_id, _) = self.social_device();
        if playlist
            .mark_watched(&episode_id, &device_id, wall_now_ms().max(1))
            .is_ok()
        {
            let _ = db.upsert_episode_playlist(&playlist);
        }
        // The watched flag is part of the playlist peers hold, so it travels
        // on the same converged frame as every other social edit.
        self.broadcast_social();
        true
    }

    /// The transition in flight, as the screen shows it.
    pub fn episode_launch(&self) -> Option<crate::social::episodes::EpisodeLaunch> {
        self.lock().episode_launch.clone()
    }

    /// The episode the room is on, as the host's authority has it.
    pub fn current_episode(&self) -> Option<EpisodeCursor> {
        self.lock().current_episode.clone()
    }

    /// Tear the old playback session down before anything new is announced.
    ///
    /// Nothing from the finished episode may survive into the next one: the
    /// transfer worker, the player, the track state and every readiness vote
    /// are cleared, so the room cannot start the new episode on the old
    /// buffer or claim readiness it has not earned.
    fn end_session_for_episode_transition(&self, owner: &EpisodeTransitionOwner) -> bool {
        let mut state = self.lock();
        if !owner.owns(&state) {
            return false;
        }
        // The same authenticated room remains alive. First freeze peers
        // while the next source is staged, and stop serving the retired
        // original/rendition immediately. Old requests cannot get a new
        // movie mislabeled as the previous one.
        if Self::is_host_role(&state) {
            if state.room_state == RoomState::Playing {
                let position_ms = state.sync.position_ms;
                Self::send_host_event(
                    &mut state,
                    QuicServerEvent::BufferLow {
                        position_ms,
                        buffer_ahead_ms: 0,
                    },
                );
            }
            let retired_seq = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .coordinator_event_seq;
            state.episode_hold_event_seq = retired_seq;
            if let Some(handle) = state.served_media.as_ref() {
                *handle.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            if let Some(handle) = state.served_rendition.as_ref() {
                *handle.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
        if let Some(task) = state.transfer_task.take() {
            task.abort();
            state.old_transfer_task = Some(task);
        }
        if let Some(task) = state.player_event_task.take() {
            task.abort();
        }
        for task in [
            state.player_render_task.take(),
            state.player_failure_watcher_task.take(),
            state.transfer_stall_watcher_task.take(),
        ]
        .into_iter()
        .flatten()
        {
            task.abort();
        }
        if let Some(range) = state.range_server_handle.take() {
            range.shutdown();
        }
        state.episode_ready_wait = None;
        if let Some(preparing) = state.native_preflight.take() {
            preparing
                .cancel
                .store(true, std::sync::atomic::Ordering::Release);
        }
        state.native_preflight_verified = None;
        let retired_player = state.player.take();
        state.player_tracks = None;
        state.guest_cache = None;
        // The playback runtime holds its own clone of the player it was
        // installed with, and `install_native` refuses a second native install
        // while a backend is attached — so a session that is not detached here
        // keeps issuing commands at the closed player and reports
        // MP-MEDIA-001 as soon as the room resumes. `open_host_source` attaches
        // the new player once it exists.
        state.playback.detach();
        state.media = None;
        state.local_media_path = None;
        state.transfer = None;
        state.buffer = AppSnapshot::default().buffer;
        state.player_snapshot = super::PlayerSnapshot::default();
        state.local_readiness =
            crate::sync::consensus::ParticipantReadiness::not_ready("next episode");
        state.local_participant.media_ready = false;
        state.local_participant.buffer_ahead_ms = 0;
        for peer in state.peers.iter_mut() {
            peer.media_ready = false;
            peer.buffer_ahead_ms = 0;
        }
        state.ready_phase = "idle";
        state.ready_source = None;
        // Keep the transport's Ready sequence monotonic in the same room.
        state.ballots.clear();
        state.operation_votes = Default::default();
        state.guest_media_epoch = state.guest_media_epoch.wrapping_add(1);
        state.rendition_prepare_epoch = state.rendition_prepare_epoch.wrapping_add(1);
        state.guest_source_recovery_required = false;
        state.prepared_rendition = None;
        state.active_rendition_offer = None;
        state.applied_rendition_switches = None;
        state.last_rendition_commit = None;
        state.rendition_commit = None;
        if let Some(switch) = state.rendition_switch.as_ref() {
            *switch.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        state.rendition_benefit_guard = Default::default();
        state.quality_owner.retire_source();
        state.native_metrics = None;
        state.presentation.new_episode();
        state.rendition_offer_id = None;
        state.applied_quality_tier = crate::media::quality::QualityTier::Original;
        state.quality_samples.clear();
        state.last_quality_sample_at = None;
        // The finished media ended the room (`Ended` is terminal), so the new
        // episode opens a fresh session instead of inheriting the old one's
        // state — otherwise the room would stay Ended with a new announcement
        // standing in it.
        state
            .sync_coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .begin_new_session();
        state.room_state = RoomState::ReadyCheck;
        // A new episode starts at the top of its own source. The finished
        // session's position and canonical anchor would otherwise become the
        // next episode's start (MP-098: episode two began at 3000 ms, the end
        // of episode one's three-second clip).
        state.sync.position_ms = 0;
        state.playback_intent_epoch = state.playback_intent_epoch.wrapping_add(1);
        state.pending_operation_id = None;
        state.pending_operation_kind = None;
        state.commit_scheduled_for = None;
        state.last_committed_operation_id = None;
        state.committed_playback = None;
        state.native_host_anchor = None;
        sync_room_snapshot(&mut state);
        drop(state);
        // libmpv can block while releasing the old renderer. The new room
        // and read-only snapshots must remain operable while it settles.
        if let Some(player) = retired_player {
            player.lock().unwrap_or_else(|e| e.into_inner()).close();
        }
        owner.owns(&self.lock())
    }

    /// The host loads the episode it just announced, then opens the room.
    ///
    /// The served file is swapped through the shared handle the QUIC server
    /// reads, so guests fetch the *new* manifest over the connection they
    /// already have instead of reconnecting to a new listener.
    pub async fn host_load_episode_media(
        &self,
        playlist_id: &str,
        episode_id: &str,
    ) -> Result<(), String> {
        self.host_load_owned_episode(playlist_id, episode_id)
            .await
            .map(|_| ())
    }

    pub(crate) async fn host_load_owned_episode(
        &self,
        playlist_id: &str,
        episode_id: &str,
    ) -> Result<EpisodeTransitionOwner, String> {
        self.host_load_episode_with_manifest(playlist_id, episode_id, |path| {
            crate::media::manifest::build_manifest(&path)
                .map_err(|error| format!("MP-EP-017 could not read the episode: {error}"))
        })
        .await
    }

    async fn host_load_episode_with_manifest(
        &self,
        playlist_id: &str,
        episode_id: &str,
        build: impl FnOnce(PathBuf) -> Result<MediaManifest, String> + Send + 'static,
    ) -> Result<EpisodeTransitionOwner, String> {
        let (owner, media_id) = {
            let state = self.lock();
            let launch = state.episode_launch.as_ref().ok_or(EPISODE_OVERTAKEN)?;
            if !Self::is_host_role(&state)
                || launch.playlist_id != playlist_id
                || launch.identity.episode_id != episode_id
            {
                return Err(EPISODE_OVERTAKEN.into());
            }
            let media = state
                .episode_playlists
                .iter()
                .find(|playlist| playlist.playlist_id == playlist_id)
                .and_then(|playlist| playlist.episode(episode_id))
                .and_then(|episode| episode.media_id.clone());
            (
                EpisodeTransitionOwner::current(&state).expect("current launch"),
                media,
            )
        };
        let staged = if let Some(path) = media_id.as_ref() {
            let file = PathBuf::from(path);
            tokio::task::spawn_blocking(move || {
                if !file.is_file() {
                    return Err("MP-EP-004 the episode file is missing on this device".to_string());
                }
                build(file)
            })
            .await
            .unwrap_or_else(|_| Err("MP-EP-017 the episode could not be prepared".into()))
        } else {
            Err(
                "MP-EP-004 this episode has no source on this device; add the file and try again"
                    .into(),
            )
        };
        {
            let mut state = self.lock();
            if !owner.owns(&state) || !Self::is_host_role(&state) {
                return Err(EPISODE_OVERTAKEN.into());
            }
            let current_media = state
                .episode_playlists
                .iter()
                .find(|playlist| playlist.playlist_id == playlist_id)
                .and_then(|playlist| playlist.episode(episode_id))
                .and_then(|episode| episode.media_id.as_deref());
            if current_media != media_id.as_deref() {
                return Err(EPISODE_OVERTAKEN.into());
            }
            if state.episode_launch.as_ref().is_some_and(|launch| {
                matches!(
                    launch.phase,
                    crate::social::episodes::LaunchPhase::Loading
                        | crate::social::episodes::LaunchPhase::Playing
                )
            }) && state.media.is_some()
                && state.player.is_some()
            {
                return Ok(owner);
            }
            let manifest = match staged {
                Ok(manifest) => manifest,
                Err(error) => {
                    Self::set_episode_refusal(&mut state, &error);
                    return Err(error);
                }
            };
            let path = media_id.expect("a successful manifest has a source");
            // The raw native surface is still protected by state ownership
            // during the short publication section. A file is not served or
            // made ready if its player failed to open.
            if let Err(error) = Self::open_host_source(&mut state, &PathBuf::from(&path), 0) {
                state.local_participant.media_ready = false;
                let message = Self::media_load_error_message(&error);
                Self::set_player_diagnostic_error(&mut state, message.clone());
                Self::set_episode_refusal(&mut state, &message);
                return Err(message);
            }
            if let Some(handle) = state.served_media.clone() {
                *handle.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.clone());
            }
            state.local_media_path = Some(path);
            let binding = crate::social::episodes::EpisodeMediaBinding::from_manifest(&manifest);
            state.media = Some(manifest);
            let event = state.episode_launch.as_mut().map(|launch| {
                launch.phase = crate::social::episodes::LaunchPhase::Loading;
                launch.identity.canonical_media = Some(binding);
                QuicServerEvent::EpisodeAdvance {
                    playlist_id: launch.playlist_id.clone(),
                    episode_id: launch.identity.episode_id.clone(),
                    ordinal: launch.identity.ordinal,
                    from_episode_id: launch.from_episode_id.clone(),
                    source: Some(launch.identity.clone()),
                    transition_id: Some(launch.transition_id.clone()),
                }
            });
            if let Some(event) = event {
                // The exact manifest and live player have committed before
                // announcing the new source. Guest requests are named.
                Self::send_host_event(&mut state, event);
            }
            sync_room_snapshot(&mut state);
        }
        self.spawn_player_event_loop();
        // Retirement cancelled both workers. The new source needs its own
        // render worker even when Cinema retained the same native view.
        self.spawn_player_render_loop();
        self.spawn_player_failure_watcher();
        Ok(owner)
    }

    /// Host: the episode that was playing ended, so the playlist moves on.
    ///
    /// This is the same host-authorized transition a manual advance takes —
    /// announce, retire the old session, load, readiness, play — reached from
    /// the room's own end of media instead of a button. A guest never gets
    /// here: it does not run the host's end-of-media decision, and
    /// `advance_episode` refuses it anyway. One finished episode advances the
    /// playlist exactly once, because the room has already left `Ended` and the
    /// cursor has moved before a second completion can be seen.
    pub async fn advance_episode_after_end_of_media(
        &self,
        playlist_id: &str,
        episode_id: &str,
    ) -> Option<crate::social::episodes::EpisodeTransition> {
        let cancel_revision = {
            let state = self.lock();
            let on_the_finished_episode = state.room_state == RoomState::Ended
                && state.current_episode.as_ref().is_some_and(|cursor| {
                    cursor.playlist_id == playlist_id && cursor.episode_id == episode_id
                });
            if !Self::is_host_role(&state) || !on_the_finished_episode {
                return None;
            }
            state.episode_cancel_revision
        };
        let transition = self.advance_episode(playlist_id, Some(episode_id)).ok()?;
        if let crate::social::episodes::EpisodeTransition::Advance {
            episode_id: next, ..
        } = &transition
        {
            let next = next.clone();
            if let Ok(owner) = self.host_load_owned_episode(playlist_id, &next).await {
                if let Some((scope, marker)) =
                    self.claim_episode_ready_wait(&owner, cancel_revision)
                {
                    self.wait_owned_episode_ready_and_play(&owner, scope, marker)
                        .await;
                }
            }
        }
        Some(transition)
    }

    /// The manual IPC route and natural EOF both use the same bounded
    /// owner-scoped readiness wait, not a speculative Play while the new
    /// native decoder or a guest is still loading.
    pub(crate) async fn start_owned_episode_playback(
        &self,
        playlist_id: &str,
        episode_id: &str,
    ) -> Result<(), String> {
        let cancel_revision = self.lock().episode_cancel_revision;
        let owner = self
            .host_load_owned_episode(playlist_id, episode_id)
            .await?;
        if let Some((scope, marker)) = self.claim_episode_ready_wait(&owner, cancel_revision) {
            let runtime = self.clone();
            super::spawn_on_runtime(async move {
                runtime
                    .wait_owned_episode_ready_and_play(&owner, scope, marker)
                    .await;
            });
        }
        Ok(())
    }

    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub async fn start_owned_episode_playback_for_test(
        &self,
        playlist_id: &str,
        episode_id: &str,
    ) -> Result<(), String> {
        self.start_owned_episode_playback(playlist_id, episode_id)
            .await
    }

    // Claim before spawning, so Back between returning the manual IPC
    // response and the worker first running cannot resurrect its old intent.
    fn claim_episode_ready_wait(
        &self,
        owner: &EpisodeTransitionOwner,
        cancel_revision: u64,
    ) -> Option<(super::PlaybackIntentScope, (String, u64))> {
        let mut state = self.lock();
        if !owner.owns(&state)
            || !Self::is_host_role(&state)
            || state.episode_cancel_revision != cancel_revision
        {
            return None;
        }
        let marker = (owner.transition_id.clone(), state.playback_intent_epoch);
        if state.episode_ready_wait.as_ref() == Some(&marker) {
            return None;
        }
        state.episode_ready_wait = Some(marker.clone());
        Some((super::PlaybackIntentScope::capture(&state), marker))
    }

    async fn wait_owned_episode_ready_and_play(
        &self,
        owner: &EpisodeTransitionOwner,
        scope: super::PlaybackIntentScope,
        marker: (String, u64),
    ) {
        let current = |state: &AppRuntimeState| {
            owner.owns(state)
                && scope.owns(state)
                && state.episode_ready_wait.as_ref() == Some(&marker)
                && Self::is_host_role(state)
                && state.episode_launch.as_ref().is_some_and(|launch| {
                    launch.phase == crate::social::episodes::LaunchPhase::Loading
                })
        };
        // Explicit source transition is a Ready intent. The native proof may
        // complete asynchronously and call the same set_ready_if again.
        self.set_ready_if(|s| current(s));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
        loop {
            let ready = {
                let mut state = self.lock();
                if !current(&state) || state.pending_operation_id.is_some() {
                    break;
                }
                if state.native_preflight.is_none()
                    && !Self::local_media_genuinely_ready(&state)
                    && state.ready_phase == "waitingForMedia"
                    && state.error.is_some()
                {
                    Self::set_episode_refusal(
                        &mut state,
                        "MP-EP-019 the new episode did not open on the host; the room stays put",
                    );
                    break;
                }
                let observed = Self::readiness_evidence(&state);
                state.local_readiness = observed;
                let _ = Self::group_readiness_blockers(&mut state);
                let mut coordinator = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                coordinator.host_ready(observed);
                coordinator.update_readiness_consensus(READY_MINIMUM_BUFFER_MS);
                Self::current_ready_phase(&state) == "accepted"
                    && coordinator.all_ready(READY_MINIMUM_BUFFER_MS)
            };
            if ready {
                let snapshot = self.host_play_if(None, |s| current(s));
                if snapshot
                    .sync
                    .pending_operation
                    .as_ref()
                    .is_some_and(|operation| operation.kind == "PLAY")
                    || snapshot.room.state == "PLAYING"
                {
                    break;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let snapshot = {
            let mut state = self.lock();
            if state.episode_ready_wait.as_ref() != Some(&marker) {
                return;
            }
            state.episode_ready_wait = None;
            snapshot_from_state(&state)
        };
        self.inner.emit(snapshot);
    }

    /// Guest side: validate, tear down, load the host's new source, report ready.
    ///
    /// Every step is the one the room already uses — `guest_prepare_media`
    /// aborts the old worker, closes the old player, fetches the manifest the
    /// host now serves and opens it — so an episode change is the same path as
    /// joining, not a second implementation of it.
    pub(super) async fn follow_host_episode_transition_for(&self, owner: EpisodeTransitionOwner) {
        let binding = {
            let state = self.lock();
            if !owner.owns(&state) {
                return;
            }
            state
                .episode_launch
                .as_ref()
                .and_then(|launch| launch.identity.canonical_media.clone())
        };
        if !self.end_session_for_episode_transition(&owner) {
            return;
        }
        let result = async {
            let binding = binding.ok_or(
                "The host did not announce an exact episode source. Update both devices before following this transition."
            )?;
            if !crate::media::manifest::is_safe_media_id(&binding.media_id) {
                return Err("The announced episode media identity is invalid.".to_string());
            }
            let (claim, client) = {
                let mut state = self.lock();
                if !owner.owns(&state) {
                    return Err(EPISODE_OVERTAKEN.to_string());
                }
                let claim = super::guest_media_tx::GuestMediaClaim::begin(&mut state, false);
                let client = claim.origin.client.clone().ok_or("The host is disconnected.")?;
                (claim, client)
            };
            let manifest = tokio::time::timeout(
                std::time::Duration::from_secs(12),
                client.fetch_local_media_manifest_for(Some(&binding.media_id)),
            ).await
                .map_err(|_| "The exact episode manifest did not arrive.".to_string())?
                .map_err(|e| e.to_string())?;
            if !binding.matches(&manifest) {
                return Err("The host's served episode does not match its announced manifest.".into());
            }
            self.guest_prepare_media_claimed(claim, true, 0, Some(manifest), None).await
        }.await;
        match result {
            Ok(_) => {
                // Readiness comes from the current loaded player, not a
                // sticky error or a result from a superseded transition.
                self.set_ready_if(|state| owner.owns(state));
                let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
                loop {
                    let waiting = {
                        let state = self.lock();
                        owner.owns(&state)
                            && !state.local_participant.media_ready
                            && state.error.is_none()
                            && (state.native_preflight.is_some()
                                || Self::native_preflight_satisfied(&state))
                    };
                    if !waiting || tokio::time::Instant::now() >= deadline {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                let mut state = self.lock();
                if owner.owns(&state) && !state.local_participant.media_ready {
                    let detail = state
                        .player_snapshot
                        .error_message
                        .clone()
                        .unwrap_or_else(|| "no live player".to_string());
                    Self::set_episode_refusal(&mut state, &format!(
                        "MP-EP-018 the new episode did not load on this device; the room holds ({detail})"
                    ));
                }
            }
            Err(error) => {
                let mut state = self.lock();
                if owner.owns(&state) {
                    Self::set_episode_refusal(
                        &mut state,
                        &format!("MP-EP-018 the new episode did not load on this device: {error}"),
                    );
                }
            }
        }
    }

    /// Host: after its own load, collect readiness and start playback.
    #[cfg(test)]
    pub(crate) fn host_begin_transition_playback(&self) -> Option<AppSnapshot> {
        let owner = EpisodeTransitionOwner::current(&self.lock())?;
        self.host_begin_transition_playback_for(&owner)
    }

    #[cfg(test)]
    pub(crate) fn host_begin_transition_playback_for(
        &self,
        owner: &EpisodeTransitionOwner,
    ) -> Option<AppSnapshot> {
        let current = |state: &AppRuntimeState| {
            owner.owns(state)
                && Self::is_host_role(state)
                && state.episode_launch.as_ref().is_some_and(|launch| {
                    launch.phase == crate::social::episodes::LaunchPhase::Loading
                })
        };
        let ready = self.set_ready_if(current);
        {
            let mut state = self.lock();
            if !current(&state) {
                return None;
            }
            if !Self::local_media_genuinely_ready(&state) {
                Self::set_episode_refusal(
                    &mut state,
                    "MP-EP-019 the new episode did not open on the host; the room stays put",
                );
                return Some(ready);
            }
        }
        // The existing coordinator starts only the source that just loaded.
        Some(self.host_play_if(None, current))
    }

    /// Guest: record why an announced episode was not followed.
    pub(crate) fn record_episode_verdict(&self, verdict: crate::social::episodes::SourceVerdict) {
        if verdict.follows() {
            return;
        }
        let mut state = self.lock();
        // Reception can overlap the next legitimate launch (or echo back
        // into the host). An older frame is not a refusal of that launch.
        if Self::is_host_role(&state)
            || (matches!(verdict, crate::social::episodes::SourceVerdict::Stale)
                && state.episode_launch.is_some())
        {
            return;
        }
        state.error = Some(format!("{}: {}", verdict.code(), verdict.message()));
        if let Some(launch) = state.episode_launch.as_mut() {
            launch.phase = crate::social::episodes::LaunchPhase::Refused;
            launch.refusal = Some(verdict.message().to_string());
        }
        sync_room_snapshot(&mut state);
    }

    fn set_episode_refusal(state: &mut AppRuntimeState, message: &str) {
        if let Some(launch) = state.episode_launch.as_mut() {
            launch.phase = crate::social::episodes::LaunchPhase::Refused;
            launch.refusal = Some(message.to_string());
        }
        state.error = Some(message.to_string());
        sync_room_snapshot(state);
    }

    // ── Peer sync ──────────────────────────────────────────────────────────

    /// The frame this device is allowed to send right now.
    ///
    /// Only this device's own records may leave it (`prepare_for_sharing` takes
    /// the owner), and storage is the source of truth — the in-memory mirror also
    /// holds rows merged from peers. A storage read that fails shares nothing
    /// rather than the mirror: a sharing switch is not consent to pass on
    /// somebody else's records.
    pub fn social_snapshot_for_peers(&self) -> SocialSnapshot {
        let (owner, display_name) = {
            let state = self.lock();
            (
                state.local_participant.id.clone(),
                state.local_participant.display_name.clone(),
            )
        };
        let Ok(db) = self.social_db() else {
            return SocialSnapshot::default();
        };
        db.capture_social_for_sharing(&owner, &display_name, wall_now_ms())
            .unwrap_or_default()
            .fitted(crate::social::MAX_SOCIAL_FRAME_BYTES)
    }

    /// Merge a peer's frame into storage as one transaction.
    ///
    /// A failed read is not an empty collection and a failed write is not a
    /// merge: both come back as `Err`, and the caller must neither mirror nor
    /// broadcast rows it did not persist. The four collections land together or
    /// not at all, so a crash between them cannot leave recommendations from one
    /// merge beside history from another.
    pub(crate) fn merge_social_into_storage(
        db: &crate::storage::sqlite::MoviePartyDb,
        incoming: &SocialSnapshot,
        local_owner: &str,
    ) -> Result<MergedSocial, String> {
        let mut recommendations = db
            .list_recommendations()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        let mut history = db
            .list_watch_history_with_tombstones()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        let mut stats_rows = db
            .list_viewing_stats()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        let mut playlists = db
            .list_episode_playlists_with_tombstones()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;

        let mut report = MergeReport::default();
        report.absorb(crate::social::recommend::merge_into(
            &mut recommendations,
            &incoming.recommendations,
        ));
        // History and stats are written by their own device. A peer's cached
        // copy of our rows is not a recovery source after a deliberate clear.
        let peer_history: Vec<_> = incoming
            .history
            .iter()
            .filter(|entry| entry.device_id != local_owner)
            .cloned()
            .collect();
        let peer_stats: Vec<_> = incoming
            .stats
            .iter()
            .filter(|row| row.device_id != local_owner)
            .cloned()
            .collect();
        report.absorb(history::merge_into(&mut history, &peer_history));
        report.absorb(stats::merge_into(&mut stats_rows, &peer_stats));
        report.absorb(crate::social::episodes::merge_into(
            &mut playlists,
            &incoming.playlists,
        ));

        db.replace_social_state(&recommendations, &history, &stats_rows, &playlists)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        Ok(MergedSocial {
            report,
            recommendations,
            history,
            stats: stats_rows,
            playlists,
        })
    }

    /// Merge a peer's frame, persist the converged state and return the report.
    pub fn merge_peer_social(&self, incoming: &SocialSnapshot) -> Result<MergeReport, String> {
        let _history = self.inner.social_history_guard();
        let db = self.social_db()?;
        let (owner, _) = self.social_device();
        let merged = Self::merge_social_into_storage(&db, incoming, &owner)?;
        self.broadcast_social();
        self.rebuild_social_in_history_gate(&db)?;
        Ok(merged.report)
    }

    /// Push the local frame to the host (guest) or to every guest (host).
    ///
    /// A guest owns no downstream listeners: `send_host_event` feeds the
    /// host's own broadcast channel, which a guest never has. Mirroring the
    /// watchlist path (`broadcast_watchlist`) means a guest's edit travels up
    /// the authenticated client→host request channel, and the host fans the
    /// converged result out from there.
    pub fn broadcast_social(&self) {
        let snapshot = self.social_snapshot_for_peers();
        let client = { self.lock().client.clone() };
        match client {
            Some(client) => {
                tokio::spawn(async move {
                    let _ = client.send_social_sync(snapshot).await;
                });
            }
            None => {
                let mut state = self.lock();
                Self::send_host_event(&mut state, QuicServerEvent::SocialSync { snapshot });
            }
        }
    }

    /// Called when a room connection comes up: merge what the peer already has
    /// (offline edits made before connecting) and send ours back.
    pub fn push_local_social_to_host(&self) {
        let origin = super::guest_media_tx::RoomSource::capture(&self.lock());
        // Bring the mirror up to date first: a device that never opened the
        // Discover screen still shares what it recorded offline.
        if let Ok(db) = self.social_db() {
            let _ = self.rebuild_social(&db);
        }
        let _events = self.inner.room_event_guard();
        if !origin.owns(&self.lock()) {
            return;
        }
        let snapshot = self.social_snapshot_for_peers();
        let client = { self.lock().client.clone() };
        match client {
            Some(client) => {
                tokio::spawn(async move {
                    let _ = client.send_social_sync(snapshot).await;
                });
            }
            None => self.broadcast_social(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_social_view_is_empty_without_any_state() {
        let view = SocialView::default();
        assert!(view.recommendations.is_empty());
        assert!(view.history.is_empty());
        assert_eq!(view.totals.minutes_watched, 0);
        assert_eq!(view.share_policy, SharePolicy::default());
        assert!(view.current_episode.is_none());
    }

    fn bounded(then: impl FnOnce() + Send + 'static) {
        let (done, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(then));
            let _ = done.send(result);
        });
        let result = receive
            .recv_timeout(Duration::from_secs(5))
            .expect("synthetic local operation must return without a lock stall");
        worker.join().expect("test worker panicked outside fixture");
        if let Err(error) = result {
            std::panic::resume_unwind(error);
        }
    }

    fn local_history_fixture(
        runtime: &AppRuntime,
    ) -> (
        Arc<MoviePartyDb>,
        tokio::sync::broadcast::Receiver<crate::network::quic::EventEnvelope>,
    ) {
        let db = Arc::new(MoviePartyDb::open_in_memory().expect("synthetic database"));
        let policy = SharePolicy {
            share_history: true,
            share_stats: true,
        };
        db.save_social_share_policy(policy).expect("fixture policy");
        let (device_id, _) = runtime.social_device();
        let now = wall_now_ms().max(2);
        let row = WatchHistoryEntry::new(
            WatchHistoryInput {
                title: "Synthetic local movie".into(),
                year: None,
                tmdb_id: None,
                provider: None,
                source_kind: "localFile".into(),
                media_id: None,
                party_id: None,
                started_at_ms: now - 1,
                watched_ms: 120_000,
                duration_ms: Some(150_000),
            },
            &device_id,
            now,
        )
        .expect("fixture row");
        db.upsert_watch_history(&row).expect("fixture history");
        let (send, receive) = tokio::sync::broadcast::channel(4);
        {
            let mut state = runtime.lock();
            state.db = Some(db.clone());
            state.host_event_tx = Some(Arc::new(send));
        }
        (db, receive)
    }

    #[test]
    fn m41_local_social_view_without_storage_returns_last_mirror() {
        bounded(|| {
            let runtime = AppRuntime::new();
            let id = runtime.inner.identity().device_id;
            let mut local = stats::compute_local(&[], &id, "Synthetic local", 2);
            local.titles_watched = 3;
            let peer = stats::compute_local(&[], "synthetic-peer", "Synthetic peer", 2);
            {
                let mut state = runtime.lock();
                assert!(state.db.is_none());
                state.share_policy.share_history = true;
                state.viewing_stats = vec![peer.clone(), local.clone()];
            }
            let view = runtime.get_social_view();
            assert_eq!(view.local_stats, Some(local));
            assert_eq!(view.peer_stats, vec![peer]);
            assert!(view.share_policy.share_history);
            assert!(!view.share_policy.share_stats);
        });
    }

    #[test]
    fn m41_local_social_clear_success_keeps_stats_choice() {
        bounded(|| {
            let runtime = AppRuntime::new();
            let (db, mut events) = local_history_fixture(&runtime);
            let view = runtime.clear_watch_history().expect("clear succeeds");
            assert!(db.list_watch_history().unwrap().is_empty());
            assert!(view.history.is_empty());
            assert_eq!(view.local_stats.unwrap().titles_watched, 0);
            assert_eq!(
                db.social_share_policy().unwrap(),
                SharePolicy {
                    share_history: false,
                    share_stats: true,
                }
            );
            assert_eq!(view.share_policy, db.social_share_policy().unwrap());
            assert!(matches!(
                events.try_recv().expect("existing local notification").event,
                QuicServerEvent::SocialSync { snapshot } if snapshot.history.is_empty()
            ));
            assert!(matches!(
                events.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ));
        });
    }

    #[test]
    fn m41_local_social_clear_rebuild_error_preserves_durable_clear_without_notification() {
        bounded(|| {
            use crate::social::search::SearchKind;
            let runtime = AppRuntime::new();
            let (db, mut events) = local_history_fixture(&runtime);
            assert_eq!(runtime.get_social_view().history.len(), 1);
            assert_eq!(db.search_social("Synthetic", &[SearchKind::History], 10).unwrap().len(), 1);
            db.remove_social_recommendations_table_for_test();
            let error = runtime.clear_watch_history().expect_err("refresh error");
            assert!(error.starts_with("MP-STORE-001 "), "{error}");
            assert!(error.contains("social_recommendations"), "{error}");
            assert!(db.list_watch_history().unwrap().is_empty());
            assert_eq!(
                db.social_share_policy().unwrap(),
                SharePolicy {
                    share_history: false,
                    share_stats: true,
                }
            );
            assert!(db.search_social("Synthetic", &[SearchKind::History], 10).unwrap().is_empty());
            let fallback = runtime.get_social_view();
            assert!(fallback.history.is_empty());
            assert_eq!(fallback.local_stats.unwrap().titles_watched, 0);
            assert!(!fallback.share_policy.share_history);
            assert!(fallback.share_policy.share_stats);
            assert!(matches!(
                events.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ));
        });
    }

    #[test]
    fn m41_local_social_clear_rollback_leaves_prior_mirror_and_no_notification() {
        bounded(|| {
            use crate::social::search::SearchKind;
            let runtime = AppRuntime::new();
            let (db, mut events) = local_history_fixture(&runtime);
            let before = runtime.get_social_view();
            assert_eq!(before.history.len(), 1);
            assert_eq!(before.local_stats.as_ref().unwrap().titles_watched, 1);
            db.fail_social_clear_write_for_test();
            let error = runtime.clear_watch_history().expect_err("late fixture fault");
            assert!(error.contains("owned fixture late rollback"), "{error}");
            assert_eq!(db.list_watch_history().unwrap(), before.history);
            assert_eq!(db.social_share_policy().unwrap(), before.share_policy);
            assert_eq!(db.search_social("Synthetic", &[SearchKind::History], 10).unwrap().len(), 1);
            let fallback = runtime.social_mirror();
            assert_eq!(fallback.history, before.history);
            assert_eq!(fallback.local_stats, before.local_stats);
            assert_eq!(fallback.share_policy, before.share_policy);
            assert!(matches!(
                events.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ));
        });
    }

    #[test]
    fn m41_local_social_capture_reads_durable_consent_and_current_stats() {
        bounded(|| {
            let runtime = AppRuntime::new();
            let (db, mut events) = local_history_fixture(&runtime);
            // Fresh durable opt-in must not depend on opening Discover.
            assert_eq!(runtime.lock().share_policy, SharePolicy::default());
            let current = runtime.social_snapshot_for_peers();
            let owner = runtime.inner.identity().device_id;
            assert_eq!(current.history.len(), 1);
            assert_eq!(current.history[0].device_id, owner);
            assert_eq!(current.stats.len(), 1);
            assert_eq!(current.stats[0].titles_watched, 1);
            let off = SharePolicy::default();
            runtime.lock().share_policy = db.social_share_policy().unwrap();
            runtime.set_social_share_policy(off).unwrap();
            let notice = events.try_recv().unwrap().event;
            assert!(matches!(
                notice,
                QuicServerEvent::SocialSync { snapshot }
                    if snapshot.history.is_empty() && snapshot.stats.is_empty()
            ));
            // Even an outdated display mirror cannot authorize another capture.
            runtime.lock().share_policy = SharePolicy { share_history: true, share_stats: true };
            let current = runtime.social_snapshot_for_peers();
            assert!(current.history.is_empty());
            assert!(current.stats.is_empty());
            assert_eq!(db.social_share_policy().unwrap(), off);
        });
    }

    #[test]
    fn m41_local_social_reflected_owner_history_and_stats_do_not_restore_clear() {
        bounded(|| {
            let runtime = AppRuntime::new();
            let (db, _events) = local_history_fixture(&runtime);
            let prior = db.list_watch_history().unwrap().remove(0);
            let owner = prior.device_id.clone();
            let mut reflected_stats = stats::compute_local(
                std::slice::from_ref(&prior),
                &owner,
                "Synthetic owner",
                wall_now_ms().saturating_add(100),
            );
            reflected_stats.titles_watched = 7;
            let mut peer = prior.clone();
            peer.history_id = "synthetic-peer-history".into();
            peer.device_id = "synthetic-peer".into();
            peer.updated_by_device_id = peer.device_id.clone();
            peer.title = "Synthetic peer title".into();
            let peer_stats = stats::compute_local(
                std::slice::from_ref(&peer), &peer.device_id, "Synthetic peer", wall_now_ms()
            );
            runtime.clear_watch_history().unwrap();
            runtime.merge_peer_social(&SocialSnapshot {
                history: vec![prior, peer.clone()],
                stats: vec![reflected_stats, peer_stats.clone()],
                ..Default::default()
            }).unwrap();
            assert_eq!(db.list_watch_history().unwrap(), vec![peer]);
            let stats = db.list_viewing_stats().unwrap();
            assert_eq!(stats.iter().find(|row| row.device_id == owner).unwrap().titles_watched, 0);
            assert!(stats.contains(&peer_stats));
            let outgoing = runtime.social_snapshot_for_peers();
            assert!(outgoing.history.is_empty());
            assert_eq!(outgoing.stats.len(), 1);
            assert_eq!(outgoing.stats[0].device_id, owner);
            assert_eq!(outgoing.stats[0].titles_watched, 0);
        });
    }

    #[test]
    fn m41_local_history_conflicting_owner_cannot_replace_persisted_row() {
        bounded(|| {
            let runtime = AppRuntime::new();
            let (db, _events) = local_history_fixture(&runtime);
            let mine = db.list_watch_history().unwrap().remove(0);
            let mut conflict = mine.clone();
            conflict.title = "Synthetic conflicting row".into();
            conflict.device_id = "synthetic-peer".into();
            conflict.updated_by_device_id = conflict.device_id.clone();
            conflict.updated_at_ms = conflict.updated_at_ms.saturating_add(100);
            let mut independent = conflict.clone();
            independent.history_id = "synthetic-unrelated-guest-row".into();
            independent.title = "Synthetic independent peer".into();
            let mut frame = SocialSnapshot {
                history: vec![conflict, independent.clone()],
                ..Default::default()
            };
            assert!(!frame.retain_owned_by("synthetic-peer"));
            let report = runtime.merge_peer_social(&frame).unwrap();
            let rows = db.list_watch_history().unwrap();
            assert!(rows.contains(&mine), "M41_PERSISTED_DISPUTED_OWNER_OVERWRITE");
            assert!(rows.contains(&independent));
            assert_eq!(rows.len(), 2);
            assert_eq!((report.accepted, report.changed, report.rejected), (1, 1, 1));
            let mut newer = independent.clone();
            newer.updated_at_ms = newer.updated_at_ms.saturating_add(100);
            newer.title = "Synthetic peer newer".into();
            let report = runtime
                .merge_peer_social(&SocialSnapshot {
                    history: vec![newer.clone()],
                    ..Default::default()
                })
                .unwrap();
            let rows = db.list_watch_history().unwrap();
            assert!(rows.contains(&mine));
            assert!(rows.contains(&newer));
            assert_eq!(report.changed, 1);
        });
    }

    #[derive(Clone, Copy)]
    enum RecommendationMutation {
        Add,
        Vote,
        Remove,
    }

    fn recommendation_input(title: &str) -> RecommendationInput {
        RecommendationInput {
            title: title.into(),
            year: None,
            tmdb_id: None,
            source_kind: "localFile".into(),
            media_id: None,
            note: None,
        }
    }

    fn recommendation_write_during_older_replacement(case: RecommendationMutation) {
        bounded(move || {
            use crate::social::search::SearchKind;
            let runtime = AppRuntime::new();
            let (db, mut events) = local_history_fixture(&runtime);
            let (owner, name) = runtime.social_device();
            let now = wall_now_ms().max(2);
            let target = Recommendation::new(
                recommendation_input("Synthetic target"),
                &owner,
                &name,
                now,
            )
            .unwrap();
            let unrelated = Recommendation::new(
                recommendation_input("Synthetic unrelated"),
                "synthetic-peer",
                "Synthetic peer",
                now,
            )
            .unwrap();
            db.upsert_recommendation(&unrelated).unwrap();
            if !matches!(case, RecommendationMutation::Add) {
                db.upsert_recommendation(&target).unwrap();
            }
            let prior_history = db.list_watch_history().unwrap();
            let prior_policy = db.social_share_policy().unwrap();
            let prior_stats = db.list_viewing_stats().unwrap();
            let target_id = target.recommendation_id.clone();

            let effect = |rows: &[Recommendation]| {
                let Some(row) = rows.iter().find(|row| row.title == "Synthetic target") else {
                    return false;
                };
                match case {
                    RecommendationMutation::Add => !row.deleted,
                    RecommendationMutation::Vote => row.vote_by(&owner) == 1,
                    RecommendationMutation::Remove => row.deleted,
                }
            };
            // Model the actual older rebuild's read/replace interval, under
            // its exact production local ordering gate, with real SQLite.
            let gate = runtime.inner.social_history_guard();
            let stale = db.list_recommendations().unwrap();
            let (started, started_rx) = std::sync::mpsc::channel();
            let worker = {
                let runtime = runtime.clone();
                std::thread::spawn(move || {
                    started.send(()).unwrap();
                    match case {
                        RecommendationMutation::Add => {
                            runtime.add_recommendation(recommendation_input("Synthetic target"))
                        }
                        RecommendationMutation::Vote => runtime.vote_recommendation(&target_id, 1),
                        RecommendationMutation::Remove => runtime.remove_recommendation(&target_id),
                    }
                })
            };
            started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_millis(750);
            let crossed = loop {
                if effect(&db.list_recommendations().unwrap()) {
                    break true;
                }
                if std::time::Instant::now() >= deadline {
                    break false;
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            // The actual method used by the earlier rebuild after its read.
            db.replace_recommendations(&stale).unwrap();
            drop(gate);
            let view = worker.join().unwrap().unwrap();
            let rows = db.list_recommendations().unwrap();
            let final_effect = effect(&rows);
            let marker = match case {
                RecommendationMutation::Add => "M41_RECOMMENDATION_ADD_LOST",
                RecommendationMutation::Vote => "M41_RECOMMENDATION_VOTE_LOST",
                RecommendationMutation::Remove => "M41_RECOMMENDATION_REMOVE_LOST",
            };
            eprintln!("{marker}: crossed={crossed} final={final_effect}");
            assert!(!crossed && final_effect, "{marker}");
            assert!(rows.contains(&unrelated));
            assert_eq!(db.list_watch_history().unwrap(), prior_history);
            assert_eq!(db.social_share_policy().unwrap(), prior_policy);
            // The existing rebuild may populate local derived stats; peer rows
            // (if any) must stay and the independent stats preference remains.
            assert!(prior_stats.iter().all(|old| {
                old.device_id == owner || db.list_viewing_stats().unwrap().contains(old)
            }));
            let visible = !matches!(case, RecommendationMutation::Remove);
            assert_eq!(
                view.recommendations.iter().any(|row| row.title == "Synthetic target"),
                visible,
            );
            let results = db.search_social("target", &[SearchKind::Recommendation], 10).unwrap();
            assert_eq!(!results.is_empty(), visible);
            assert!(matches!(
                events.try_recv().unwrap().event,
                QuicServerEvent::SocialSync { .. }
            ));
            assert!(matches!(
                events.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ));
        });
    }

    #[test]
    fn m41_recommendation_add_survives_older_replacement() {
        recommendation_write_during_older_replacement(RecommendationMutation::Add);
    }

    #[test]
    fn m41_recommendation_vote_survives_older_replacement() {
        recommendation_write_during_older_replacement(RecommendationMutation::Vote);
    }

    #[test]
    fn m41_recommendation_remove_survives_older_replacement() {
        recommendation_write_during_older_replacement(RecommendationMutation::Remove);
    }

    #[test]
    fn m41_local_social_clear_waits_for_older_rebuild_and_leaves_index_empty() {
        bounded(|| {
            use crate::social::search::SearchKind;
            let runtime = AppRuntime::new();
            let (db, _events) = local_history_fixture(&runtime);
            let (done, receive) = std::sync::mpsc::channel();
            let (older, later) = db.hold_social_connection_for_test(|| {
                let older = {
                    let runtime = runtime.clone();
                    std::thread::spawn(move || runtime.get_social_view())
                };
                // The earlier rebuild must own the local ordering gate while
                // waiting for the exact synthetic SQLite connection.
                let deadline = std::time::Instant::now() + Duration::from_secs(1);
                loop {
                    match runtime.inner.social_history_gate.try_lock() {
                        Err(std::sync::TryLockError::WouldBlock) => break,
                        Err(std::sync::TryLockError::Poisoned(_)) => panic!("unexpected gate poison"),
                        Ok(guard) => drop(guard),
                    }
                    assert!(std::time::Instant::now() < deadline, "rebuild did not acquire gate");
                    std::thread::sleep(Duration::from_millis(1));
                }
                let (started, started_rx) = std::sync::mpsc::channel();
                let later = {
                    let runtime = runtime.clone();
                    std::thread::spawn(move || {
                        started.send(()).unwrap();
                        done.send(runtime.clear_watch_history()).unwrap();
                    })
                };
                started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
                assert!(
                    matches!(receive.recv_timeout(Duration::from_millis(35)),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout)),
                    "clear must wait while the earlier rebuild owns the gate"
                );
                (older, later)
            });
            assert_eq!(older.join().unwrap().history.len(), 1);
            receive.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
            later.join().unwrap();
            assert!(db.list_watch_history().unwrap().is_empty());
            assert!(!db.social_share_policy().unwrap().share_history);
            assert!(db.search_social("Synthetic", &[SearchKind::History], 10).unwrap().is_empty());
            assert!(runtime.get_social_view().history.is_empty());
        });
    }
}

#[cfg(test)]
mod a1_lifecycle_closeout {
    use super::super::m33a_regressions::Scratch;
    use super::*;
    use crate::media::player::{LocalPlayer, PlayerError, PlayerSnapshot as LibPlayerSnapshot};
    use std::{
        path::Path,
        sync::{
            atomic::{AtomicBool, Ordering},
            Mutex,
        },
        time::Duration,
    };

    fn fixture(runtime: &AppRuntime, path: &Path) -> (String, String) {
        let playlist = EpisodePlaylist::new(
            "Synthetic episodes",
            vec![crate::social::episodes::EpisodeInput {
                title: "Fixture".into(),
                source_kind: "localFile".into(),
                media_id: Some(path.display().to_string()),
                duration_ms: Some(3_000),
            }],
            "fixture-device",
            1,
        )
        .unwrap();
        let playlist_id = playlist.playlist_id.clone();
        let item = &playlist.items[0];
        let episode = item.episode_id.clone();
        let launch = crate::social::episodes::EpisodeLaunch {
            transition_id: "first-launch".into(),
            playlist_id: playlist_id.clone(),
            identity: item.source_identity(),
            from_episode_id: None,
            announced_at_ms: 1,
            phase: crate::social::episodes::LaunchPhase::Announced,
            refusal: None,
        };
        let mut state = runtime.lock();
        state.episode_playlists = vec![playlist];
        state.episode_launch = Some(launch);
        (playlist_id, episode)
    }

    #[tokio::test]
    async fn m39_legacy_episode_without_canonical_binding_holds_without_requesting_media() {
        let dir = Scratch::new();
        let file = dir.file("legacy-episode.mp4", 21, 1);
        let runtime = AppRuntime::new_without_emitter();
        fixture(&runtime, &file);
        let owner = {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".into();
            let owner = EpisodeTransitionOwner::current(&state).unwrap();
            assert!(state
                .episode_launch
                .as_ref()
                .unwrap()
                .identity
                .canonical_media
                .is_none());
            owner
        };
        runtime.follow_host_episode_transition_for(owner).await;
        let state = runtime.lock();
        assert!(state.media.is_none() && state.player.is_none());
        let launch = state.episode_launch.as_ref().unwrap();
        assert_eq!(launch.phase, crate::social::episodes::LaunchPhase::Refused);
        assert!(launch
            .refusal
            .as_deref()
            .is_some_and(|e| e.contains("exact episode source")));
    }

    #[test]
    fn m39_episode_retirement_withdraws_old_served_source_and_every_ready_projection() {
        let dir = Scratch::new();
        let file = dir.file("retired-episode.mp4", 21, 1);
        let runtime = AppRuntime::new_without_emitter();
        fixture(&runtime, &file);
        let served = Arc::new(Mutex::new(Some(file.display().to_string())));
        let owner = {
            let mut state = runtime.lock();
            state.local_participant.role = "Host".into();
            state.served_media = Some(served.clone());
            state.ready_phase = "accepted";
            state.local_participant.media_ready = true;
            state.local_participant.buffer_ahead_ms = 8_000;
            state.peers.upsert(super::super::ParticipantSnapshot {
                id: "old-seat".into(),
                display_name: "Fixture guest".into(),
                role: "Guest".into(),
                connected: true,
                media_ready: true,
                buffer_ahead_ms: 8_000,
                camera_enabled: false,
                microphone_enabled: false,
            });
            super::EpisodeTransitionOwner::current(&state).unwrap()
        };
        assert!(runtime.end_session_for_episode_transition(&owner));
        assert!(served.lock().unwrap().is_none());
        let state = runtime.lock();
        assert_eq!(state.ready_phase, "idle");
        assert!(!state.local_participant.media_ready);
        let peer = state.peers.get("old-seat").unwrap();
        assert!(peer.connected && !peer.media_ready && peer.buffer_ahead_ms == 0);
        assert!(state.ballots.is_empty());
        assert!(state.media.is_none() && state.transfer.is_none());
        assert!(owner.owns(&state), "the authenticated room did not change");
    }

    #[tokio::test]
    async fn a1_closeout_late_episode_success_and_error_cannot_publish_into_a_replacement() {
        let dir = Scratch::new();
        let file = dir.file("ordinary-synthetic-episode.mp4", 21, 1);
        for result in [
            Ok(crate::media::manifest::build_manifest(&file).unwrap()),
            Err("old read error".into()),
        ] {
            let runtime = AppRuntime::new_without_emitter();
            let (playlist, episode) = fixture(&runtime, &file);
            let (entered, ready) = tokio::sync::oneshot::channel();
            let (release, resume) = std::sync::mpsc::channel();
            let previous = runtime.clone();
            let loading = tokio::spawn(async move {
                previous
                    .host_load_episode_with_manifest(&playlist, &episode, move |path| {
                        assert!(path.is_file());
                        entered.send(()).unwrap();
                        resume.recv_timeout(Duration::from_secs(3)).unwrap();
                        result
                    })
                    .await
            });
            tokio::time::timeout(Duration::from_secs(3), ready)
                .await
                .unwrap()
                .unwrap();
            let replacement_slot = Arc::new(Mutex::new(Some("replacement.mp4".into())));
            {
                let mut state = runtime.lock();
                // A new title in the same room is sufficient to overtake an
                // old disk read; changing the room is not required.
                state.episode_launch.as_mut().unwrap().transition_id = "new-launch".into();
                state.served_media = Some(replacement_slot.clone());
                state.error = Some("current status only".into());
            }
            release.send(()).unwrap();
            assert_eq!(loading.await.unwrap().unwrap_err(), EPISODE_OVERTAKEN);
            let state = runtime.lock();
            assert!(state.media.is_none() && state.player.is_none());
            assert_eq!(state.error.as_deref(), Some("current status only"));
            assert_eq!(
                state.episode_launch.as_ref().unwrap().phase,
                crate::social::episodes::LaunchPhase::Announced
            );
            assert_eq!(
                replacement_slot.lock().unwrap().as_deref(),
                Some("replacement.mp4")
            );
        }
    }

    struct BlockingClose {
        entered: std::sync::mpsc::SyncSender<()>,
        resume: std::sync::mpsc::Receiver<()>,
        closed: Arc<AtomicBool>,
    }
    // The player trait requires Sync; guard our test's receiver as we would
    // any backend state instead of using an unsafe thread-safety assertion.
    struct ParkedPlayer(Mutex<BlockingClose>);

    impl LocalPlayer for ParkedPlayer {
        fn open(&mut self, _: &Path) -> Result<(), PlayerError> {
            Ok(())
        }
        fn play(&mut self) -> Result<(), PlayerError> {
            Ok(())
        }
        fn pause(&mut self) -> Result<(), PlayerError> {
            Ok(())
        }
        fn seek(&mut self, _: u64) -> Result<(), PlayerError> {
            Ok(())
        }
        fn set_volume(&mut self, _: f32) -> Result<(), PlayerError> {
            Ok(())
        }
        fn set_playback_rate(&mut self, _: f32) -> Result<(), PlayerError> {
            Ok(())
        }
        fn snapshot(&self) -> LibPlayerSnapshot {
            LibPlayerSnapshot::default()
        }
        fn duration(&self) -> Option<u64> {
            None
        }
        fn buffered_ahead_ms(&self) -> Option<u64> {
            None
        }
        fn error_message(&self) -> Option<String> {
            None
        }
        fn close(&mut self) {
            let effect = self.0.get_mut().unwrap();
            effect.entered.send(()).unwrap();
            effect.resume.recv_timeout(Duration::from_secs(3)).unwrap();
            effect.closed.store(true, Ordering::Release);
        }
    }

    #[test]
    fn a1_closeout_episode_retirement_releases_shared_state_before_blocking_close() {
        let runtime = AppRuntime::new_without_emitter();
        fixture(&runtime, Path::new("fixture-not-opened.mp4"));
        let (entered, ready) = std::sync::mpsc::sync_channel(1);
        let (release, resume) = std::sync::mpsc::channel();
        let closed = Arc::new(AtomicBool::new(false));
        let (owner, generation) = {
            let mut state = runtime.lock();
            let player: Arc<Mutex<dyn LocalPlayer + Send + Sync>> =
                Arc::new(Mutex::new(ParkedPlayer(Mutex::new(BlockingClose {
                    entered,
                    resume,
                    closed: closed.clone(),
                }))));
            state.player = Some(player.clone());
            state.playback.install_native(player);
            state.pending_operation_id = Some("old-command".into());
            (
                EpisodeTransitionOwner::current(&state).unwrap(),
                state.session_generation,
            )
        };
        let worker = runtime.clone();
        let retired = std::thread::spawn(move || worker.end_session_for_episode_transition(&owner));
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        {
            let mut state = runtime
                .inner
                .state
                .try_lock()
                .expect("a parked player close must not hold shared state");
            assert_eq!(state.session_generation, generation);
            assert!(state.playback_intent_epoch > 0);
            assert!(state.pending_operation_id.is_none());
            assert!(state.player.is_none());
            assert_eq!(state.playback.pending_len(), 0);
            state.episode_launch.as_mut().unwrap().transition_id = "new-launch".into();
        }
        release.send(()).unwrap();
        assert!(
            !retired.join().unwrap(),
            "the old owner cannot publish after its close"
        );
        assert!(closed.load(Ordering::Acquire));
    }

    #[test]
    fn a1_closeout_detach_before_player_does_not_leave_a_stale_surface() {
        let runtime = AppRuntime::new_without_emitter();
        // This sentinel is remembered only; no OS surface or backend receives it.
        runtime.attach_native_video_surface(1);
        assert_eq!(runtime.lock().native_surface_handle, Some(1));
        runtime.detach_native_video_surface();
        let state = runtime.lock();
        assert!(state.player.is_none());
        assert!(state.native_surface_handle.is_none());
    }
}
