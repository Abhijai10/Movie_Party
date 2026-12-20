//! M12 runtime surface: the IPC entry points, the peer sync path and the
//! episode cursor.
//!
//! SQLite is the source of truth. Every mutation is a write to the local
//! database followed by a rebuild of the in-memory mirror and a rebroadcast of
//! the shareable snapshot, so an edit made offline is already in the database
//! and travels as soon as a room connects — there is no separate outbox to
//! rot.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{sync_room_snapshot, wall_now_ms, AppRuntime, AppSnapshot, QuicServerEvent};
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
        match self.social_db() {
            Ok(db) => match self.rebuild_social(&db) {
                Ok(view) => view,
                Err(_) => self.social_mirror(),
            },
            Err(_) => self.social_mirror(),
        }
    }

    fn social_mirror(&self) -> SocialView {
        let state = self.lock();
        let (device_id, _) = self.social_device();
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
        let db = self.social_db()?;
        let (device_id, display_name) = self.social_device();
        let entry = Recommendation::new(input, &device_id, &display_name, wall_now_ms().max(1))
            .map_err(|error| error.to_string())?;
        db.upsert_recommendation(&entry)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.broadcast_social();
        self.rebuild_social(&db)
    }

    pub fn vote_recommendation(
        &self,
        recommendation_id: &str,
        value: i8,
    ) -> Result<SocialView, String> {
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
        self.rebuild_social(&db)
    }

    pub fn remove_recommendation(&self, recommendation_id: &str) -> Result<SocialView, String> {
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
        self.rebuild_social(&db)
    }

    // ── Watch history ──────────────────────────────────────────────────────

    pub fn record_watch_history(&self, input: WatchHistoryInput) -> Result<SocialView, String> {
        let db = self.social_db()?;
        let (device_id, _) = self.social_device();
        let entry = WatchHistoryEntry::new(input, &device_id, wall_now_ms().max(1))
            .map_err(|error| error.to_string())?;
        db.upsert_watch_history(&entry)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.broadcast_social();
        self.rebuild_social(&db)
    }

    pub fn clear_watch_history(&self) -> Result<SocialView, String> {
        let db = self.social_db()?;
        db.clear_watch_history()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        // The owner asked for their history to be gone: stop sharing it too,
        // otherwise the next sync would copy it straight back from a peer.
        let policy = SharePolicy {
            share_history: false,
            ..self.get_social_view().share_policy
        };
        db.save_social_share_policy(policy)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.broadcast_social();
        self.rebuild_social(&db)
    }

    // ── Privacy switches ───────────────────────────────────────────────────

    pub fn set_social_share_policy(&self, policy: SharePolicy) -> Result<SocialView, String> {
        let db = self.social_db()?;
        db.save_social_share_policy(policy)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.broadcast_social();
        self.rebuild_social(&db)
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
            (active, local_ready && peers_ready)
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
            {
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
            }
            // The old session is over before anything new is announced: no
            // media from the finished episode may leak into the next one.
            self.end_session_for_episode_transition();
            {
                let mut state = self.lock();
                Self::send_host_event(
                    &mut state,
                    QuicServerEvent::EpisodeAdvance {
                        playlist_id: playlist_id.to_string(),
                        episode_id: episode_id.clone(),
                        ordinal: *ordinal,
                        from_episode_id: from_episode_id.clone(),
                        source: Some(identity),
                        transition_id: Some(transition_id),
                    },
                );
            }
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
            identity: local
                .as_ref()
                .map(|episode| episode.source_identity())
                .unwrap_or_else(|| crate::social::episodes::EpisodeSourceIdentity {
                    episode_id: episode_id.to_string(),
                    ordinal,
                    title: episode_id.to_string(),
                    source_kind: String::new(),
                    duration_ms: None,
                    fingerprint: None,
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
    fn end_session_for_episode_transition(&self) {
        let mut state = self.lock();
        if let Some(task) = state.transfer_task.take() {
            task.abort();
            state.old_transfer_task = Some(task);
        }
        if let Some(task) = state.player_event_task.take() {
            task.abort();
        }
        if let Some(task) = state.player_render_task.take() {
            task.abort();
        }
        if let Some(range) = state.range_server_handle.take() {
            range.shutdown();
        }
        if let Some(player) = state.player.take() {
            player
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .close();
        }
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
        state.local_readiness = crate::sync::consensus::ParticipantReadiness {
            player_ready: false,
            buffer_ahead_ms: 0,
            stalled: false,
        };
        state.local_participant.media_ready = false;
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
        state.committed_playback = None;
        sync_room_snapshot(&mut state);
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
        let (media_id, _transition_id) = {
            let state = self.lock();
            let Some(launch) = state.episode_launch.clone() else {
                return Err("MP-EP-016 no episode transition is in flight".to_string());
            };
            if launch.playlist_id != playlist_id || launch.identity.episode_id != episode_id {
                return Err("MP-EP-016 that announcement is no longer current".to_string());
            }
            let media_id = state
                .episode_playlists
                .iter()
                .find(|playlist| playlist.playlist_id == playlist_id)
                .and_then(|playlist| playlist.episode(episode_id))
                .and_then(|episode| episode.media_id.clone());
            (media_id, launch.transition_id)
        };

        let Some(path) = media_id else {
            self.record_transition_refusal(
                "MP-EP-004 this episode has no source on this device; add the file and try again",
            );
            return Err(
                "MP-EP-004 this episode has no source on this device; add the file and try again"
                    .to_string(),
            );
        };
        let media_path = std::path::PathBuf::from(&path);
        if !media_path.is_file() {
            self.record_transition_refusal(
                "MP-EP-004 the episode file is missing on this device; the room stays put",
            );
            return Err(
                "MP-EP-004 the episode file is missing on this device; the room stays put"
                    .to_string(),
            );
        }
        let manifest = crate::media::manifest::build_manifest(&media_path)
            .map_err(|error| format!("MP-EP-017 could not read the episode: {error}"))?;

        {
            let mut state = self.lock();
            if let Some(handle) = state.served_media.clone() {
                *handle.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.clone());
            }
            state.media = Some(manifest);
            if let Some(launch) = state.episode_launch.as_mut() {
                launch.phase = crate::social::episodes::LaunchPhase::Loading;
            }
            // M19A follow-up: the host plays its own copy of the new episode.
            // The transition already closed the old player, so without this the
            // room could never pass its own readiness gate.
            if let Err(error) = Self::open_host_source(&mut state, &media_path, 0) {
                state.local_participant.media_ready = false;
                Self::set_player_diagnostic_error(
                    &mut state,
                    Self::media_load_error_message(&error),
                );
            }
            sync_room_snapshot(&mut state);
        }
        if self.lock().player.is_some() {
            self.spawn_player_event_loop();
        }
        Ok(())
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
        {
            let state = self.lock();
            let on_the_finished_episode = state.room_state == RoomState::Ended
                && state.current_episode.as_ref().is_some_and(|cursor| {
                    cursor.playlist_id == playlist_id && cursor.episode_id == episode_id
                });
            if !Self::is_host_role(&state) || !on_the_finished_episode {
                return None;
            }
        }
        let transition = self.advance_episode(playlist_id, Some(episode_id)).ok()?;
        if let crate::social::episodes::EpisodeTransition::Advance {
            episode_id: next, ..
        } = &transition
        {
            let next = next.clone();
            if self
                .host_load_episode_media(playlist_id, &next)
                .await
                .is_ok()
            {
                // Readiness before playback: the participants have to load
                // and report ready for the new source first. The room stays
                // on Ready Check if they never do, and a person can press
                // Start themselves. The window covers a guest that has to
                // fetch the new source before it can honestly vote: its media
                // preparation is as long as the transfer, not as short as the
                // host's local open.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
                loop {
                    let ready = {
                        let mut state = self.lock();
                        // The host votes on the same terms as everyone else:
                        // its own new source is loaded, so it records the
                        // readiness it would have pressed for by hand. Without
                        // this vote `all_ready` can never be true after a
                        // transition reset the session — the room would wait
                        // for a person to press Start.
                        let genuinely_ready = Self::local_media_genuinely_ready(&state);
                        if genuinely_ready {
                            state.local_readiness =
                                crate::sync::consensus::ParticipantReadiness::ready(5_000);
                        }
                        let mut coordinator = state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if genuinely_ready {
                            coordinator.host_ready(
                                crate::sync::consensus::ParticipantReadiness::ready(5_000),
                            );
                            coordinator.update_readiness_consensus(5_000);
                        }
                        coordinator.all_ready(5_000)
                    };
                    if ready {
                        self.host_begin_transition_playback();
                        break;
                    }
                    if std::time::Instant::now() >= deadline {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
        Some(transition)
    }

    /// Guest side: validate, tear down, load the host's new source, report ready.
    ///
    /// Every step is the one the room already uses — `guest_prepare_media`
    /// aborts the old worker, closes the old player, fetches the manifest the
    /// host now serves and opens it — so an episode change is the same path as
    /// joining, not a second implementation of it.
    pub async fn follow_host_episode_transition(&self) {
        let launch = self.episode_launch();
        let Some(launch) = launch else {
            return;
        };
        self.end_session_for_episode_transition();
        match self.guest_prepare_media(true, 0).await {
            Ok(_) => {
                // Readiness is only ever claimed from genuinely usable media:
                // `set_ready` recomputes it from the live player and manifest
                // and refuses when it is not there. The returned snapshot's
                // `error` field is sticky, so a load that has just succeeded
                // must not be judged by an `MP-MEDIA-001` left over from the
                // previous session (MP-098).
                self.set_ready();
                let ready = self.lock().local_participant.media_ready;
                if !ready {
                    let detail = {
                        let state = self.lock();
                        state
                            .player_snapshot
                            .error_message
                            .clone()
                            .unwrap_or_else(|| "no live player".to_string())
                    };
                    self.record_transition_refusal(&format!(
                        "MP-EP-018 the new episode did not load on this device; the room holds \
                         ({detail})"
                    ));
                }
            }
            Err(error) => {
                self.record_transition_refusal(&format!(
                    "MP-EP-018 the new episode did not load on this device: {error}"
                ));
            }
        }
        let _ = launch;
    }

    /// Host: after its own load, collect readiness and start playback.
    pub fn host_begin_transition_playback(&self) -> Option<AppSnapshot> {
        let launch = self.episode_launch()?;
        if launch.phase != crate::social::episodes::LaunchPhase::Loading {
            return None;
        }
        let is_host = { Self::is_host_role(&self.lock()) };
        if !is_host {
            return None;
        }
        let ready = self.set_ready();
        // Judge the *new* source by its own player state, not by the sticky
        // snapshot error: `state.error` survives from the previous session,
        // and an MP-MEDIA-001 left there by the old episode must not refuse the
        // new one (the host-side twin of the MP-098 guest fix). The same
        // genuine-readiness predicate the transition vote used is the honest
        // signal; a real failed open still refuses.
        let genuinely_ready = Self::local_media_genuinely_ready(&self.lock());
        if !genuinely_ready {
            self.record_transition_refusal(
                "MP-EP-019 the new episode did not open on the host; the room stays put",
            );
            return Some(ready);
        }
        // A play request only schedules the commit; the launch leaves Loading
        // when that commit lands (MP-098, `on_guest_play_ready`). Marking it
        // watched here would race the room and read a stale READYCHECK.
        Some(self.host_play())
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

    /// Record why a transition stopped, without pretending it succeeded.
    pub(crate) fn record_transition_refusal(&self, message: &str) {
        let mut state = self.lock();
        if let Some(launch) = state.episode_launch.as_mut() {
            launch.phase = crate::social::episodes::LaunchPhase::Refused;
            launch.refusal = Some(message.to_string());
        }
        state.error = Some(message.to_string());
        sync_room_snapshot(&mut state);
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
        let (stats_rows, policy, owner) = {
            let state = self.lock();
            (
                state.viewing_stats.clone(),
                state.share_policy,
                state.local_participant.id.clone(),
            )
        };
        let Ok(db) = self.social_db() else {
            return SocialSnapshot::default();
        };
        let Ok(recommendations) = db.list_recommendations() else {
            return SocialSnapshot::default();
        };
        let Ok(history) = db.list_watch_history_with_tombstones() else {
            return SocialSnapshot::default();
        };
        let Ok(playlists) = db.list_episode_playlists_with_tombstones() else {
            return SocialSnapshot::default();
        };
        SocialSnapshot::prepare_for_sharing(
            &owner,
            &recommendations,
            &history,
            &stats_rows,
            &playlists,
            policy,
        )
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
        report.absorb(history::merge_into(&mut history, &incoming.history));
        report.absorb(stats::merge_into(&mut stats_rows, &incoming.stats));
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
        let db = self.social_db()?;
        let merged = Self::merge_social_into_storage(&db, incoming)?;
        self.broadcast_social();
        self.rebuild_social(&db)?;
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
        // Bring the mirror up to date first: a device that never opened the
        // Discover screen still shares what it recorded offline.
        if let Ok(db) = self.social_db() {
            let _ = self.rebuild_social(&db);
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
}
