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

use super::{wall_now_ms, AppRuntime, QuicServerEvent};
use crate::social::{
    episodes::{EpisodeInput, EpisodePlaylist, EpisodeTransition},
    history::{self, WatchHistoryEntry, WatchHistoryInput},
    recommend::{Recommendation, RecommendationInput},
    stats::{self, RoomTotals, ViewingStats},
    MergeReport, SharePolicy, SocialSnapshot,
};
use crate::storage::sqlite::MoviePartyDb;
use crate::sync::state_machine::RoomState;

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
            {
                let mut state = self.lock();
                state.current_episode = Some(EpisodeCursor {
                    playlist_id: playlist_id.to_string(),
                    episode_id: episode_id.clone(),
                    ordinal: *ordinal,
                });
                Self::send_host_event(
                    &mut state,
                    QuicServerEvent::EpisodeAdvance {
                        playlist_id: playlist_id.to_string(),
                        episode_id: episode_id.clone(),
                        ordinal: *ordinal,
                        from_episode_id: from_episode_id.clone(),
                    },
                );
            }
            let (device_id, _) = self.social_device();
            let mut playlist = playlist;
            if playlist
                .mark_watched(episode_id, &device_id, wall_now_ms().max(1))
                .is_ok()
            {
                let _ = db.upsert_episode_playlist(&playlist);
            }
        }
        Ok(transition)
    }

    /// Guest: apply an advance the host announced.
    ///
    /// Returns the cursor actually in force and whether it changed. A stale
    /// copy (episode not in this device's playlist) or an out-of-order ordinal
    /// is ignored: the room must never follow a different episode than the
    /// host, so doing nothing is the correct answer.
    pub fn apply_peer_episode_advance(
        &self,
        playlist_id: &str,
        episode_id: &str,
        ordinal: u32,
    ) -> (Option<EpisodeCursor>, bool) {
        let mut state = self.lock();
        let current_ordinal = state
            .current_episode
            .as_ref()
            .filter(|cursor| cursor.playlist_id == playlist_id)
            .map(|cursor| cursor.ordinal);
        if !crate::social::episodes::should_apply_advance(current_ordinal, ordinal) {
            return (state.current_episode.clone(), false);
        }
        let known = state
            .episode_playlists
            .iter()
            .find(|playlist| playlist.playlist_id == playlist_id)
            .and_then(|playlist| playlist.episode(episode_id))
            .is_some();
        if !known {
            return (state.current_episode.clone(), false);
        }
        state.current_episode = Some(EpisodeCursor {
            playlist_id: playlist_id.to_string(),
            episode_id: episode_id.to_string(),
            ordinal,
        });
        (state.current_episode.clone(), true)
    }

    // ── Peer sync ──────────────────────────────────────────────────────────

    /// The frame this device is allowed to send right now.
    pub fn social_snapshot_for_peers(&self) -> SocialSnapshot {
        let mirror = {
            let state = self.lock();
            (
                state.recommendations.clone(),
                state.watch_history.clone(),
                state.viewing_stats.clone(),
                state.episode_playlists.clone(),
                state.share_policy,
            )
        };
        let (mut recommendations, mut history, stats_rows, mut playlists, policy) = mirror;
        // Storage is the source of truth: a device that has not opened the
        // Discover screen yet still shares what it wrote offline.
        if let Ok(db) = self.social_db() {
            recommendations = db.list_recommendations().unwrap_or(recommendations);
            history = db.list_watch_history_with_tombstones().unwrap_or(history);
            playlists = db
                .list_episode_playlists_with_tombstones()
                .unwrap_or(playlists);
        }
        SocialSnapshot::prepare_for_sharing(
            &recommendations,
            &history,
            &stats_rows,
            &playlists,
            policy,
        )
        .fitted(crate::social::MAX_SOCIAL_FRAME_BYTES)
    }

    /// Merge a peer's frame, persist the converged state and return the report.
    pub fn merge_peer_social(&self, incoming: &SocialSnapshot) -> Result<MergeReport, String> {
        let db = self.social_db()?;
        let mut report = MergeReport::default();

        let mut recommendations = db
            .list_recommendations()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        report.absorb(crate::social::recommend::merge_into(
            &mut recommendations,
            &incoming.recommendations,
        ));
        if report.changed > 0 {
            db.replace_recommendations(&recommendations)
                .map_err(|e| format!("MP-STORE-001 {e}"))?;
        }

        let mut history = db
            .list_watch_history_with_tombstones()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        report.absorb(history::merge_into(&mut history, &incoming.history));
        if !incoming.history.is_empty() {
            db.replace_watch_history(&history)
                .map_err(|e| format!("MP-STORE-001 {e}"))?;
        }

        let mut stored_stats = db
            .list_viewing_stats()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        report.absorb(stats::merge_into(&mut stored_stats, &incoming.stats));
        if !incoming.stats.is_empty() {
            db.replace_viewing_stats(&stored_stats)
                .map_err(|e| format!("MP-STORE-001 {e}"))?;
        }

        let mut playlists = db
            .list_episode_playlists_with_tombstones()
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        report.absorb(crate::social::episodes::merge_into(
            &mut playlists,
            &incoming.playlists,
        ));
        if !incoming.playlists.is_empty() {
            db.replace_episode_playlists(&playlists)
                .map_err(|e| format!("MP-STORE-001 {e}"))?;
        }

        self.broadcast_social();
        self.rebuild_social(&db)?;
        Ok(report)
    }

    /// Push the local frame to the host (guest) or to every guest (host).
    pub fn broadcast_social(&self) {
        let snapshot = self.social_snapshot_for_peers();
        let mut state = self.lock();
        Self::send_host_event(&mut state, QuicServerEvent::SocialSync { snapshot });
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
