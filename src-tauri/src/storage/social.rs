//! M12 persistence: recommendations, watch history, viewing statistics and
//! episode playlists.
//!
//! Every table stores the merged record as a JSON payload plus the few columns
//! the queries order or filter on, mirroring the watchlist (M9B): the payload
//! keeps the peer's stamps so a merge stays deterministic after a restart.
//! Writes are upserts keyed by the record id, so replaying the same frame or
//! re-saving the same list is idempotent.

use rusqlite::{params, Connection, TransactionBehavior};
use serde::de::DeserializeOwned;

use super::sqlite::MoviePartyDb;
use super::StorageError;
use crate::social::{
    episodes::EpisodePlaylist, history::WatchHistoryEntry, recommend::Recommendation,
    stats::{self, ViewingStats}, SharePolicy, SocialSnapshot,
};

fn storage_error(error: impl std::fmt::Display) -> StorageError {
    StorageError::Sqlite(error.to_string())
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, StorageError> {
    mutex
        .lock()
        .map_err(|e| StorageError::Sqlite(format!("lock poisoned: {e}")))
}

fn payload_rows<T: DeserializeOwned>(
    conn: &Connection,
    sql: &str,
) -> Result<Vec<T>, StorageError> {
    let mut stmt = conn.prepare(sql).map_err(storage_error)?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(storage_error)?;
    let mut entries = Vec::new();
    for row in rows {
        let payload = row.map_err(storage_error)?;
        if let Ok(entry) = serde_json::from_str::<T>(&payload) {
            entries.push(entry);
        }
    }
    Ok(entries)
}

fn sharing_policy(conn: &Connection) -> Result<SharePolicy, StorageError> {
    let mut stmt = conn
        .prepare("SELECT share_history, share_stats FROM social_preferences WHERE id = 0")
        .map_err(storage_error)?;
    let mut rows = stmt.query([]).map_err(storage_error)?;
    match rows.next().map_err(storage_error)? {
        Some(row) => {
            let share_history: i64 = row.get(0).map_err(storage_error)?;
            let share_stats: i64 = row.get(1).map_err(storage_error)?;
            Ok(SharePolicy {
                share_history: share_history != 0,
                share_stats: share_stats != 0,
            })
        }
        None => Ok(SharePolicy::default()),
    }
}

const RECOMMENDATION_PAYLOADS: &str =
    "SELECT payload FROM social_recommendations
     ORDER BY deleted ASC, updated_at_ms DESC, recommendation_id ASC";
const HISTORY_PAYLOADS: &str =
    "SELECT payload FROM social_watch_history ORDER BY ended_at_ms DESC";
const PLAYLIST_PAYLOADS: &str =
    "SELECT payload FROM social_playlists ORDER BY created_at_ms DESC";

impl MoviePartyDb {
    #[cfg(test)]
    pub(crate) fn remove_social_recommendations_table_for_test(&self) {
        lock(&self.conn)
            .expect("fixture connection")
            .execute("DROP TABLE social_recommendations", [])
            .expect("fixture rebuild read will now fail");
    }

    #[cfg(test)]
    pub(crate) fn hold_social_connection_for_test<T>(&self, work: impl FnOnce() -> T) -> T {
        let _conn = lock(&self.conn).expect("owned synthetic connection");
        work()
    }

    #[cfg(test)]
    pub(crate) fn fail_social_clear_write_for_test(&self) {
        lock(&self.conn)
            .expect("fixture connection")
            .execute_batch(
                "CREATE TEMP TRIGGER owned_late_clear_refusal
                 BEFORE UPDATE ON social_viewing_stats
                 BEGIN SELECT RAISE(ABORT, 'owned fixture late rollback'); END;",
            )
            .expect("late clear fault installed");
    }

    // ── Recommendations ────────────────────────────────────────────────────

    pub fn upsert_recommendation(&self, entry: &Recommendation) -> Result<(), StorageError> {
        let payload = serde_json::to_string(entry).map_err(storage_error)?;
        let conn = lock(&self.conn)?;
        conn.execute(
            "INSERT INTO social_recommendations
                (recommendation_id, payload, deleted, updated_at_ms, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(recommendation_id) DO UPDATE SET
                payload = excluded.payload,
                deleted = excluded.deleted,
                updated_at_ms = excluded.updated_at_ms,
                created_at_ms = excluded.created_at_ms",
            params![
                entry.recommendation_id,
                payload,
                i64::from(entry.deleted),
                entry.updated_at_ms,
                entry.created_at_ms,
            ],
        )
        .map_err(storage_error)?;
        Ok(())
    }

    /// Candidate order only — the caller re-ranks with the vote-aware sort.
    /// A row whose payload no longer parses is skipped, not fatal.
    pub fn list_recommendations(&self) -> Result<Vec<Recommendation>, StorageError> {
        let conn = lock(&self.conn)?;
        payload_rows(&conn, RECOMMENDATION_PAYLOADS)
    }

    /// Replace the stored set with `entries`, dropping rows not listed. Used
    /// after a merge plus tombstone pruning; idempotent by construction.
    pub fn replace_recommendations(&self, entries: &[Recommendation]) -> Result<(), StorageError> {
        let conn = lock(&self.conn)?;
        conn.execute("BEGIN IMMEDIATE", []).map_err(storage_error)?;
        let outcome = (|| -> Result<(), StorageError> {
            conn.execute("DELETE FROM social_recommendations", [])
                .map_err(storage_error)?;
            for entry in entries {
                let payload = serde_json::to_string(entry).map_err(storage_error)?;
                conn.execute(
                    "INSERT INTO social_recommendations
                        (recommendation_id, payload, deleted, updated_at_ms, created_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        entry.recommendation_id,
                        payload,
                        i64::from(entry.deleted),
                        entry.updated_at_ms,
                        entry.created_at_ms,
                    ],
                )
                .map_err(storage_error)?;
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => conn
                .execute("COMMIT", [])
                .map_err(storage_error)
                .map(|_| ()),
            Err(error) => {
                let _ = conn.execute("ROLLBACK", []);
                Err(error)
            }
        }
    }

    // ── Watch history ──────────────────────────────────────────────────────

    pub fn upsert_watch_history(&self, entry: &WatchHistoryEntry) -> Result<(), StorageError> {
        let payload = serde_json::to_string(entry).map_err(storage_error)?;
        let conn = lock(&self.conn)?;
        conn.execute(
            "INSERT INTO social_watch_history
                (history_id, payload, deleted, device_id, started_at_ms, ended_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(history_id) DO UPDATE SET
                payload = excluded.payload,
                deleted = excluded.deleted,
                device_id = excluded.device_id,
                started_at_ms = excluded.started_at_ms,
                ended_at_ms = excluded.ended_at_ms,
                updated_at_ms = excluded.updated_at_ms",
            params![
                entry.history_id,
                payload,
                i64::from(entry.deleted),
                entry.device_id,
                entry.started_at_ms,
                entry.ended_at_ms,
                entry.updated_at_ms,
            ],
        )
        .map_err(storage_error)?;
        Ok(())
    }

    pub fn list_watch_history(&self) -> Result<Vec<WatchHistoryEntry>, StorageError> {
        let conn = lock(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT payload FROM social_watch_history
                 WHERE deleted = 0
                 ORDER BY ended_at_ms DESC, history_id ASC",
            )
            .map_err(storage_error)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(storage_error)?;
        let mut entries = Vec::new();
        for row in rows {
            let payload = row.map_err(storage_error)?;
            if let Ok(entry) = serde_json::from_str::<WatchHistoryEntry>(&payload) {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// Every history row including tombstones — what a sync frame is built
    /// from, so a deletion can still reach a peer.
    pub fn list_watch_history_with_tombstones(
        &self,
    ) -> Result<Vec<WatchHistoryEntry>, StorageError> {
        let conn = lock(&self.conn)?;
        payload_rows(&conn, HISTORY_PAYLOADS)
    }

    pub fn replace_watch_history(&self, entries: &[WatchHistoryEntry]) -> Result<(), StorageError> {
        let conn = lock(&self.conn)?;
        conn.execute("BEGIN IMMEDIATE", []).map_err(storage_error)?;
        let outcome = (|| -> Result<(), StorageError> {
            conn.execute("DELETE FROM social_watch_history", [])
                .map_err(storage_error)?;
            for entry in entries {
                let payload = serde_json::to_string(entry).map_err(storage_error)?;
                conn.execute(
                    "INSERT INTO social_watch_history
                        (history_id, payload, deleted, device_id, started_at_ms, ended_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        entry.history_id,
                        payload,
                        i64::from(entry.deleted),
                        entry.device_id,
                        entry.started_at_ms,
                        entry.ended_at_ms,
                        entry.updated_at_ms,
                    ],
                )
                .map_err(storage_error)?;
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => conn
                .execute("COMMIT", [])
                .map_err(storage_error)
                .map(|_| ()),
            Err(error) => {
                let _ = conn.execute("ROLLBACK", []);
                Err(error)
            }
        }
    }

    /// Remove every history row for this device (the "delete my history"
    /// switch). Peer copies are unaffected; sharing has to be off for that to
    /// matter, and the UI says so.
    pub fn clear_watch_history(&self) -> Result<usize, StorageError> {
        let conn = lock(&self.conn)?;
        conn.execute("DELETE FROM social_watch_history", [])
            .map_err(storage_error)
    }

    /// One local clear transaction: delete the cached history and its searchable
    /// copies, disable history sharing and reset only this owner's derived stats.
    /// Recommendations, playlists, peer stats and the independent stats switch
    /// survive unchanged. This cannot revoke a copy already held by a peer.
    pub(crate) fn clear_history_and_sharing(
        &self,
        owner: &str,
        display_name: &str,
        now_ms: i64,
    ) -> Result<(SharePolicy, ViewingStats), StorageError> {
        let cleared = stats::compute_local(&[], owner, display_name, now_ms);
        let payload = serde_json::to_string(&cleared).map_err(storage_error)?;
        let mut conn = lock(&self.conn)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        tx.execute("DELETE FROM social_watch_history", [])
            .map_err(storage_error)?;
        let history_kind = crate::social::search::SearchKind::History.as_str();
        tx.execute(
            "DELETE FROM social_search_terms WHERE kind = ?1",
            params![history_kind],
        )
        .map_err(storage_error)?;
        tx.execute(
            "DELETE FROM social_search_docs WHERE kind = ?1",
            params![history_kind],
        )
        .map_err(storage_error)?;
        tx.execute(
            "INSERT INTO social_preferences (id, share_history, share_stats)
             VALUES (0, 0, 0)
             ON CONFLICT(id) DO UPDATE SET share_history = 0",
            [],
        )
        .map_err(storage_error)?;
        tx.execute(
            "INSERT INTO social_viewing_stats (device_id, payload, updated_at_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(device_id) DO UPDATE SET
                 payload = excluded.payload,
                 updated_at_ms = excluded.updated_at_ms",
            params![cleared.device_id, payload, cleared.updated_at_ms],
        )
        .map_err(storage_error)?;
        let policy = sharing_policy(&tx)?;
        tx.commit().map_err(storage_error)?;
        Ok((policy, cleared))
    }

    /// Capture the owner's currently permitted projection from a single
    /// SQLite read transaction. Display mirrors are never consent or stats
    /// authority. This is a capture boundary, not withdrawal of already
    /// captured/queued frames at the transport.
    pub(crate) fn capture_social_for_sharing(
        &self,
        owner: &str,
        display_name: &str,
        now_ms: i64,
    ) -> Result<SocialSnapshot, StorageError> {
        let mut conn = lock(&self.conn)?;
        let tx = conn.transaction().map_err(storage_error)?;
        let policy = sharing_policy(&tx)?;
        let recommendations: Vec<Recommendation> = payload_rows(&tx, RECOMMENDATION_PAYLOADS)?;
        let history: Vec<WatchHistoryEntry> = payload_rows(&tx, HISTORY_PAYLOADS)?;
        let playlists: Vec<EpisodePlaylist> = payload_rows(&tx, PLAYLIST_PAYLOADS)?;
        // Preserve the retention boundary used when computing the display's
        // derived totals, without rewriting rows inside the capture.
        let mut retained = history.clone();
        crate::social::history::prune(&mut retained, now_ms);
        let local = stats::compute_local(&retained, owner, display_name, now_ms);
        let result = SocialSnapshot::prepare_for_sharing(
            owner,
            &recommendations,
            &history,
            &[local],
            &playlists,
            policy,
        );
        tx.commit().map_err(storage_error)?;
        Ok(result)
    }

    // ── Viewing statistics ─────────────────────────────────────────────────

    pub fn replace_viewing_stats(&self, rows: &[ViewingStats]) -> Result<(), StorageError> {
        let conn = lock(&self.conn)?;
        conn.execute("BEGIN IMMEDIATE", []).map_err(storage_error)?;
        let outcome = (|| -> Result<(), StorageError> {
            conn.execute("DELETE FROM social_viewing_stats", [])
                .map_err(storage_error)?;
            for row in rows {
                let payload = serde_json::to_string(row).map_err(storage_error)?;
                conn.execute(
                    "INSERT INTO social_viewing_stats (device_id, payload, updated_at_ms)
                     VALUES (?1, ?2, ?3)",
                    params![row.device_id, payload, row.updated_at_ms],
                )
                .map_err(storage_error)?;
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => conn
                .execute("COMMIT", [])
                .map_err(storage_error)
                .map(|_| ()),
            Err(error) => {
                let _ = conn.execute("ROLLBACK", []);
                Err(error)
            }
        }
    }

    pub fn list_viewing_stats(&self) -> Result<Vec<ViewingStats>, StorageError> {
        let conn = lock(&self.conn)?;
        let mut stmt = conn
            .prepare("SELECT payload FROM social_viewing_stats ORDER BY device_id ASC")
            .map_err(storage_error)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(storage_error)?;
        let mut entries = Vec::new();
        for row in rows {
            let payload = row.map_err(storage_error)?;
            if let Ok(entry) = serde_json::from_str::<ViewingStats>(&payload) {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    // ── Episode playlists ──────────────────────────────────────────────────

    pub fn upsert_episode_playlist(&self, playlist: &EpisodePlaylist) -> Result<(), StorageError> {
        let payload = serde_json::to_string(playlist).map_err(storage_error)?;
        let conn = lock(&self.conn)?;
        conn.execute(
            "INSERT INTO social_playlists
                (playlist_id, payload, deleted, updated_at_ms, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(playlist_id) DO UPDATE SET
                payload = excluded.payload,
                deleted = excluded.deleted,
                updated_at_ms = excluded.updated_at_ms,
                created_at_ms = excluded.created_at_ms",
            params![
                playlist.playlist_id,
                payload,
                i64::from(playlist.deleted),
                playlist.updated_at_ms,
                playlist.created_at_ms,
            ],
        )
        .map_err(storage_error)?;
        Ok(())
    }

    pub fn list_episode_playlists(&self) -> Result<Vec<EpisodePlaylist>, StorageError> {
        let conn = lock(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT payload FROM social_playlists
                 WHERE deleted = 0
                 ORDER BY created_at_ms DESC, playlist_id ASC",
            )
            .map_err(storage_error)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(storage_error)?;
        let mut playlists = Vec::new();
        for row in rows {
            let payload = row.map_err(storage_error)?;
            if let Ok(playlist) = serde_json::from_str::<EpisodePlaylist>(&payload) {
                playlists.push(playlist);
            }
        }
        Ok(playlists)
    }

    /// Playlists including tombstones, for building a sync frame.
    pub fn list_episode_playlists_with_tombstones(
        &self,
    ) -> Result<Vec<EpisodePlaylist>, StorageError> {
        let conn = lock(&self.conn)?;
        payload_rows(&conn, PLAYLIST_PAYLOADS)
    }

    pub fn replace_episode_playlists(
        &self,
        playlists: &[EpisodePlaylist],
    ) -> Result<(), StorageError> {
        let conn = lock(&self.conn)?;
        conn.execute("BEGIN IMMEDIATE", []).map_err(storage_error)?;
        let outcome = (|| -> Result<(), StorageError> {
            conn.execute("DELETE FROM social_playlists", [])
                .map_err(storage_error)?;
            for playlist in playlists {
                let payload = serde_json::to_string(playlist).map_err(storage_error)?;
                conn.execute(
                    "INSERT INTO social_playlists
                        (playlist_id, payload, deleted, updated_at_ms, created_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        playlist.playlist_id,
                        payload,
                        i64::from(playlist.deleted),
                        playlist.updated_at_ms,
                        playlist.created_at_ms,
                    ],
                )
                .map_err(storage_error)?;
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => conn
                .execute("COMMIT", [])
                .map_err(storage_error)
                .map(|_| ()),
            Err(error) => {
                let _ = conn.execute("ROLLBACK", []);
                Err(error)
            }
        }
    }

    /// Persist a whole converged social state in one transaction.
    ///
    /// A merge either lands whole or not at all: a reader can never see new
    /// recommendations beside stale history, and a failure leaves the previous
    /// state untouched. The caller must treat an error as "not committed" — it
    /// may not mirror, acknowledge or broadcast the rows it tried to write.
    pub fn replace_social_state(
        &self,
        recommendations: &[Recommendation],
        history: &[WatchHistoryEntry],
        stats: &[ViewingStats],
        playlists: &[EpisodePlaylist],
    ) -> Result<(), StorageError> {
        let conn = lock(&self.conn)?;
        conn.execute("BEGIN IMMEDIATE", []).map_err(storage_error)?;
        let outcome = (|| -> Result<(), StorageError> {
            conn.execute("DELETE FROM social_recommendations", [])
                .map_err(storage_error)?;
            for entry in recommendations {
                let payload = serde_json::to_string(entry).map_err(storage_error)?;
                conn.execute(
                    "INSERT INTO social_recommendations
                        (recommendation_id, payload, deleted, updated_at_ms, created_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        entry.recommendation_id,
                        payload,
                        i64::from(entry.deleted),
                        entry.updated_at_ms,
                        entry.created_at_ms,
                    ],
                )
                .map_err(storage_error)?;
            }
            conn.execute("DELETE FROM social_watch_history", [])
                .map_err(storage_error)?;
            for entry in history {
                let payload = serde_json::to_string(entry).map_err(storage_error)?;
                conn.execute(
                    "INSERT INTO social_watch_history
                        (history_id, payload, deleted, device_id, started_at_ms, ended_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        entry.history_id,
                        payload,
                        i64::from(entry.deleted),
                        entry.device_id,
                        entry.started_at_ms,
                        entry.ended_at_ms,
                        entry.updated_at_ms,
                    ],
                )
                .map_err(storage_error)?;
            }
            conn.execute("DELETE FROM social_viewing_stats", [])
                .map_err(storage_error)?;
            for row in stats {
                let payload = serde_json::to_string(row).map_err(storage_error)?;
                conn.execute(
                    "INSERT INTO social_viewing_stats (device_id, payload, updated_at_ms)
                     VALUES (?1, ?2, ?3)",
                    params![row.device_id, payload, row.updated_at_ms],
                )
                .map_err(storage_error)?;
            }
            conn.execute("DELETE FROM social_playlists", [])
                .map_err(storage_error)?;
            for playlist in playlists {
                let payload = serde_json::to_string(playlist).map_err(storage_error)?;
                conn.execute(
                    "INSERT INTO social_playlists
                        (playlist_id, payload, deleted, updated_at_ms, created_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        playlist.playlist_id,
                        payload,
                        i64::from(playlist.deleted),
                        playlist.updated_at_ms,
                        playlist.created_at_ms,
                    ],
                )
                .map_err(storage_error)?;
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => conn
                .execute("COMMIT", [])
                .map_err(storage_error)
                .map(|_| ()),
            Err(error) => {
                let _ = conn.execute("ROLLBACK", []);
                Err(error)
            }
        }
    }

    // ── Privacy switches ───────────────────────────────────────────────────

    /// Read the owner's sharing switches. No row means nothing is shared.
    pub fn social_share_policy(&self) -> Result<SharePolicy, StorageError> {
        let conn = lock(&self.conn)?;
        sharing_policy(&conn)
    }

    pub fn save_social_share_policy(&self, policy: SharePolicy) -> Result<(), StorageError> {
        let conn = lock(&self.conn)?;
        conn.execute(
            "INSERT INTO social_preferences (id, share_history, share_stats)
             VALUES (0, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET
                share_history = excluded.share_history,
                share_stats = excluded.share_stats",
            params![
                i64::from(policy.share_history),
                i64::from(policy.share_stats)
            ],
        )
        .map_err(storage_error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::social::{
        episodes::{EpisodeInput, EpisodePlaylist},
        history::redact_for_share,
        history::{WatchHistoryEntry, WatchHistoryInput},
        recommend::{Recommendation, RecommendationInput, Vote},
        stats::ViewingStats,
    };

    fn db() -> MoviePartyDb {
        MoviePartyDb::open_in_memory().expect("in-memory database")
    }

    fn recommendation() -> Recommendation {
        let mut entry = Recommendation::new(
            RecommendationInput {
                title: "Arrival".into(),
                year: Some(2016),
                tmdb_id: Some(329_865),
                source_kind: "localFile".into(),
                media_id: Some("/Users/host/arrival.mkv".into()),
                note: Some("the sound design".into()),
            },
            "device-a",
            "Abhi",
            1_000,
        )
        .expect("valid recommendation");
        entry
            .apply_vote("device-b", 1, 2_000)
            .expect("vote recorded");
        entry
    }

    fn history() -> WatchHistoryEntry {
        WatchHistoryEntry::new(
            WatchHistoryInput {
                title: "Arrival".into(),
                year: Some(2016),
                tmdb_id: None,
                provider: Some("youtube".into()),
                source_kind: "online".into(),
                media_id: Some("/Users/host/arrival.mkv".into()),
                party_id: Some("party-1".into()),
                started_at_ms: 1_000,
                watched_ms: 6_000_000,
                duration_ms: Some(7_000_000),
            },
            "device-a",
            5_000,
        )
        .expect("valid history")
    }

    #[test]
    fn recommendations_round_trip_with_their_votes() {
        let db = db();
        let entry = recommendation();
        db.upsert_recommendation(&entry).expect("stored");
        let loaded = db.list_recommendations().expect("loaded");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0], entry);
        assert_eq!(loaded[0].vote_by("device-b"), 1);
    }

    #[test]
    fn saving_the_same_recommendation_twice_leaves_one_row() {
        let db = db();
        let entry = recommendation();
        db.upsert_recommendation(&entry).expect("stored");
        db.upsert_recommendation(&entry).expect("stored again");
        assert_eq!(db.list_recommendations().expect("loaded").len(), 1);
    }

    #[test]
    fn a_social_state_replace_lands_whole_or_not_at_all() {
        let dir = std::env::temp_dir().join(format!("mp-social-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let path = dir.join("social.db");
        let db = MoviePartyDb::open(&path).expect("file database");
        // Seed one row so a rollback is visible in the recommendations table.
        db.replace_recommendations(std::slice::from_ref(&recommendation()))
            .expect("seed");
        // A second connection removes the last table a bundle writes to, so the
        // bundle half-succeeds unless it is one transaction.
        let side = rusqlite::Connection::open(&path).expect("side connection");
        side.execute("DROP TABLE social_playlists", [])
            .expect("drop");
        drop(side);
        let playlist = EpisodePlaylist::new(
            "Season 1",
            vec![EpisodeInput {
                title: "Pilot".into(),
                source_kind: "localFile".into(),
                media_id: Some("/Users/host/s01e01.mkv".into()),
                duration_ms: Some(1_500_000),
            }],
            "device-a",
            1_000,
        )
        .expect("playlist");
        let other = Recommendation::new(
            RecommendationInput {
                title: "Moon".into(),
                year: Some(2009),
                tmdb_id: None,
                source_kind: "localFile".into(),
                media_id: None,
                note: None,
            },
            "device-a",
            "Abhi",
            2_000,
        )
        .expect("valid");
        assert!(
            db.replace_social_state(&[other], &[], &[], &[playlist])
                .is_err(),
            "a bundle that cannot be written must not report success"
        );
        let stored = db.list_recommendations().expect("still readable");
        assert_eq!(stored.len(), 1, "the failed bundle wrote nothing");
        assert_eq!(stored[0].title, "Arrival", "the previous state survived");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replacing_recommendations_drops_what_is_no_longer_listed() {
        let db = db();
        let entry = recommendation();
        db.replace_recommendations(std::slice::from_ref(&entry))
            .expect("replaced");
        assert_eq!(db.list_recommendations().expect("loaded").len(), 1);
        db.replace_recommendations(&[]).expect("cleared");
        assert!(db.list_recommendations().expect("loaded").is_empty());
    }

    #[test]
    fn a_shared_history_row_loses_its_paths_on_the_way_through_storage() {
        let db = db();
        let entry = history();
        let shared = redact_for_share(&entry).expect("shareable");
        db.upsert_watch_history(&shared).expect("stored");
        let loaded = db.list_watch_history().expect("loaded");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].media_id, None);
        assert_eq!(loaded[0].party_id, None);
        assert_eq!(loaded[0].title, "Arrival");
    }

    #[test]
    fn tombstones_are_hidden_from_the_history_list_but_kept_for_sync() {
        let db = db();
        let mut entry = history();
        entry.mark_deleted("device-a", 9_000).expect("deleted");
        db.upsert_watch_history(&entry).expect("stored");
        assert!(db.list_watch_history().expect("live").is_empty());
        let all = db
            .list_watch_history_with_tombstones()
            .expect("with tombstones");
        assert_eq!(all.len(), 1);
        assert!(all[0].deleted);
    }

    #[test]
    fn clearing_history_removes_every_row() {
        let db = db();
        db.upsert_watch_history(&history()).expect("stored");
        assert_eq!(db.clear_watch_history().expect("cleared"), 1);
        assert!(db
            .list_watch_history_with_tombstones()
            .expect("loaded")
            .is_empty());
    }

    #[test]
    fn viewing_stats_are_replaced_wholesale() {
        let db = db();
        let row = ViewingStats {
            device_id: "device-a".into(),
            display_name: "Abhi".into(),
            parties_joined: 2,
            titles_watched: 3,
            minutes_watched: 240,
            updated_at_ms: 1_000,
            updated_by_device_id: "device-a".into(),
        };
        db.replace_viewing_stats(std::slice::from_ref(&row))
            .expect("stored");
        assert_eq!(db.list_viewing_stats().expect("loaded"), vec![row.clone()]);
        db.replace_viewing_stats(&[]).expect("cleared");
        assert!(db.list_viewing_stats().expect("loaded").is_empty());
    }

    #[test]
    fn a_playlist_round_trips_in_playback_order() {
        let db = db();
        let playlist = EpisodePlaylist::new(
            "Season 1",
            vec![
                EpisodeInput {
                    title: "Pilot".into(),
                    source_kind: "localFile".into(),
                    media_id: Some("/Users/host/s01e01.mkv".into()),
                    duration_ms: Some(1_500_000),
                },
                EpisodeInput {
                    title: "Second".into(),
                    source_kind: "localFile".into(),
                    media_id: Some("/Users/host/s01e02.mkv".into()),
                    duration_ms: Some(1_400_000),
                },
            ],
            "device-a",
            1_000,
        )
        .expect("valid playlist");
        db.upsert_episode_playlist(&playlist).expect("stored");
        let loaded = db.list_episode_playlists().expect("loaded");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0], playlist);
        let titles: Vec<_> = loaded[0]
            .ordered()
            .iter()
            .map(|e| e.title.clone())
            .collect();
        assert_eq!(titles, vec!["Pilot", "Second"]);
    }

    struct ClearFixture {
        db: MoviePartyDb,
        history: Vec<WatchHistoryEntry>,
        stats: Vec<ViewingStats>,
        recommendation: Recommendation,
        playlist: EpisodePlaylist,
        policy: SharePolicy,
    }

    fn seed_clear_fixture() -> ClearFixture {
        use crate::social::search::{SearchDoc, SearchKind};
        let db = db();
        let local = history();
        let mut peer = local.clone();
        peer.history_id = "synthetic-peer-history".into();
        peer.title = "Synthetic peer title".into();
        peer.device_id = "device-peer".into();
        peer.updated_by_device_id = peer.device_id.clone();
        let recommendation = recommendation();
        db.upsert_recommendation(&recommendation).unwrap();
        let playlist = EpisodePlaylist::new("Synthetic playlist", vec![], "device-a", 4_000)
            .expect("synthetic playlist");
        db.upsert_episode_playlist(&playlist).unwrap();
        let history = vec![local, peer];
        db.replace_watch_history(&history).unwrap();
        let mut stats = vec![
            stats::compute_local(&history, "device-a", "Synthetic owner", 6_000),
            stats::compute_local(&history, "device-peer", "Synthetic peer", 6_000),
        ];
        stats.sort_by(|left, right| left.device_id.cmp(&right.device_id));
        db.replace_viewing_stats(&stats).unwrap();
        let policy = SharePolicy {
            share_history: true,
            share_stats: true,
        };
        db.save_social_share_policy(policy).unwrap();
        let docs = [
            SearchDoc {
                kind: SearchKind::History,
                document_id: history[0].history_id.clone(),
                title: history[0].title.clone(),
                note: String::new(),
                provider: String::new(),
                updated_at_ms: history[0].ended_at_ms,
            },
            SearchDoc {
                kind: SearchKind::Recommendation,
                document_id: recommendation.recommendation_id.clone(),
                title: recommendation.title.clone(),
                note: String::new(),
                provider: String::new(),
                updated_at_ms: recommendation.updated_at_ms,
            },
            SearchDoc {
                kind: SearchKind::Playlist,
                document_id: playlist.playlist_id.clone(),
                title: playlist.title.clone(),
                note: String::new(),
                provider: String::new(),
                updated_at_ms: playlist.updated_at_ms,
            },
        ];
        db.reindex_social(&docs).unwrap();
        ClearFixture {
            db,
            history,
            stats,
            recommendation,
            playlist,
            policy,
        }
    }

    #[test]
    fn m41_clear_and_consent_commit_together_preserves_independent_data() {
        use crate::social::search::SearchKind;
        let fixture = seed_clear_fixture();
        let db = &fixture.db;
        let (policy, cleared) = db
            .clear_history_and_sharing("device-a", "Synthetic owner", 7_000)
            .unwrap();
        assert!(db.list_watch_history_with_tombstones().unwrap().is_empty());
        assert_eq!(
            policy,
            SharePolicy {
                share_history: false,
                share_stats: true,
            }
        );
        assert_eq!(db.social_share_policy().unwrap(), policy);
        assert_eq!(cleared.titles_watched, 0);
        assert_eq!(cleared.minutes_watched, 0);
        assert_eq!(
            db.list_viewing_stats().unwrap(),
            vec![cleared, fixture.stats[1].clone()]
        );
        assert_eq!(db.list_recommendations().unwrap(), vec![fixture.recommendation]);
        assert_eq!(db.list_episode_playlists().unwrap(), vec![fixture.playlist]);
        assert_eq!(db.search_social("Synthetic", &[SearchKind::Playlist], 10).unwrap().len(), 1);
        assert!(db.search_social("Arrival", &[SearchKind::History], 10).unwrap().is_empty());
        assert_eq!(db.search_social("Arrival", &[SearchKind::Recommendation], 10).unwrap().len(), 1);
    }

    #[test]
    fn m41_clear_and_consent_late_transaction_failure_rolls_back_every_row() {
        use crate::social::search::SearchKind;
        let fixture = seed_clear_fixture();
        let db = &fixture.db;
        // Fail after the other destructive statements in the same transaction.
        db.fail_social_clear_write_for_test();
        let error = db.clear_history_and_sharing("device-a", "Synthetic owner", 7_000)
            .expect_err("the fixture rejects the final write");
        assert!(error.to_string().contains("owned fixture late rollback"));
        let rows = db.list_watch_history_with_tombstones().unwrap();
        assert_eq!(rows.len(), fixture.history.len());
        assert!(fixture.history.iter().all(|row| rows.contains(row)));
        assert_eq!(db.social_share_policy().unwrap(), fixture.policy);
        assert_eq!(db.list_viewing_stats().unwrap(), fixture.stats);
        assert_eq!(db.list_recommendations().unwrap(), vec![fixture.recommendation]);
        assert_eq!(db.list_episode_playlists().unwrap(), vec![fixture.playlist]);
        assert_eq!(db.search_social("Synthetic", &[SearchKind::Playlist], 10).unwrap().len(), 1);
        assert_eq!(db.search_social("Arrival", &[SearchKind::History], 10).unwrap().len(), 1);
        assert_eq!(db.search_social("Arrival", &[SearchKind::Recommendation], 10).unwrap().len(), 1);
    }

    #[test]
    fn m41_clear_without_existing_policy_does_not_enable_stats() {
        let db = db();
        let (policy, _) = db.clear_history_and_sharing("device-a", "Synthetic owner", 7_000).unwrap();
        assert_eq!(policy, SharePolicy::default());
        assert_eq!(db.social_share_policy().unwrap(), SharePolicy::default());
    }

    #[test]
    fn a_fresh_database_shares_nothing() {
        let db = db();
        assert_eq!(
            db.social_share_policy().expect("policy"),
            SharePolicy::default()
        );
    }

    #[test]
    fn the_privacy_switches_persist_and_overwrite_one_row() {
        let db = db();
        let policy = SharePolicy {
            share_history: true,
            share_stats: false,
        };
        db.save_social_share_policy(policy).expect("saved");
        assert_eq!(db.social_share_policy().expect("policy"), policy);
        let updated = SharePolicy {
            share_history: false,
            share_stats: true,
        };
        db.save_social_share_policy(updated).expect("saved again");
        assert_eq!(db.social_share_policy().expect("policy"), updated);
    }

    #[test]
    fn a_row_that_no_longer_parses_is_skipped_not_fatal() {
        let db = db();
        db.execute_sql_for_test(
            "INSERT INTO social_recommendations
                (recommendation_id, payload, deleted, updated_at_ms, created_at_ms)
             VALUES ('broken', 'not json', 0, 1, 1)",
        )
        .expect("inserted");
        db.upsert_recommendation(&recommendation()).expect("stored");
        let loaded = db.list_recommendations().expect("loaded");
        assert_eq!(loaded.len(), 1, "the good row still loads");
        assert_eq!(loaded[0].title, "Arrival");
    }

    #[test]
    fn votes_survive_a_round_trip_unchanged() {
        let db = db();
        let mut entry = recommendation();
        entry.apply_vote("device-c", -1, 3_000).expect("vote");
        db.upsert_recommendation(&entry).expect("stored");
        let loaded = db.list_recommendations().expect("loaded");
        let vote = loaded[0]
            .votes
            .iter()
            .find(|vote| vote.voter_device_id == "device-c")
            .expect("vote present");
        assert_eq!(vote.value, -1);
        assert_eq!(vote.updated_at_ms, 3_000);
        assert!(matches!(vote, Vote { value: -1, .. }));
    }
}
