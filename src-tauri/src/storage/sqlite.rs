//! Real SQLite persistence for Movie Party.
//!
//! Provides actual database storage for device identity, trusted peers,
//! room history, schedules, cache metadata, and chat messages.
//!
//! Uses rusqlite with the bundled feature for cross-platform support.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};

use super::StorageError;

#[cfg(test)]
mod upgrade_rehearsal;

const CURRENT_SCHEMA_VERSION: i32 = 13;

/// A peer key is a tailnet FQDN. Stored with the trailing dot so one device can
/// never appear twice under two spellings; every read path looks keys up this way.
fn normalise_peer_key(value: &str) -> String {
    format!("{}.", value.trim().trim_end_matches('.'))
}

/// Helper to lock a Mutex, converting PoisonError to StorageError.
fn lock_mutex<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, StorageError> {
    mutex
        .lock()
        .map_err(|e| StorageError::Sqlite(format!("lock poisoned: {e}")))
}

/// Movie Party database backed by real SQLite.
pub struct MoviePartyDb {
    pub(super) conn: Mutex<Connection>,
    #[allow(dead_code)]
    path: PathBuf,
}

/// Stored device identity metadata. The private signing material is NEVER
/// stored here — it lives in [`crate::secure::SecureKeyStore`]. This table
/// only holds the public identity and a reference to the OS-protected
/// secret entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredIdentity {
    pub device_id: String,
    pub display_name: String,
    pub public_key: String,
    pub platform: String,
    pub created_at_ms: i64,
    /// Label of the OS-protected secret entry holding the signing seed.
    pub key_label: String,
}

/// A stored schedule record.
/// camelCase on the wire — the TS contract (StoredSchedule)
/// declares camelCase fields; snake_case here would deliver undefined at
/// runtime (same class of bug as the CameraState serde fix).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSchedule {
    pub schedule_id: String,
    pub room_id: String,
    pub media_id: String,
    pub scheduled_start_utc_ms: i64,
    pub planned_preload_utc_ms: i64,
    pub guest_device_id: String,
    pub status: String,
    pub created_at_ms: i64,
}

/// A cached media entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCacheEntry {
    pub media_id: String,
    pub filename: String,
    pub file_size: u64,
    pub full_hash: String,
    pub cache_root: String,
    pub bytes_available: u64,
    pub created_at_ms: i64,
}

/// A chat message persisted locally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredChatMessage {
    pub message_id: String,
    pub room_id: String,
    pub sender: String,
    pub body: String,
    pub created_host_time_us: i64,
}

/// A persisted Provider Shared capture diagnostic.
/// camelCase on the wire — the TS contract declares camelCase fields.
/// §38: `shared_available` reflects a REAL diagnostic on THIS
/// device, never a guess.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredProviderDiagnostic {
    pub provider_id: String,
    pub display_name: String,
    pub shared_available: bool,
    pub shared_reason: String,
    pub verified_at_ms: Option<i64>,
    pub sample_seconds: u16,
}

/// A saved movie-partner friend: a chosen Tailscale tailnet peer.
/// `peer_key` is the peer's full MagicDNS name (stable across IP changes);
/// the last verified probe result is kept so the Home panel can show honest
/// connection health without re-pinging on every render.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredFriend {
    /// Full Tailscale DNS name, e.g. "rahul-mac.tailc930b7.ts.net."
    pub peer_key: String,
    pub display_name: String,
    /// Last usable Tailscale CGNAT IPv4 observed for the peer.
    pub ip: Option<String>,
    pub added_at_ms: i64,
    /// Timestamp of the last successful `tailscale ping` verification.
    pub last_verified_at_ms: Option<i64>,
    /// Path reported by the last verification (direct / relay …).
    pub last_path: Option<String>,
    /// Latency (ms) reported by the last verification.
    pub last_latency_ms: Option<u32>,
    /// Where the friend is in the external-user invitation flow:
    /// INVITED | TAILSCALE_JOINED | MOVIE_PARTY_VERIFIED. ONLINE/OFFLINE
    /// is derived live from tailnet status, never stored.
    pub connection_state: FriendConnectionState,
}

/// The persisted stage of the Tailscale friend architecture.
/// Order: INVITED → TAILSCALE_JOINED → MOVIE_PARTY_VERIFIED; ONLINE and
/// OFFLINE are transient observations derived from the live tailnet
/// status and are intentionally NOT part of this persisted enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FriendConnectionState {
    /// Accepted from a movieparty://friend invite; the friend's device
    /// has not been observed in this device's tailnet status yet.
    Invited,
    /// The expected peer answered `tailscale status` with a usable
    /// address — the friend authenticated with their own Tailscale
    /// identity and the device joined the tailnet.
    TailscaleJoined,
    /// A real `tailscale ping` verified the tunnel end-to-end.
    MoviePartyVerified,
}

impl FriendConnectionState {
    pub fn as_str(&self) -> &'static str {
        match self {
            FriendConnectionState::Invited => "INVITED",
            FriendConnectionState::TailscaleJoined => "TAILSCALE_JOINED",
            FriendConnectionState::MoviePartyVerified => "MOVIE_PARTY_VERIFIED",
        }
    }

    /// Parse the persisted label; unknown values fall back to INVITED
    /// (the honest earliest state, never a fabricated later one).
    pub fn from_persisted(value: &str) -> Self {
        match value {
            "TAILSCALE_JOINED" => FriendConnectionState::TailscaleJoined,
            "MOVIE_PARTY_VERIFIED" => FriendConnectionState::MoviePartyVerified,
            _ => FriendConnectionState::Invited,
        }
    }

    /// True once the friend's device joined the tailnet (state ≥ JOINED).
    pub fn joined(&self) -> bool {
        !matches!(self, FriendConnectionState::Invited)
    }
}

impl MoviePartyDb {
    /// Open or create the database at the given path.
    /// Runs migrations automatically and idempotently.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = path.as_ref().to_path_buf();

        // Ensure parent directory exists
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let conn = Connection::open(&path).map_err(|e| StorageError::Sqlite(e.to_string()))?;

        // WAL changes the database header persistently. Reject a newer profile
        // before changing its journal mode, and check again when migrating.
        ensure_supported_schema(&conn)?;

        // Enable WAL mode for better concurrent access
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;

        let db = Self {
            conn: Mutex::new(conn),
            path,
        };

        db.run_migrations()?;
        Ok(db)
    }

    /// Open an in-memory database for testing.
    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory().map_err(|e| StorageError::Sqlite(e.to_string()))?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let db = Self {
            conn: Mutex::new(conn),
            path: PathBuf::from(":memory:"),
        };
        db.run_migrations()?;
        Ok(db)
    }

    /// Run arbitrary SQL against the open connection.
    ///
    /// Test-only, and deliberately so: it is the only way to induce a *genuine*
    /// storage failure (drop a table, break a constraint) so a failure-path
    /// test asserts on a real error instead of a happy path dressed up as one.
    #[cfg(test)]
    pub fn execute_sql_for_test(&self, sql: &str) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute_batch(sql)
            .map_err(|e| StorageError::Sqlite(e.to_string()))
    }

    /// Get the current schema version from the database.
    pub fn schema_version(&self) -> Result<i32, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        read_schema_version(&conn)
    }

    /// Run all pending migrations.
    ///
    /// Safety properties (F51 — the previous runner could brick a database
    /// permanently, reproduced against a scratch DB):
    ///
    /// * **Atomic per step.** Each migration body *and* its `user_version`
    ///   stamp commit together in one transaction. SQLite journals both DDL
    ///   and the `user_version` header write, so an interrupt mid-step rolls
    ///   the whole step back instead of leaving a half-applied schema.
    /// * **Resumable.** The version is stamped per migration, so a crash
    ///   during step N resumes at step N rather than replaying earlier ones.
    /// * **Idempotent `ADD COLUMN`.** A database that was physically altered
    ///   but still reports the old `user_version` — precisely the
    ///   interrupted-F51 state — is detected via [`column_exists`] and
    ///   resumed, instead of failing with `duplicate column name`.
    /// * **Never downgraded.** A database written by a newer build keeps its
    ///   version; we refuse to touch it rather than rewriting it backwards.
    /// * **Errors are surfaced**, never swallowed.
    fn run_migrations(&self) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;

        // Propagate the read failure — never default it to 0. A `unwrap_or(0)`
        // here is worse than it looks: 0 is *below* every supported version, so
        // a database whose version could not be read would sail straight past
        // the `SchemaTooNew` guard below and have migrations run against a
        // schema this build does not understand. Failing loudly keeps the guard
        // meaningful.
        let current = ensure_supported_schema(&conn)?;

        for version in (current + 1)..=CURRENT_SCHEMA_VERSION {
            Self::apply_migration(&conn, version)?;
        }

        Ok(())
    }

    /// Apply exactly one forward migration and stamp its version, atomically.
    ///
    /// On failure the transaction is rolled back so the next launch retries
    /// this step from a known-good state, and the original error propagates.
    fn apply_migration(conn: &Connection, version: i32) -> Result<(), StorageError> {
        #[cfg(test)]
        upgrade_rehearsal::point(version, "before");
        exec_sql(conn, "BEGIN IMMEDIATE")?;

        let outcome = Self::apply_migration_body(conn, version)
            .and_then(|()| exec_sql(conn, &format!("PRAGMA user_version={version};")));

        match outcome {
            Ok(()) => {
                #[cfg(test)]
                upgrade_rehearsal::point(version, "in");
                exec_sql(conn, "COMMIT")?;
                #[cfg(test)]
                upgrade_rehearsal::point(version, "after");
                Ok(())
            }
            Err(error) => {
                // Discard the rollback error: the migration error is the
                // one that explains the failure.
                let _ = conn.execute_batch("ROLLBACK");
                Err(error)
            }
        }
    }

    /// The statements for a single migration version, without the version
    /// stamp or transaction handling.
    fn apply_migration_body(conn: &Connection, version: i32) -> Result<(), StorageError> {
        match version {
            1 => exec_sql(conn, MIGRATION_001),
            2 => {
                // The v1 schema declaration recorded `user_version = 1`
                // without this column, so it is added only when genuinely
                // absent (a fresh v1 table already carries it).
                if column_exists(conn, "device_identity", "key_label")? {
                    Ok(())
                } else {
                    exec_sql(conn, MIGRATION_002)
                }
            }
            3 => exec_sql(conn, MIGRATION_003),
            4 => exec_sql(conn, MIGRATION_004),
            5 => {
                // ADD COLUMN is not idempotent: guard it so an interrupted
                // step (column present, version still 4) resumes cleanly.
                if !column_exists(conn, "friends", "connection_state")? {
                    exec_sql(conn, MIGRATION_005_ADD_COLUMN)?;
                }
                // The backfill must run even when the column was already
                // present — that IS the interrupted state, where rows are
                // still on the column default.
                exec_sql(conn, MIGRATION_005_BACKFILL)
            }
            6 => {
                // Each column is guarded on its own: an interrupted v6 leaves
                // some of them present, and a blind re-run would abort the
                // whole migration on the first duplicate (see the F51 note).
                for column in [
                    "peer_device_id",
                    "public_key",
                    "trust_state",
                    "state_changed_at_ms",
                ] {
                    if !column_exists(conn, "friends", column)? {
                        exec_sql(conn, &migration_006_add_column(column))?;
                    }
                }
                exec_sql(conn, MIGRATION_006_INVITES)?;
                exec_sql(conn, MIGRATION_006_BACKFILL)
            }
            7 => {
                if !column_exists(conn, "friend_invites", "recipient_peer_key")? {
                    exec_sql(conn, MIGRATION_007_ADD_COLUMN)?;
                }
                exec_sql(conn, MIGRATION_007_INDEX)
            }
            8 => exec_sql(conn, MIGRATION_008_WATCHLIST),
            9 => exec_sql(conn, MIGRATION_009_CONTINUE_WATCHING),
            10 => exec_sql(conn, MIGRATION_010_SOCIAL),
            11 => exec_sql(conn, MIGRATION_011_MOBILE_DEVICES),
            12 => {
                // ADD COLUMN is not idempotent, so each column is guarded on its
                // own: an interrupted v12 leaves some of them present.
                for column in [
                    "acceptor_device_id",
                    "acceptor_public_key",
                    "acceptor_peer_key",
                    "acceptor_display_name",
                    "ack_at_ms",
                    "ack_attempts",
                ] {
                    if !column_exists(conn, "friend_invites", column)? {
                        exec_sql(conn, &migration_012_add_column(column))?;
                    }
                }
                exec_sql(conn, MIGRATION_012_INDEX)
            }
            13 => {
                // The supported early v1 identity-only database can have no
                // schedules table. Restore just the original scheduling
                // schema before adding v13 columns; IF NOT EXISTS never
                // replaces an existing table, index or row.
                exec_sql(conn, "CREATE TABLE IF NOT EXISTS schedules (
                    schedule_id TEXT PRIMARY KEY, room_id TEXT NOT NULL,
                    media_id TEXT NOT NULL, scheduled_start_utc_ms INTEGER NOT NULL,
                    planned_preload_utc_ms INTEGER NOT NULL, guest_device_id TEXT NOT NULL,
                    status TEXT NOT NULL DEFAULT 'Planned', created_at_ms INTEGER NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_schedules_start ON schedules(scheduled_start_utc_ms);")?;
                if !column_exists(conn, "schedules", "schedule_revision")? {
                    exec_sql(conn, "ALTER TABLE schedules ADD COLUMN schedule_revision INTEGER NOT NULL DEFAULT 0;")?;
                }
                if !column_exists(conn, "schedules", "invitation_answer")? {
                    exec_sql(
                        conn,
                        "ALTER TABLE schedules ADD COLUMN invitation_answer TEXT;",
                    )?;
                }
                // A partially prepared v13 may already have this nullable
                // column under the old stamp. Complete only a known legacy
                // answer; never overwrite an already durably recorded answer.
                exec_sql(conn, "UPDATE schedules SET invitation_answer=status WHERE invitation_answer IS NULL AND status IN ('Accepted','Declined');")?;
                if !column_exists(conn, "schedules", "schedule_call_mode")? {
                    exec_sql(
                        conn,
                        "ALTER TABLE schedules ADD COLUMN schedule_call_mode TEXT;",
                    )?;
                }
                exec_sql(conn, "CREATE TABLE IF NOT EXISTS schedule_reminder_receipts (
                    schedule_id TEXT NOT NULL, kind TEXT NOT NULL, revision INTEGER NOT NULL,
                    planned_preload_utc_ms INTEGER NOT NULL, scheduled_start_utc_ms INTEGER NOT NULL,
                    guest_device_id TEXT NOT NULL, PRIMARY KEY(schedule_id,kind)
                );
                CREATE TABLE IF NOT EXISTS watchlist_local_files (
                    entry_id TEXT PRIMARY KEY NOT NULL, payload TEXT NOT NULL
                );")
            }
            other => Err(StorageError::Sqlite(format!(
                "MP-STORE-003 unknown migration version {other}"
            ))),
        }
    }

    // ── Device Identity ────────────────────────────────────────────────────

    /// Store or update the device identity metadata.
    pub fn upsert_identity(&self, identity: &StoredIdentity) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "INSERT OR REPLACE INTO device_identity (device_id, display_name, public_key, platform, created_at_ms, key_label)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                identity.device_id,
                identity.display_name,
                identity.public_key,
                identity.platform,
                identity.created_at_ms,
                identity.key_label,
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// Rename only the current verified identity. The same deterministic
    /// selection as get_identity is checked inside the atomic UPDATE, so
    /// stale runtime state cannot recreate a missing row, overwrite a changed
    /// public key or update a superseded identity. In particular, preserve
    /// the stored protected-store reference and original creation metadata.
    pub(crate) fn rename_current_identity(
        &self,
        device_id: &str,
        public_key: &str,
        display_name: &str,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let changed = conn
            .execute(
                "UPDATE device_identity SET display_name = ?3
                 WHERE device_id = ?1 AND public_key = ?2
                   AND device_id = (SELECT device_id FROM device_identity
                                    ORDER BY created_at_ms DESC, device_id ASC LIMIT 1)",
                params![device_id, public_key, display_name],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        if changed != 1 {
            return Err(StorageError::Sqlite(
                "current device identity no longer matches".to_owned(),
            ));
        }
        Ok(())
    }

    /// Retrieve the stored device identity metadata, if any.
    ///
    /// Deterministic: the table is meant to hold exactly one row, but a failed
    /// rotation delete can leave two, and an unordered `LIMIT 1` then returns
    /// whichever row SQLite happens to visit first. That is how a stale identity
    /// could be silently resurrected after a rotation. Newest first, with
    /// `device_id` as a stable tie-break for two rows written in the same
    /// millisecond.
    pub fn get_identity(&self) -> Result<Option<StoredIdentity>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT device_id, display_name, public_key, platform, created_at_ms, key_label
                 FROM device_identity
                 ORDER BY created_at_ms DESC, device_id ASC
                 LIMIT 1",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        match stmt.query_row([], |row| {
            Ok(StoredIdentity {
                device_id: row.get(0)?,
                display_name: row.get(1)?,
                public_key: row.get(2)?,
                platform: row.get(3)?,
                created_at_ms: row.get(4)?,
                key_label: row.get(5)?,
            })
        }) {
            Ok(identity) => Ok(Some(identity)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(StorageError::Sqlite(e.to_string())),
        }
    }

    /// Remove the stored identity metadata (used on coherent rotation so the
    /// new device identity becomes the single source of truth).
    pub fn delete_identity(&self) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute("DELETE FROM device_identity", [])
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    // ── Schedules ──────────────────────────────────────────────────────────

    /// Insert a new schedule. A tombstoned (`Deleted`) or otherwise final id
    /// is never resurrected: re-inserting the same id after a delete is
    /// refused, so a stale `ScheduleCreate` replay cannot undo a deletion.
    pub fn insert_schedule(&self, schedule: &StoredSchedule) -> Result<(), StorageError> {
        self.insert_schedule_with_mode(schedule, None)
    }
    pub(crate) fn insert_schedule_with_mode(
        &self,
        schedule: &StoredSchedule,
        mode: Option<&str>,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "INSERT OR IGNORE INTO schedules
             (schedule_id, room_id, media_id, scheduled_start_utc_ms, planned_preload_utc_ms,
              guest_device_id, status, created_at_ms, schedule_call_mode)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                schedule.schedule_id,
                schedule.room_id,
                schedule.media_id,
                schedule.scheduled_start_utc_ms,
                schedule.planned_preload_utc_ms,
                schedule.guest_device_id,
                schedule.status,
                schedule.created_at_ms,
                mode,
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// List all schedules.
    pub fn list_schedules(&self) -> Result<Vec<StoredSchedule>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT schedule_id, room_id, media_id, scheduled_start_utc_ms,
                        planned_preload_utc_ms, guest_device_id, status, created_at_ms
                 FROM schedules \
                 WHERE status != 'Deleted' \
                 ORDER BY scheduled_start_utc_ms",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(StoredSchedule {
                    schedule_id: row.get(0)?,
                    room_id: row.get(1)?,
                    media_id: row.get(2)?,
                    scheduled_start_utc_ms: row.get(3)?,
                    planned_preload_utc_ms: row.get(4)?,
                    guest_device_id: row.get(5)?,
                    status: row.get(6)?,
                    created_at_ms: row.get(7)?,
                })
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut schedules = Vec::new();
        for row in rows {
            schedules.push(row.map_err(|e| StorageError::Sqlite(e.to_string()))?);
        }
        Ok(schedules)
    }

    /// Persist one watchlist entry, replacing the stored row wholesale.
    ///
    /// Merging happens before this call; the database stores the winning row
    /// only. The caller owns the clock, so the payload keeps the peer's stamps.
    pub fn upsert_watchlist_entry(
        &self,
        entry: &crate::watchlist::WatchlistEntry,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        Self::write_watchlist_entry(&conn, entry)
    }

    fn write_watchlist_entry(
        conn: &Connection,
        entry: &crate::watchlist::WatchlistEntry,
    ) -> Result<(), StorageError> {
        let payload =
            serde_json::to_string(entry).map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let existing: Option<String> = conn
            .query_row(
                "SELECT payload FROM watchlist_entries WHERE entry_id=?1",
                params![entry.entry_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        if let Some(previous) = existing.and_then(|payload| {
            serde_json::from_str::<crate::watchlist::WatchlistEntry>(&payload).ok()
        }) {
            if !crate::watchlist::supersedes(entry, &previous) {
                return Ok(());
            }
        }
        conn.execute(
            "INSERT INTO watchlist_entries
                (entry_id, payload, priority, watched, deleted, updated_at_ms, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(entry_id) DO UPDATE SET
                payload = excluded.payload,
                priority = excluded.priority,
                watched = excluded.watched,
                deleted = excluded.deleted,
                updated_at_ms = excluded.updated_at_ms,
                created_at_ms = excluded.created_at_ms",
            params![
                entry.entry_id,
                payload,
                entry.priority as i64,
                i64::from(entry.watched),
                i64::from(entry.deleted),
                entry.updated_at_ms,
                entry.created_at_ms,
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// Read the whole watchlist in display order (priority, then age).
    ///
    /// A row whose payload no longer parses is skipped rather than failing the
    /// list: one corrupt row must not hide the rest of the list.
    pub fn list_watchlist_entries(
        &self,
    ) -> Result<Vec<crate::watchlist::WatchlistEntry>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        Self::read_watchlist_entries(&conn)
    }

    /// User/runtime projection requires a complete readable list. The lower
    /// level recovery accessor remains able to recover valid rows beside a
    /// corrupt payload, without pretending that partial list is authoritative.
    pub(crate) fn list_watchlist_entries_checked(
        &self,
    ) -> Result<Vec<crate::watchlist::WatchlistEntry>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let entries = Self::read_watchlist_entries(&conn)?;
        let durable: i64 = conn
            .query_row("SELECT COUNT(*) FROM watchlist_entries", [], |row| {
                row.get(0)
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        if usize::try_from(durable).ok() != Some(entries.len()) {
            return Err(StorageError::Sqlite(
                "watchlist contains unreadable retained rows".into(),
            ));
        }
        Ok(entries)
    }

    fn read_watchlist_entries(
        conn: &Connection,
    ) -> Result<Vec<crate::watchlist::WatchlistEntry>, StorageError> {
        let mut stmt = conn
            .prepare(
                "SELECT payload FROM watchlist_entries
                 ORDER BY deleted ASC, priority DESC, created_at_ms ASC, entry_id ASC",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut entries = Vec::new();
        let mut corrupt = false;
        for row in rows {
            let payload = row.map_err(|e| StorageError::Sqlite(e.to_string()))?;
            if let Ok(entry) = serde_json::from_str::<crate::watchlist::WatchlistEntry>(&payload) {
                entries.push(entry);
            } else {
                corrupt = true;
            }
        }
        if corrupt && entries.is_empty() {
            return Err(StorageError::Sqlite(
                "watchlist retained rows are unreadable".into(),
            ));
        }
        Ok(entries)
    }

    /// Merge and persist one complete peer frame while the same SQLite
    /// transaction owns its base rows. Failure rolls back all writes.
    pub(crate) fn merge_watchlist_entries(
        &self,
        incoming: &[crate::watchlist::WatchlistEntry],
    ) -> Result<Vec<crate::watchlist::WatchlistEntry>, StorageError> {
        self.merge_watchlist_entries_owned(incoming, || true)
    }

    pub(crate) fn merge_watchlist_entries_owned(
        &self,
        incoming: &[crate::watchlist::WatchlistEntry],
        owns: impl FnOnce() -> bool,
    ) -> Result<Vec<crate::watchlist::WatchlistEntry>, StorageError> {
        self.change_watchlist_entries(
            |local| {
                let (merged, report) = crate::watchlist::merge_lists(local, incoming);
                if report.rejected != 0 {
                    return Err(crate::watchlist::WatchlistError::InvalidPage);
                }
                *local = merged;
                Ok(())
            },
            owns,
        )
    }

    /// The policy, changed rows and returned durable order share one real
    /// SQLite transaction. No partial rank update or disappearing overflow.
    pub(crate) fn change_watchlist_entries(
        &self,
        change: impl FnOnce(
            &mut Vec<crate::watchlist::WatchlistEntry>,
        ) -> Result<(), crate::watchlist::WatchlistError>,
        owns: impl FnOnce() -> bool,
    ) -> Result<Vec<crate::watchlist::WatchlistEntry>, StorageError> {
        self.change_watchlist_entries_with_file(
            |rows| {
                change(rows)?;
                Ok(None)
            },
            owns,
        )
    }

    pub(crate) fn change_watchlist_entries_with_file(
        &self,
        change: impl FnOnce(
            &mut Vec<crate::watchlist::WatchlistEntry>,
        ) -> Result<
            Option<crate::watchlist::LocalAssociation>,
            crate::watchlist::WatchlistError,
        >,
        owns: impl FnOnce() -> bool,
    ) -> Result<Vec<crate::watchlist::WatchlistEntry>, StorageError> {
        let mut conn = lock_mutex(&self.conn)?;
        let tx = conn
            .transaction()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let before = Self::read_watchlist_entries(&tx)?;
        // A corrupt payload can still be retained for repair, but must not be
        // counted as an empty library or overwritten by a blind mutation.
        let durable: i64 = tx
            .query_row("SELECT COUNT(*) FROM watchlist_entries", [], |row| {
                row.get(0)
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        if usize::try_from(durable).ok() != Some(before.len()) {
            return Err(StorageError::Sqlite(
                "watchlist contains unreadable retained rows".into(),
            ));
        }
        let mut after = before.clone();
        let local_file = change(&mut after)?;
        if after.len() > crate::watchlist::MAX_RETAINED_WATCHLIST_ENTRIES
            && after.len() > before.len()
        {
            return Err(crate::watchlist::WatchlistError::RetainedCapacity.into());
        }
        let by_id: std::collections::BTreeMap<_, _> = before
            .iter()
            .map(|row| (row.entry_id.as_str(), row))
            .collect();
        for row in &after {
            if by_id
                .get(row.entry_id.as_str())
                .is_none_or(|prior| *prior != row)
            {
                crate::watchlist::validate_entry(row)?;
                Self::write_watchlist_entry(&tx, row)?;
                // Invalidation is local-only and transactional. A later
                // restore of the shared title cannot revive a stale path.
                if row.deleted
                    || by_id.get(row.entry_id.as_str()).is_some_and(|previous| {
                        crate::watchlist::association_key(previous)
                            != crate::watchlist::association_key(row)
                    })
                {
                    tx.execute(
                        "DELETE FROM watchlist_local_files WHERE entry_id=?1",
                        params![row.entry_id],
                    )
                    .map_err(|e| StorageError::Sqlite(e.to_string()))?;
                }
            }
        }
        if let Some(file) = local_file {
            if !after.iter().any(|entry| {
                entry.entry_id == file.entry_id
                    && !entry.deleted
                    && crate::watchlist::association_key(entry) == file.metadata
            }) {
                return Err(crate::watchlist::WatchlistError::InvalidPage.into());
            }
            let payload =
                serde_json::to_string(&file).map_err(|e| StorageError::Sqlite(e.to_string()))?;
            tx.execute("INSERT INTO watchlist_local_files(entry_id,payload)VALUES(?1,?2) ON CONFLICT(entry_id) DO UPDATE SET payload=excluded.payload",
                params![file.entry_id,payload]).map_err(|e|StorageError::Sqlite(e.to_string()))?;
        }
        let persisted = Self::read_watchlist_entries(&tx)?;
        if !owns() {
            return Err(StorageError::RetiredWatchlist);
        }
        tx.commit()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(persisted)
    }

    pub(crate) fn watchlist_local_file(
        &self,
        id: &str,
    ) -> Result<Option<crate::watchlist::LocalAssociation>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let payload: Option<String> = conn
            .query_row(
                "SELECT payload FROM watchlist_local_files WHERE entry_id=?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        payload
            .map(|p| serde_json::from_str(&p).map_err(|e| StorageError::Sqlite(e.to_string())))
            .transpose()
    }

    // ── Mobile companion devices (M14) ─────────────────────────────────────

    /// Store a paired phone. Pairing is the only writer: the row carries the
    /// token digest, so it is written or replaced as a whole. The pairing time
    /// is kept on conflict; the device's own clock never moves it.
    pub fn upsert_mobile_device(
        &self,
        device: &crate::mobile::PairedDevice,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "INSERT INTO mobile_devices
                (device_id, name, platform, token_hash, capabilities, created_at_ms, last_seen_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(device_id) DO UPDATE SET
                name = excluded.name,
                platform = excluded.platform,
                token_hash = excluded.token_hash,
                capabilities = excluded.capabilities,
                last_seen_at_ms = excluded.last_seen_at_ms",
            params![
                device.device_id,
                device.name,
                device.platform,
                device.token_hash,
                device.capabilities as i64,
                device.created_at_ms,
                device.last_seen_at_ms,
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    pub fn list_mobile_devices(&self) -> Result<Vec<crate::mobile::PairedDevice>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT device_id, name, platform, token_hash, capabilities,
                        created_at_ms, last_seen_at_ms
                 FROM mobile_devices
                 ORDER BY created_at_ms ASC, device_id ASC",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([], mobile_device_from_row)
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| StorageError::Sqlite(e.to_string()))
    }

    /// The credential check: the caller hashes the presented token and asks for
    /// the device that owns that digest. A revoked device simply has no row.
    pub fn mobile_device_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<crate::mobile::PairedDevice>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.query_row(
            "SELECT device_id, name, platform, token_hash, capabilities,
                    created_at_ms, last_seen_at_ms
             FROM mobile_devices WHERE token_hash = ?1",
            params![token_hash],
            mobile_device_from_row,
        )
        .optional()
        .map_err(|e| StorageError::Sqlite(e.to_string()))
    }

    /// Narrow or widen what one device may do. Unknown bits are the caller's
    /// job to drop; this stores the mask it is given.
    pub fn set_mobile_device_capabilities(
        &self,
        device_id: &str,
        capabilities: u8,
    ) -> Result<bool, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let changed = conn
            .execute(
                "UPDATE mobile_devices SET capabilities = ?2 WHERE device_id = ?1",
                params![device_id, capabilities as i64],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(changed > 0)
    }

    pub fn touch_mobile_device(&self, device_id: &str, now_ms: i64) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "UPDATE mobile_devices SET last_seen_at_ms = ?2 WHERE device_id = ?1",
            params![device_id, now_ms],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// Revocation is a delete, not a tombstone: nothing has to be replicated to
    /// a peer, and a deleted row cannot authenticate.
    pub fn delete_mobile_device(&self, device_id: &str) -> Result<bool, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let removed = conn
            .execute(
                "DELETE FROM mobile_devices WHERE device_id = ?1",
                params![device_id],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(removed > 0)
    }

    pub fn purge_mobile_devices_before(&self, cutoff_ms: i64) -> Result<usize, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "DELETE FROM mobile_devices WHERE last_seen_at_ms < ?1",
            params![cutoff_ms],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))
    }

    /// Remove rows permanently (retention cleanup, not a user deletion — user
    /// deletions are tombstones so peers learn about them).
    pub fn delete_watchlist_entries_by_ids(
        &self,
        entry_ids: &[String],
    ) -> Result<usize, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut removed = 0;
        for entry_id in entry_ids {
            removed += conn
                .execute(
                    "DELETE FROM watchlist_entries WHERE entry_id = ?1",
                    params![entry_id],
                )
                .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        }
        Ok(removed)
    }

    /// Delete every stored watchlist row, including tombstones.
    pub fn clear_watchlist(&self) -> Result<(), StorageError> {
        let mut conn = lock_mutex(&self.conn)?;
        let tx = conn
            .transaction()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        tx.execute("DELETE FROM watchlist_entries", [])
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        tx.execute("DELETE FROM watchlist_local_files", [])
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        tx.commit()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// M9B: record (or refresh) an interrupted party for Continue watching.
    pub fn upsert_continue_watching(
        &self,
        candidate: &crate::continue_watching::ContinueCandidate,
    ) -> Result<(), StorageError> {
        let payload =
            serde_json::to_string(candidate).map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "INSERT INTO continue_watching (session_id, payload, updated_at_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET
                payload = excluded.payload,
                updated_at_ms = excluded.updated_at_ms
             WHERE excluded.updated_at_ms >= continue_watching.updated_at_ms",
            params![candidate.session_id, payload, candidate.updated_at_ms],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// Atomic ordinary history write and existing shelf prune. Return the
    /// exact row census before the same transaction commits, so a failed
    /// mutation cannot widen the worker's bounded terminal ownership set.
    pub(crate) fn save_continue_watching_with_census(
        &self,
        candidate: &crate::continue_watching::ContinueCandidate,
        keep: usize,
    ) -> Result<(bool, Vec<(String, i64)>), StorageError> {
        let payload =
            serde_json::to_string(candidate).map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut conn = lock_mutex(&self.conn)?;
        let tx = conn
            .transaction()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let changed = tx
            .execute(
                "INSERT INTO continue_watching (session_id, payload, updated_at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(session_id) DO UPDATE SET
                    payload = excluded.payload,
                    updated_at_ms = excluded.updated_at_ms
                 WHERE excluded.updated_at_ms >= continue_watching.updated_at_ms",
                params![candidate.session_id, payload, candidate.updated_at_ms],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?
            != 0;
        tx.execute(
            "DELETE FROM continue_watching WHERE session_id NOT IN (
                SELECT session_id FROM continue_watching
                ORDER BY updated_at_ms DESC LIMIT ?1
             )",
            params![keep as i64],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = Self::history_census_on(&tx)?;
        tx.commit()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok((changed, rows))
    }

    fn history_census_on(conn: &Connection) -> Result<Vec<(String, i64)>, StorageError> {
        let mut stmt = conn
            .prepare("SELECT session_id, updated_at_ms FROM continue_watching ORDER BY session_id LIMIT ?1")
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map(
                [(crate::continue_watching::MAX_RECORDED_SESSIONS + 1) as i64],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| StorageError::Sqlite(e.to_string()))
    }

    pub(crate) fn continue_watching_census(&self) -> Result<Vec<(String, i64)>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        Self::history_census_on(&conn)
    }

    /// Clear only the last current watched checkpoint on confirmed natural
    /// completion, not a newer concurrent/history row for the same source.
    pub fn delete_continue_watching_checkpoint(
        &self,
        session_id: &str,
        updated_at_ms: i64,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "DELETE FROM continue_watching WHERE session_id=?1 AND updated_at_ms=?2",
            params![session_id, updated_at_ms],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// A proven EOF retires the same history session's own prior checkpoints,
    /// including a last write that failed or was coalesced. A newer row survives.
    pub(crate) fn delete_continue_watching_through(
        &self,
        session_id: &str,
        updated_at_ms: i64,
    ) -> Result<Vec<(String, i64)>, StorageError> {
        let mut conn = lock_mutex(&self.conn)?;
        let tx = conn
            .transaction()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        tx.execute(
            "DELETE FROM continue_watching WHERE session_id=?1 AND updated_at_ms<=?2",
            params![session_id, updated_at_ms],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = Self::history_census_on(&tx)?;
        tx.commit()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(rows)
    }

    /// Every recorded session, newest first. An unreadable row is an explicit failure, not an empty or partial success.
    pub fn list_continue_watching(
        &self,
    ) -> Result<Vec<crate::continue_watching::ContinueCandidate>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare("SELECT payload FROM continue_watching ORDER BY updated_at_ms DESC")
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut candidates = Vec::new();
        for row in rows {
            let payload = row.map_err(|e| StorageError::Sqlite(e.to_string()))?;
            let candidate =
                serde_json::from_str::<crate::continue_watching::ContinueCandidate>(&payload)
                    .map_err(|_| {
                        StorageError::Sqlite("continue watching contains unreadable rows".into())
                    })?;
            candidates.push(candidate);
        }
        Ok(candidates)
    }

    /// Drop one recorded session (user dismissed it or resumed it).
    pub fn delete_continue_watching(&self, session_id: &str) -> Result<bool, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let removed = conn
            .execute(
                "DELETE FROM continue_watching WHERE session_id = ?1",
                params![session_id],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(removed > 0)
    }

    /// Keep only the newest `keep` recorded sessions.
    pub fn prune_continue_watching(&self, keep: usize) -> Result<usize, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let removed = conn
            .execute(
                "DELETE FROM continue_watching WHERE session_id NOT IN (
                    SELECT session_id FROM continue_watching
                    ORDER BY updated_at_ms DESC LIMIT ?1
                 )",
                params![keep as i64],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(removed)
    }

    /// Delete every recorded session (history deletion).
    pub fn clear_continue_watching(&self) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute("DELETE FROM continue_watching", [])
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// Upsert a Provider Shared capture diagnostic. The row is
    /// the empirical record for §38 — `shared_available` is true
    /// ONLY when a real diagnostic verified capture on this device.
    pub fn upsert_provider_diagnostic(
        &self,
        diagnostic: &StoredProviderDiagnostic,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "INSERT INTO providers (provider_id, display_name, shared_available, shared_reason, verified_at_ms, sample_seconds)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(provider_id) DO UPDATE SET
                display_name = excluded.display_name,
                shared_available = excluded.shared_available,
                shared_reason = excluded.shared_reason,
                verified_at_ms = excluded.verified_at_ms,
                sample_seconds = excluded.sample_seconds",
            rusqlite::params![
                diagnostic.provider_id,
                diagnostic.display_name,
                i64::from(diagnostic.shared_available),
                diagnostic.shared_reason,
                diagnostic.verified_at_ms,
                i64::from(diagnostic.sample_seconds),
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// All persisted diagnostics keyed by provider ID.
    pub fn list_provider_diagnostics(&self) -> Result<Vec<StoredProviderDiagnostic>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT provider_id, display_name, shared_available, shared_reason,
                        verified_at_ms, sample_seconds
                 FROM providers ORDER BY provider_id",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(StoredProviderDiagnostic {
                    provider_id: row.get(0)?,
                    display_name: row.get(1)?,
                    shared_available: row.get::<_, i64>(2)? != 0,
                    shared_reason: row.get(3)?,
                    verified_at_ms: row.get(4)?,
                    sample_seconds: row.get::<_, i64>(5)?.clamp(0, u16::MAX as i64) as u16,
                })
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut diagnostics = Vec::new();
        for row in rows {
            diagnostics.push(row.map_err(|e| StorageError::Sqlite(e.to_string()))?);
        }
        Ok(diagnostics)
    }

    // ── Friends (saved movie partners) ─────────────────────────────────────

    /// Upsert a friend. The peer key (full MagicDNS name) is the identity;
    /// re-adding the same peer refreshes its cached observations. The
    /// persisted connection_state follows the incoming record (invites
    /// write INVITED; a live tailnet observation writes TAILSCALE_JOINED).
    pub fn upsert_friend(&self, friend: &StoredFriend) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "INSERT INTO friends (peer_key, display_name, ip, added_at_ms, last_verified_at_ms, last_path, last_latency_ms, connection_state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(peer_key) DO UPDATE SET
                display_name = excluded.display_name,
                ip = excluded.ip,
                last_verified_at_ms = excluded.last_verified_at_ms,
                last_path = excluded.last_path,
                last_latency_ms = excluded.last_latency_ms,
                connection_state = excluded.connection_state",
            rusqlite::params![
                friend.peer_key,
                friend.display_name,
                friend.ip,
                friend.added_at_ms,
                friend.last_verified_at_ms,
                friend.last_path,
                friend.last_latency_ms.map(|v| v as i64),
                friend.connection_state.as_str(),
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// Update only the cached verification result of a saved friend.
    /// A successful verification (verified_at_ms present) also promotes
    /// the persisted state to MOVIE_PARTY_VERIFIED; a failed one keeps
    /// TAILSCALE_JOINED (the peer joined, the tunnel just didn't answer).
    pub fn update_friend_verification(
        &self,
        peer_key: &str,
        ip: Option<&str>,
        verified_at_ms: Option<i64>,
        path: Option<&str>,
        latency_ms: Option<u32>,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "UPDATE friends
             SET ip = COALESCE(?2, ip),
                 last_verified_at_ms = ?3,
                 last_path = ?4,
                 last_latency_ms = ?5,
                 connection_state = CASE
                     WHEN ?3 IS NOT NULL THEN 'MOVIE_PARTY_VERIFIED'
                     -- Promotion needs NEW evidence. `COALESCE(?2, ip)` let a
                     -- failed probe (ip NULL) promote off the address left behind
                     -- by an earlier one, so a friend could read as on-network
                     -- while every current check against them was failing.
                     WHEN ?2 IS NOT NULL AND connection_state = 'INVITED' THEN 'TAILSCALE_JOINED'
                     ELSE connection_state END
             WHERE peer_key = ?1",
            rusqlite::params![
                peer_key,
                ip,
                verified_at_ms,
                path,
                latency_ms.map(|v| v as i64),
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// Promote a friend's persisted state after a live tailnet
    /// observation (the friend's device joined the tailnet). Never
    /// demotes MOVIE_PARTY_VERIFIED and refreshes the cached IP.
    pub fn mark_friend_joined(&self, peer_key: &str, ip: &str) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "UPDATE friends
             SET ip = ?2,
                 connection_state = CASE
                     WHEN connection_state = 'MOVIE_PARTY_VERIFIED' THEN 'MOVIE_PARTY_VERIFIED'
                     ELSE 'TAILSCALE_JOINED' END
             WHERE peer_key = ?1",
            rusqlite::params![peer_key, ip],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// All saved friends, ordered by display name.
    pub fn list_friends(&self) -> Result<Vec<StoredFriend>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT peer_key, display_name, ip, added_at_ms,
                        last_verified_at_ms, last_path, last_latency_ms, connection_state
                 FROM friends ORDER BY display_name",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(StoredFriend {
                    peer_key: row.get(0)?,
                    display_name: row.get(1)?,
                    ip: row.get(2)?,
                    added_at_ms: row.get(3)?,
                    last_verified_at_ms: row.get(4)?,
                    last_path: row.get(5)?,
                    last_latency_ms: row
                        .get::<_, Option<i64>>(6)?
                        .map(|v| v.clamp(0, u32::MAX as i64) as u32),
                    connection_state: row
                        .get::<_, String>(7)
                        .map(|value| FriendConnectionState::from_persisted(&value))?,
                })
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut friends = Vec::new();
        for row in rows {
            friends.push(row.map_err(|e| StorageError::Sqlite(e.to_string()))?);
        }
        Ok(friends)
    }

    /// Remove a saved friend by peer key.
    pub fn delete_friend(&self, peer_key: &str) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute("DELETE FROM friends WHERE peer_key = ?1", [peer_key])
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    // ── Friendship lifecycle (v6) ──────────────────────────────────────────

    /// Bind a friend row to the peer's device identity. Friendship is a claim
    /// about a key; `peer_key` alone is a DNS name the other side can rename, and
    /// `display_name` is text anyone can type.
    pub fn set_friend_identity(
        &self,
        peer_key: &str,
        peer_device_id: &str,
        public_key: &str,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "UPDATE friends SET peer_device_id = ?2, public_key = ?3 WHERE peer_key = ?1",
            params![peer_key, peer_device_id, public_key],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// Move a friend along the lifecycle. `changed_at_ms` is stored so the UI can
    /// say when a state began rather than guessing from `added_at_ms`.
    pub fn set_friend_trust_state(
        &self,
        peer_key: &str,
        state: crate::friends::FriendshipState,
        changed_at_ms: i64,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "UPDATE friends SET trust_state = ?2, state_changed_at_ms = ?3 WHERE peer_key = ?1",
            params![peer_key, state.as_str(), changed_at_ms],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// What we believe about an identity, looked up by device id **or** key. A
    /// peer that reinstalls and gets a new device id is still the same key, and a
    /// block that could be evaded by reinstalling is not a block.
    pub fn trust_for_identity(
        &self,
        peer_device_id: &str,
        public_key: &str,
    ) -> Result<Option<crate::friends::FriendshipState>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT trust_state FROM friends
                 WHERE peer_device_id = ?1 OR public_key = ?2 LIMIT 1",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let found = stmt
            .query_map(params![peer_device_id, public_key], |row| {
                row.get::<_, Option<String>>(0)
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?
            .next()
            .transpose()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        match found.flatten() {
            // A row with no trust state cannot exist after the v6 backfill, but
            // reading one as `NOT_FRIENDS` is the only safe answer if it does.
            Some(value) => crate::friends::FriendshipState::parse(&value)
                .ok()
                .map_or(Ok(None), |state| Ok(Some(state))),
            None => Ok(None),
        }
    }

    /// The trust state of the friend saved under `peer_key`, for callers that
    /// hold the name rather than the device identity.
    pub fn friend_trust_state(
        &self,
        peer_key: &str,
    ) -> Result<Option<crate::friends::FriendshipState>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let value = conn
            .query_row(
                "SELECT trust_state FROM friends WHERE peer_key = ?1",
                params![peer_key],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?
            .flatten();
        match value {
            Some(value) => crate::friends::FriendshipState::parse(&value)
                .map(Some)
                .map_err(|_| StorageError::Sqlite(format!("MP-STORE-004 {value}"))),
            None => Ok(None),
        }
    }

    /// The cryptographic identity bound to a saved friend by Batch 8's
    /// acceptance, when there is one. The wizard needs it twice over: to match
    /// the device that just completed a Movie Party handshake against this
    /// friend, and to print the fingerprint they can read back.
    pub fn friend_identity_for_peer(
        &self,
        peer_key: &str,
    ) -> Result<Option<(String, String)>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let found = conn
            .query_row(
                "SELECT peer_device_id, public_key FROM friends WHERE peer_key = ?1 LIMIT 1",
                params![peer_key],
                |row| {
                    let device: Option<String> = row.get(0)?;
                    let key: Option<String> = row.get(1)?;
                    Ok((device, key))
                },
            )
            .optional()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?
            .and_then(|(device, key)| match (device, key) {
                (Some(device), Some(key))
                    if !device.trim().is_empty() && !key.trim().is_empty() =>
                {
                    Some((device, key))
                }
                _ => None,
            });
        Ok(found)
    }

    /// The inverse lookup: which saved friend owns this device id. Used by the
    /// host when a guest authenticates, so a handshake can be credited to the
    /// right friendship rather than to whoever is first in the list.
    pub fn friend_key_for_device(
        &self,
        peer_device_id: &str,
    ) -> Result<Option<String>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let found = conn
            .query_row(
                "SELECT peer_key FROM friends WHERE peer_device_id = ?1 LIMIT 1",
                params![peer_device_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(found)
    }

    /// Record an invitation we issued or received. The nonce is the primary key,
    /// which is what makes single-use a property of the storage rather than a
    /// promise made in memory.
    pub fn record_friend_invite(
        &self,
        invite: &crate::friends::FriendInvite,
        direction: &str,
        now_ms: i64,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "INSERT INTO friend_invites
                (nonce, direction, peer_device_id, public_key, peer_key, display_name,
                 issued_at_ms, expires_at_ms, outcome, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'PENDING', ?9)
             ON CONFLICT(nonce) DO UPDATE SET updated_at_ms = excluded.updated_at_ms",
            params![
                invite.nonce,
                direction,
                invite.from_device_id,
                invite.from_public_key,
                invite.from_peer_key,
                invite.from_display_name,
                invite.issued_at_ms,
                invite.expires_at_ms,
                now_ms
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// Settle an invitation exactly once. Returns false when it is already
    /// settled, so a second acceptance cannot take effect.
    pub fn settle_friend_invite(
        &self,
        nonce: &str,
        outcome: &str,
        now_ms: i64,
    ) -> Result<bool, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let changed = conn
            .execute(
                "UPDATE friend_invites SET outcome = ?2, updated_at_ms = ?3
                 WHERE nonce = ?1 AND outcome = 'PENDING'",
                params![nonce, outcome, now_ms],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(changed == 1)
    }

    pub fn friend_invite_outcome(&self, nonce: &str) -> Result<Option<String>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        Ok(conn
            .query_row(
                "SELECT outcome FROM friend_invites WHERE nonce = ?1",
                [nonce],
                |row| row.get::<_, String>(0),
            )
            .ok())
    }

    /// Records who an issued invitation was handed to. The invite itself only
    /// names its sender, so without this the ledger cannot answer "have I
    /// already asked this friend?" — which is what makes the wizard's duplicate
    /// state a stored fact rather than an inference from a trust column.
    pub fn set_invite_recipient(
        &self,
        nonce: &str,
        recipient_peer_key: &str,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let changed = conn
            .execute(
                "UPDATE friend_invites SET recipient_peer_key = ?2
                 WHERE nonce = ?1 AND direction = 'SENT'",
                params![nonce, recipient_peer_key],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        if changed == 0 {
            return Err(StorageError::Sqlite(format!(
                "MP-STORE-004 no sent invitation with nonce {nonce} to attribute"
            )));
        }
        Ok(())
    }

    /// The nonce of an outstanding invitation we issued to this peer and they
    /// have neither accepted nor let expire. `None` means no request is on file,
    /// so the wizard only reports a duplicate when one actually exists.
    pub fn pending_sent_invite_for_recipient(
        &self,
        recipient_peer_key: &str,
        now_ms: i64,
    ) -> Result<Option<String>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT nonce FROM friend_invites
                 WHERE direction = 'SENT' AND outcome = 'PENDING'
                   AND recipient_peer_key = ?1 AND expires_at_ms > ?2
                 ORDER BY issued_at_ms LIMIT 1",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let found = stmt
            .query_map(params![recipient_peer_key, now_ms], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?
            .next()
            .transpose()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(found)
    }

    /// Invitations addressed to us that are still waiting on a decision.
    /// Invitations addressed to this device that still await a decision. This is
    /// the restart-safe incoming queue: it does not depend on the original link
    /// still being at hand, and it never includes an answered invitation.
    pub fn pending_friend_invites(&self, now_ms: i64) -> Result<Vec<PendingInvite>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT nonce, COALESCE(peer_device_id, ''), COALESCE(public_key, ''),
                        COALESCE(peer_key, ''), COALESCE(display_name, ''),
                        issued_at_ms, expires_at_ms
                 FROM friend_invites
                 WHERE direction = 'RECEIVED' AND outcome = 'PENDING' AND expires_at_ms > ?1
                 ORDER BY issued_at_ms",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([now_ms], |row| {
                Ok(PendingInvite {
                    nonce: row.get(0)?,
                    device_id: row.get(1)?,
                    public_key: row.get(2)?,
                    peer_key: row.get(3)?,
                    display_name: row.get(4)?,
                    issued_at_ms: row.get(5)?,
                    expires_at_ms: row.get(6)?,
                })
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut pending = Vec::new();
        for row in rows {
            pending.push(row.map_err(|e| StorageError::Sqlite(e.to_string()))?);
        }
        Ok(pending)
    }

    /// Invitations this device issued that nobody has answered yet. Their state
    /// is "link created", never "delivered": without a server there is no
    /// acknowledgement to claim until the other device accepts on its own.
    pub fn outgoing_friend_invites(
        &self,
        now_ms: i64,
    ) -> Result<Vec<SentInviteRecord>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT nonce, recipient_peer_key, issued_at_ms, expires_at_ms
                 FROM friend_invites
                 WHERE direction = 'SENT' AND outcome = 'PENDING' AND expires_at_ms > ?1
                 ORDER BY issued_at_ms DESC",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([now_ms], |row| {
                Ok(SentInviteRecord {
                    nonce: row.get(0)?,
                    recipient_peer_key: row.get(1)?,
                    issued_at_ms: row.get(2)?,
                    expires_at_ms: row.get(3)?,
                })
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut sent = Vec::new();
        for row in rows {
            sent.push(row.map_err(|e| StorageError::Sqlite(e.to_string()))?);
        }
        Ok(sent)
    }

    /// Withdraw an invitation this device issued. Only a pending SENT row can be
    /// revoked; the invite links are bearer tokens delivered out of band, so this
    /// closes the local record and refuses future local reuse — it cannot un-send
    /// a link somebody already has.
    pub fn revoke_sent_invite(&self, nonce: &str, now_ms: i64) -> Result<bool, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let changed = conn
            .execute(
                "UPDATE friend_invites SET outcome = 'REVOKED', updated_at_ms = ?2
                 WHERE nonce = ?1 AND direction = 'SENT' AND outcome = 'PENDING'",
                params![nonce, now_ms],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(changed == 1)
    }

    /// When a newer invitation from one device is shown, the older still-pending
    /// ones from that same device stop being decisions the user can take. Their
    /// links remain cryptographically valid but are refused, which is what keeps
    /// "duplicate invitations" from becoming several live doors.
    pub fn supersede_older_invites(
        &self,
        peer_device_id: &str,
        keep_nonce: &str,
        newer_than_issued_at_ms: i64,
        now_ms: i64,
    ) -> Result<usize, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let changed = conn
            .execute(
                "UPDATE friend_invites SET outcome = 'REVOKED', updated_at_ms = ?4
                 WHERE direction = 'RECEIVED' AND outcome = 'PENDING'
                   AND peer_device_id = ?1 AND nonce <> ?2 AND issued_at_ms < ?3",
                params![peer_device_id, keep_nonce, newer_than_issued_at_ms, now_ms],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(changed)
    }

    /// Accept one received invitation and write the friendship in a single
    /// transaction. The nonce is settled and the friend row, identity binding and
    /// trust state commit together, so an interruption cannot leave an invitation
    /// marked ACCEPTED with no friend behind it.
    ///
    /// A row already settled ACCEPTED whose friendship is missing or unbound is
    /// the interrupted state: the writes are completed here without consuming the
    /// nonce a second time. Nothing else is ever re-applied.
    pub fn accept_friend_invite(
        &self,
        nonce: &str,
        friend: &StoredFriend,
        peer_device_id: &str,
        public_key: &str,
        now_ms: i64,
    ) -> Result<AcceptOutcome, StorageError> {
        let mut conn = lock_mutex(&self.conn)?;
        let tx = conn
            .transaction()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;

        let (direction, outcome): (String, String) = match tx.query_row(
            "SELECT direction, outcome FROM friend_invites WHERE nonce = ?1",
            [nonce],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ) {
            Ok(row) => row,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(AcceptOutcome::Settled),
            Err(e) => return Err(StorageError::Sqlite(e.to_string())),
        };
        if direction != "RECEIVED" {
            return Ok(AcceptOutcome::Settled);
        }

        let result = match outcome.as_str() {
            "PENDING" => {
                let changed = tx
                    .execute(
                        "UPDATE friend_invites SET outcome = 'ACCEPTED', updated_at_ms = ?2
                         WHERE nonce = ?1 AND direction = 'RECEIVED' AND outcome = 'PENDING'",
                        params![nonce, now_ms],
                    )
                    .map_err(|e| StorageError::Sqlite(e.to_string()))?;
                if changed != 1 {
                    return Ok(AcceptOutcome::Settled);
                }
                AcceptOutcome::Applied
            }
            "ACCEPTED" => {
                let bound = tx
                    .query_row(
                        "SELECT trust_state, peer_device_id, public_key FROM friends
                         WHERE peer_key = ?1",
                        [&friend.peer_key],
                        |row| {
                            Ok((
                                row.get::<_, Option<String>>(0)?,
                                row.get::<_, Option<String>>(1)?,
                                row.get::<_, Option<String>>(2)?,
                            ))
                        },
                    )
                    .ok();
                match bound {
                    Some((Some(trust), Some(device_id), Some(key)))
                        if trust == "ACCEPTED"
                            && device_id == peer_device_id
                            && key == public_key =>
                    {
                        return Ok(AcceptOutcome::AlreadyAccepted);
                    }
                    _ => AcceptOutcome::Recovered,
                }
            }
            _ => return Ok(AcceptOutcome::Settled),
        };

        tx.execute(
            "INSERT INTO friends (peer_key, display_name, ip, added_at_ms, last_verified_at_ms,
                                  last_path, last_latency_ms, connection_state, peer_device_id,
                                  public_key, trust_state, state_changed_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'ACCEPTED', ?11)
             ON CONFLICT(peer_key) DO UPDATE SET
                 display_name = excluded.display_name,
                 ip = COALESCE(excluded.ip, friends.ip),
                 peer_device_id = excluded.peer_device_id,
                 public_key = excluded.public_key,
                 trust_state = 'ACCEPTED',
                 state_changed_at_ms = excluded.state_changed_at_ms",
            params![
                friend.peer_key,
                friend.display_name,
                friend.ip,
                friend.added_at_ms,
                friend.last_verified_at_ms,
                friend.last_path,
                friend.last_latency_ms,
                friend.connection_state.as_str(),
                peer_device_id,
                public_key,
                now_ms,
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;

        tx.commit()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(result)
    }

    /// The decision record for one invitation, as stored. The signature was
    /// verified when the row was written, so a later Accept checks the row's own
    /// facts — outcome, expiry, and whether the identity is blocked — rather than
    /// asking the user to still hold the original link.
    pub fn friend_invite_row(&self, nonce: &str) -> Result<Option<InviteRecord>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        Ok(conn
            .query_row(
                "SELECT direction, peer_device_id, public_key, peer_key, display_name,
                        issued_at_ms, expires_at_ms, outcome
                 FROM friend_invites WHERE nonce = ?1",
                [nonce],
                |row| {
                    Ok(InviteRecord {
                        direction: row.get(0)?,
                        device_id: row.get(1)?,
                        public_key: row.get(2)?,
                        peer_key: row.get(3)?,
                        display_name: row.get(4)?,
                        issued_at_ms: row.get(5)?,
                        expires_at_ms: row.get(6)?,
                        outcome: row.get(7)?,
                    })
                },
            )
            .ok())
    }

    /// The exchange record for one invitation. Deliberately separate from
    /// [`Self::friend_invite_row`]: the acceptance path needs the acceptor
    /// columns and the retry count, and neither is a fact an invite link carries.
    pub fn invite_exchange(&self, nonce: &str) -> Result<Option<InviteExchange>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.query_row(
            "SELECT direction, peer_device_id, public_key, peer_key, display_name,
                    issued_at_ms, expires_at_ms, outcome, acceptor_device_id,
                    acceptor_public_key, acceptor_peer_key, acceptor_display_name,
                    ack_at_ms, ack_attempts
             FROM friend_invites WHERE nonce = ?1",
            [nonce],
            |row| {
                Ok(InviteExchange {
                    nonce: nonce.to_string(),
                    direction: row.get(0)?,
                    issuer_device_id: row.get(1)?,
                    issuer_public_key: row.get(2)?,
                    issuer_peer_key: row.get(3)?,
                    display_name: row.get(4)?,
                    issued_at_ms: row.get(5)?,
                    expires_at_ms: row.get(6)?,
                    outcome: row.get(7)?,
                    acceptor_device_id: row.get(8)?,
                    acceptor_public_key: row.get(9)?,
                    acceptor_peer_key: row.get(10)?,
                    acceptor_display_name: row.get(11)?,
                    ack_at_ms: row.get(12)?,
                    ack_attempts: row.get(13)?,
                })
            },
        )
        .optional()
        .map_err(|e| StorageError::Sqlite(e.to_string()))
    }

    /// Recipient side: record that *this* device is accepting the invitation,
    /// before the network exchange starts.
    ///
    /// A local contact row is created in `AWAITING_CONFIRMATION`, never
    /// `ACCEPTED`: at this point the only thing that has happened is that we
    /// decided. The row and the ledger entry are written together so a crash
    /// between them cannot leave a friend nobody asked about.
    pub fn prepare_friend_acceptance(
        &self,
        nonce: &str,
        acceptor_device_id: &str,
        acceptor_public_key: &str,
        acceptor_peer_key: &str,
        acceptor_display_name: &str,
        now_ms: i64,
    ) -> Result<PrepareAcceptance, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let row = tx
            .query_row(
                "SELECT direction, peer_device_id, peer_key, display_name, outcome, public_key
                 FROM friend_invites WHERE nonce = ?1",
                [nonce],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let Some((direction, issuer_device_id, issuer_peer_key, issuer_name, outcome, issuer_key)) =
            row
        else {
            return Ok(PrepareAcceptance::Settled);
        };
        if direction != "RECEIVED" || outcome != "PENDING" {
            return Ok(PrepareAcceptance::Settled);
        }
        let issuer_peer_key = normalise_peer_key(&issuer_peer_key);
        // Identity substitution: if this peer key is already bound to a
        // different device, the invitation cannot silently rebind it. The key is
        // the name, the device id is the person; they must agree.
        let existing_device = tx
            .query_row(
                "SELECT peer_device_id FROM friends WHERE peer_key = ?1",
                [&issuer_peer_key],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?
            .flatten();
        if matches!(existing_device, Some(known) if known != issuer_device_id) {
            return Ok(PrepareAcceptance::IdentityConflict);
        }
        tx.execute(
            "UPDATE friend_invites
             SET acceptor_device_id = ?2, acceptor_public_key = ?3,
                 acceptor_peer_key = ?4, acceptor_display_name = ?5,
                 ack_attempts = ack_attempts + 1, updated_at_ms = ?6
             WHERE nonce = ?1",
            params![
                nonce,
                acceptor_device_id,
                acceptor_public_key,
                acceptor_peer_key,
                acceptor_display_name,
                now_ms
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        tx.execute(
            "INSERT INTO friends (peer_key, display_name, ip, added_at_ms,
                                  last_verified_at_ms, connection_state,
                                  peer_device_id, public_key, trust_state,
                                  state_changed_at_ms)
             VALUES (?1, ?2, NULL, ?3, NULL, 'INVITED', ?4, ?5, 'AWAITING_CONFIRMATION', ?3)
             ON CONFLICT(peer_key) DO UPDATE SET
                peer_device_id = COALESCE(friends.peer_device_id, excluded.peer_device_id),
                public_key = COALESCE(friends.public_key, excluded.public_key),
                trust_state = CASE
                    WHEN friends.trust_state = 'ACCEPTED' THEN 'ACCEPTED'
                    WHEN friends.trust_state = 'BLOCKED' THEN 'BLOCKED'
                    ELSE 'AWAITING_CONFIRMATION' END",
            params![
                issuer_peer_key,
                issuer_name,
                now_ms,
                issuer_device_id,
                issuer_key
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        tx.commit()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(PrepareAcceptance::Ready)
    }

    /// Recipient side: apply the issuer's signed answer.
    ///
    /// `outcome` is already a verified `ACCEPTED`, `REVOKED`, `EXPIRED` or
    /// `DECLINED`, and the acceptor identity is this device's own — the one the
    /// invitation was prepared for. One transaction decides everything: the
    /// invitation row moves only while it is still the open row this answer
    /// belongs to, and the contact row moves only while it still carries the
    /// identity the invitation named. A reply that arrives after a block, a
    /// removal, an identity change or a newer decision changes nothing and
    /// reports what it found, so a completed transaction is never mistaken for a
    /// friendship.
    pub fn record_friend_acceptance_ack(
        &self,
        nonce: &str,
        acceptor_device_id: &str,
        acceptor_public_key: &str,
        outcome: &str,
        now_ms: i64,
        observed_ip: Option<&str>,
    ) -> Result<RecipientAck, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let row = tx
            .query_row(
                "SELECT peer_key, peer_device_id, public_key, expires_at_ms, outcome,
                        acceptor_device_id, acceptor_public_key, issued_at_ms
                 FROM friend_invites WHERE nonce = ?1 AND direction = 'RECEIVED'",
                [nonce],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, i64>(7)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let Some((
            peer_key,
            peer_device_id,
            public_key,
            expires_at_ms,
            stored_outcome,
            prepared_device_id,
            prepared_public_key,
            issued_at_ms,
        )) = row
        else {
            return Ok(RecipientAck::Unknown);
        };
        let peer_key = normalise_peer_key(&peer_key);

        // The invitation was prepared for one device and one key. An answer that
        // describes anything else belongs to another pending acceptance, or is a
        // replay against an identity this device never offered for it.
        if prepared_device_id.as_deref() != Some(acceptor_device_id)
            || prepared_public_key.as_deref() != Some(acceptor_public_key)
        {
            return Ok(RecipientAck::IdentityMismatch);
        }
        if stored_outcome == outcome {
            // The acknowledgement was lost on the way back and the issuer sent the
            // same decision again: idempotent, and it must not disturb a contact
            // that changed since it was applied.
            return Ok(RecipientAck::AlreadyApplied);
        }
        if stored_outcome != "PENDING" {
            return Ok(RecipientAck::Settled);
        }
        // The answer belongs to one invitation. If a later invitation for the
        // same identity is pending, it is the one the contact row is waiting on
        // and this older answer must not decide it.
        let superseded = tx
            .query_row(
                "SELECT 1 FROM friend_invites
                 WHERE direction = 'RECEIVED' AND outcome = 'PENDING' AND nonce != ?1
                   AND peer_device_id IS ?2 AND issued_at_ms >= ?3
                 LIMIT 1",
                params![nonce, peer_device_id, issued_at_ms],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?
            .is_some();
        if superseded {
            return Ok(RecipientAck::Superseded);
        }

        if now_ms >= expires_at_ms {
            tx.execute(
                "UPDATE friend_invites SET outcome = 'EXPIRED', ack_at_ms = ?2, updated_at_ms = ?2
                 WHERE nonce = ?1 AND direction = 'RECEIVED' AND outcome = 'PENDING'",
                params![nonce, now_ms],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            // Only the provisional row this invitation created may be removed.
            tx.execute(
                "DELETE FROM friends
                 WHERE peer_key = ?1 AND peer_device_id IS ?2 AND public_key IS ?3
                   AND trust_state = 'AWAITING_CONFIRMATION'",
                params![peer_key, peer_device_id, public_key],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            tx.commit()
                .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            return Ok(RecipientAck::Expired);
        }

        if outcome != "ACCEPTED" {
            let settled = tx
                .execute(
                    "UPDATE friend_invites SET outcome = ?2, ack_at_ms = ?3, updated_at_ms = ?3
                     WHERE nonce = ?1 AND direction = 'RECEIVED' AND outcome = 'PENDING'",
                    params![nonce, outcome, now_ms],
                )
                .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            if settled != 1 {
                return Ok(RecipientAck::Settled);
            }
            tx.execute(
                "DELETE FROM friends
                 WHERE peer_key = ?1 AND peer_device_id IS ?2 AND public_key IS ?3
                   AND trust_state = 'AWAITING_CONFIRMATION'",
                params![peer_key, peer_device_id, public_key],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            tx.commit()
                .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            return Ok(RecipientAck::Refused);
        }

        let contact = tx
            .query_row(
                "SELECT peer_device_id, public_key, trust_state FROM friends WHERE peer_key = ?1",
                [&peer_key],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let Some((device_id, contact_key, trust_state)) = contact else {
            // No contact to promote: the person removed it after accepting.
            // Settle the invitation so it is not retried, and say so.
            tx.execute(
                "UPDATE friend_invites SET outcome = 'ACCEPTED', ack_at_ms = ?2, updated_at_ms = ?2
                 WHERE nonce = ?1 AND direction = 'RECEIVED' AND outcome = 'PENDING'",
                params![nonce, now_ms],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            tx.commit()
                .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            return Ok(RecipientAck::Refused);
        };
        if device_id.as_deref() != peer_device_id.as_deref()
            || contact_key.as_deref() != public_key.as_deref()
        {
            // The peer name is now bound to another identity: never silently
            // replace a pinned key, and never apply a reply written against the
            // old one.
            return Ok(RecipientAck::IdentityMismatch);
        }
        if matches!(trust_state.as_str(), "BLOCKED" | "REMOVED") {
            // The user's block or removal is newer than the acknowledgement and
            // outranks it. The invitation is settled so it is not retried, but no
            // contact is restored.
            tx.execute(
                "UPDATE friend_invites SET outcome = 'ACCEPTED', ack_at_ms = ?2, updated_at_ms = ?2
                 WHERE nonce = ?1 AND direction = 'RECEIVED' AND outcome = 'PENDING'",
                params![nonce, now_ms],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            tx.commit()
                .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            return Ok(RecipientAck::Refused);
        }
        if !matches!(
            trust_state.as_str(),
            "AWAITING_CONFIRMATION" | "INVITED" | "ACCEPTED"
        ) {
            return Ok(RecipientAck::IdentityMismatch);
        }

        let settled = tx
            .execute(
                "UPDATE friend_invites SET outcome = 'ACCEPTED', ack_at_ms = ?2, updated_at_ms = ?2
                 WHERE nonce = ?1 AND direction = 'RECEIVED' AND outcome = 'PENDING'",
                params![nonce, now_ms],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        if settled != 1 {
            return Ok(RecipientAck::Settled);
        }
        // Trust changes; reachability does not. A friendship is a claim about who
        // the person is, and `verify_friend` remains the only thing that can say
        // "reachable right now". The identity columns and the permitted trust
        // states are the second guard: zero rows means the contact moved on, so
        // the invitation decision is not reported as a friendship either.
        let promoted = tx
            .execute(
                "UPDATE friends
                 SET trust_state = 'ACCEPTED',
                     state_changed_at_ms = ?4,
                     ip = COALESCE(?5, ip)
                 WHERE peer_key = ?1 AND peer_device_id IS ?2 AND public_key IS ?3
                   AND trust_state IN ('AWAITING_CONFIRMATION', 'INVITED', 'ACCEPTED')",
                params![peer_key, peer_device_id, public_key, now_ms, observed_ip],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        if promoted != 1 {
            return Ok(RecipientAck::Refused);
        }
        tx.commit()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(RecipientAck::Accepted)
    }

    /// Every acceptance this device started and has not had answered, so a retry
    /// after a restart can rebuild the identical signed request.
    pub fn pending_acceptance_acks(
        &self,
        now_ms: i64,
    ) -> Result<Vec<PendingAcceptance>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT nonce, peer_device_id, public_key, peer_key, display_name,
                        expires_at_ms, acceptor_peer_key, acceptor_display_name
                 FROM friend_invites
                 WHERE direction = 'RECEIVED' AND outcome = 'PENDING'
                   AND acceptor_device_id IS NOT NULL AND expires_at_ms > ?1
                 ORDER BY updated_at_ms",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([now_ms], |row| {
                Ok(PendingAcceptance {
                    nonce: row.get(0)?,
                    issuer_device_id: row.get(1)?,
                    issuer_public_key: row.get(2)?,
                    issuer_peer_key: row.get(3)?,
                    issuer_display_name: row.get(4)?,
                    expires_at_ms: row.get(5)?,
                    acceptor_peer_key: row.get(6)?,
                    acceptor_display_name: row.get(7)?,
                })
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut pending = Vec::new();
        for row in rows {
            pending.push(row.map_err(|e| StorageError::Sqlite(e.to_string()))?);
        }
        Ok(pending)
    }

    /// Issuer side: apply one verified acceptance atomically.
    ///
    /// This is the function that closes the revocation hole. Whether the
    /// invitation is still open is decided here, in the same transaction that
    /// writes the friendship — not by the link, which outlives every decision
    /// made about it.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_incoming_friend_acceptance(
        &self,
        nonce: &str,
        acceptor_device_id: &str,
        acceptor_public_key: &str,
        acceptor_peer_key: &str,
        acceptor_display_name: &str,
        now_ms: i64,
        observed_ip: Option<&str>,
    ) -> Result<IssuerAcceptance, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let row = tx
            .query_row(
                "SELECT direction, outcome, expires_at_ms, acceptor_device_id,
                        recipient_peer_key
                 FROM friend_invites WHERE nonce = ?1",
                [nonce],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let Some((direction, outcome, expires_at_ms, accepted_by, recipient_peer_key)) = row else {
            return Ok(IssuerAcceptance::Unknown);
        };
        if direction != "SENT" {
            return Ok(IssuerAcceptance::Unknown);
        }
        let acceptor_peer_key = normalise_peer_key(acceptor_peer_key);
        // A withdrawal outranks everything: even an acceptance that left the
        // recipient before we revoked it must not create a friendship now.
        if outcome == "REVOKED" {
            return Ok(IssuerAcceptance::Revoked);
        }
        if outcome == "ACCEPTED" {
            return Ok(match accepted_by {
                Some(device) if device == acceptor_device_id => IssuerAcceptance::AlreadyAccepted,
                Some(_) => IssuerAcceptance::Spent,
                None => IssuerAcceptance::Spent,
            });
        }
        if outcome != "PENDING" {
            // EXPIRED or DECLINED: the invitation is closed, not retryable.
            return Ok(IssuerAcceptance::Expired);
        }
        if now_ms >= expires_at_ms {
            tx.execute(
                "UPDATE friend_invites SET outcome = 'EXPIRED', updated_at_ms = ?2
                 WHERE nonce = ?1 AND outcome = 'PENDING'",
                params![nonce, now_ms],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            tx.commit()
                .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            return Ok(IssuerAcceptance::Expired);
        }
        // An invitation written for one person is for that person: another device
        // that receives the forwarded link is not the named recipient, and its
        // acceptance is refused rather than silently re-addressed.
        if let Some(recipient) = recipient_peer_key.as_deref() {
            if normalise_peer_key(recipient) != acceptor_peer_key {
                return Ok(IssuerAcceptance::IdentityConflict);
            }
            let other = tx
                .query_row(
                    "SELECT peer_key FROM friends
                     WHERE peer_device_id = ?1 AND peer_key <> ?2 LIMIT 1",
                    params![acceptor_device_id, recipient],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| StorageError::Sqlite(e.to_string()))?;
            if other.is_some() {
                return Ok(IssuerAcceptance::IdentityConflict);
            }
        }
        let existing = tx
            .query_row(
                "SELECT peer_device_id, public_key, trust_state FROM friends WHERE peer_key = ?1",
                [&acceptor_peer_key],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        if let Some((Some(known), pinned, _)) = &existing {
            // A peer name already bound to one identity stays bound to it. A new
            // key claiming the same name is a collision, never an upgrade.
            if known != acceptor_device_id
                || pinned
                    .as_deref()
                    .is_some_and(|pinned| pinned != acceptor_public_key)
            {
                return Ok(IssuerAcceptance::IdentityConflict);
            }
        }
        if let Some((_, _, Some(trust))) = &existing {
            if trust == "BLOCKED" {
                return Ok(IssuerAcceptance::Blocked);
            }
        }
        tx.execute(
            "INSERT INTO friends (peer_key, display_name, ip, added_at_ms,
                                  last_verified_at_ms, connection_state,
                                  peer_device_id, public_key, trust_state,
                                  state_changed_at_ms)
             VALUES (?1, ?2, ?3, ?4, NULL, 'INVITED', ?5, ?6, 'ACCEPTED', ?4)
             ON CONFLICT(peer_key) DO UPDATE SET
                display_name = CASE
                    WHEN friends.trust_state = 'ACCEPTED' THEN friends.display_name
                    ELSE excluded.display_name END,
                ip = COALESCE(excluded.ip, friends.ip),
                -- COALESCE keeps a pinned identity pinned even if a caller ever
                -- reaches this upsert without the identity guard above.
                peer_device_id = COALESCE(friends.peer_device_id, excluded.peer_device_id),
                public_key = COALESCE(friends.public_key, excluded.public_key),
                trust_state = 'ACCEPTED',
                state_changed_at_ms = CASE
                    WHEN friends.trust_state = 'ACCEPTED' THEN friends.state_changed_at_ms
                    ELSE excluded.state_changed_at_ms END",
            params![
                acceptor_peer_key,
                acceptor_display_name,
                observed_ip,
                now_ms,
                acceptor_device_id,
                acceptor_public_key
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        tx.execute(
            "UPDATE friend_invites
             SET outcome = 'ACCEPTED', acceptor_device_id = ?2,
                 acceptor_public_key = ?3, acceptor_peer_key = ?4,
                 acceptor_display_name = ?5, ack_at_ms = ?6, updated_at_ms = ?6
             WHERE nonce = ?1",
            params![
                nonce,
                acceptor_device_id,
                acceptor_public_key,
                acceptor_peer_key,
                acceptor_display_name,
                now_ms
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        tx.commit()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(IssuerAcceptance::Accepted)
    }

    pub fn friendship_state(
        &self,
        peer_key: &str,
    ) -> Result<Option<crate::friends::FriendshipState>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let stored = conn
            .query_row(
                "SELECT trust_state FROM friends WHERE peer_key = ?1",
                [peer_key],
                |row| row.get::<_, Option<String>>(0),
            )
            .ok()
            .flatten();
        match stored {
            Some(value) => crate::friends::FriendshipState::parse(&value)
                .map(Some)
                .map_err(|_| StorageError::Sqlite(format!("MP-STORE-004 {value}"))),
            None => Ok(None),
        }
    }

    /// Delete a friendship row outright, tombstone included. Used only when the
    /// user asks for their records cleared; removal itself keeps the tombstone.
    pub fn purge_friend_identity(&self, peer_key: &str) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute("DELETE FROM friends WHERE peer_key = ?1", [peer_key])
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// Delete a schedule by ID.
    /// Delete a schedule by tombstone: the row is kept with status `Deleted`
    /// so a later `ScheduleUpdate` for the same id cannot resurrect it (the
    /// stale-sync guard below refuses updates to anything not pending).
    /// Returns the number of rows transitioned (0: already gone or final).
    pub fn delete_schedule(&self, schedule_id: &str) -> Result<usize, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let changed = conn
            .execute(
                "UPDATE schedules SET status = 'Deleted' \
                 WHERE schedule_id = ?1 \
                   AND status NOT IN ('Deleted', 'Cancelled', 'Completed', 'Failed', 'Missed')",
                params![schedule_id],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(changed)
    }

    pub(crate) fn finish_local_schedule(
        &self,
        id: &str,
        revision: u64,
        delete: bool,
    ) -> Result<bool, StorageError> {
        let Ok(revision) = i64::try_from(revision) else {
            return Ok(false);
        };
        let conn = lock_mutex(&self.conn)?;
        let target = if delete { "Deleted" } else { "Cancelled" };
        let changed=conn.execute("UPDATE schedules SET status=?1 WHERE schedule_id=?2 AND schedule_revision=?3 AND status NOT IN ('Deleted','Completed','Failed','Missed','Cancelled')",params![target,id,revision]).map_err(|e|StorageError::Sqlite(e.to_string()))?;
        Ok(changed == 1)
    }

    /// Update schedule status.
    /// (§55): update a schedule's wall-clock start time. Wall-clock
    /// is the legal domain for scheduled movie time (§16).
    pub fn update_schedule_start(
        &self,
        schedule_id: &str,
        scheduled_start_utc_ms: i64,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "UPDATE schedules SET schedule_revision=schedule_revision+CASE WHEN scheduled_start_utc_ms!=?1 THEN 1 ELSE 0 END, invitation_answer=CASE WHEN scheduled_start_utc_ms!=?1 THEN NULL ELSE invitation_answer END, status=CASE WHEN scheduled_start_utc_ms!=?1 THEN 'Planned' ELSE status END, scheduled_start_utc_ms = ?1 \
             WHERE schedule_id = ?2 \
               AND status IN ('Planned', 'WaitingForPeer', 'Accepted')",
            rusqlite::params![scheduled_start_utc_ms, schedule_id],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// The exact audience of a local schedule. A local plan from another
    /// room must not be broadcast into the current authenticated party.
    pub fn schedule_route(
        &self,
        schedule_id: &str,
    ) -> Result<Option<(String, String)>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.query_row(
            "SELECT room_id, guest_device_id FROM schedules WHERE schedule_id=?1 AND status!='Deleted'",
            params![schedule_id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(|e| StorageError::Sqlite(e.to_string()))
    }

    pub fn schedule_revision(&self, schedule_id: &str) -> Result<Option<u64>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.query_row(
            "SELECT schedule_revision FROM schedules WHERE schedule_id=?1 AND status!='Deleted'",
            params![schedule_id],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(|e| StorageError::Sqlite(e.to_string()))?
        .map(|value| {
            u64::try_from(value)
                .map_err(|_| StorageError::Sqlite("invalid stored schedule revision".into()))
        })
        .transpose()
    }

    /// One durable current prompt, never an unbounded in-memory inbox. Keep
    /// the selected valid invitation, else choose earliest unanswered one.
    pub(crate) fn next_schedule_invitation(
        &self,
        room: &str,
        guest: &str,
        preferred: Option<&str>,
        now: i64,
    ) -> Result<Option<(String, String, i64, u64)>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let row:Option<(String,String,i64,i64)>=conn.query_row(
            "SELECT schedule_id,media_id,scheduled_start_utc_ms,schedule_revision FROM schedules
             WHERE room_id=?1 AND guest_device_id=?2 AND invitation_answer IS NULL
              AND status IN ('Planned','WaitingForPeer','Claimed','Transferring','Ready')
              AND schedule_call_mode IS NOT NULL AND scheduled_start_utc_ms>?4
             ORDER BY CASE WHEN schedule_id=?3 THEN 0 ELSE 1 END,scheduled_start_utc_ms,created_at_ms,schedule_id LIMIT 1",
            params![room,guest,preferred,now],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))
            .optional().map_err(|e|StorageError::Sqlite(e.to_string()))?;
        row.map(|(id, media, start, revision)| {
            Ok((
                id,
                media,
                start,
                u64::try_from(revision)
                    .map_err(|_| StorageError::Sqlite("invalid schedule revision".into()))?,
            ))
        })
        .transpose()
    }

    pub(crate) fn hold_unstamped_schedule_edit(
        &self,
        id: &str,
        room: &str,
        guest: &str,
        owns: impl FnOnce() -> bool,
    ) -> Result<bool, StorageError> {
        let mut conn = lock_mutex(&self.conn)?;
        let tx = conn
            .transaction()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let changed=tx.execute("UPDATE schedules SET status='NeedsReview' WHERE schedule_id=?1 AND room_id=?2 AND guest_device_id=?3 AND schedule_revision=0 AND status IN ('Planned','WaitingForPeer','Accepted','Claimed','Transferring','Ready')",params![id,room,guest]).map_err(|e|StorageError::Sqlite(e.to_string()))?;
        if !owns() {
            return Ok(false);
        }
        tx.commit()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(changed == 1)
    }

    pub(crate) fn schedule_call_mode(
        &self,
        schedule_id: &str,
    ) -> Result<Option<String>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.query_row(
            "SELECT schedule_call_mode FROM schedules WHERE schedule_id=?1 AND status!='Deleted'",
            params![schedule_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map(|v| v.flatten())
        .map_err(|e| StorageError::Sqlite(e.to_string()))
    }

    pub(crate) fn schedule_answer(
        &self,
        schedule_id: &str,
    ) -> Result<Option<String>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.query_row(
            "SELECT invitation_answer FROM schedules WHERE schedule_id=?1 AND status!='Deleted'",
            params![schedule_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map(|row| row.flatten())
        .map_err(|e| StorageError::Sqlite(e.to_string()))
    }

    /// Legacy unstamped answers can confirm only the initial revision.
    pub fn record_schedule_answer(
        &self,
        schedule_id: &str,
        room_id: &str,
        guest_device_id: &str,
        accepted: bool,
    ) -> Result<bool, StorageError> {
        self.record_schedule_answer_revision(
            schedule_id,
            room_id,
            guest_device_id,
            accepted,
            None,
            || true,
        )
    }

    /// First confirmed answer for this exact invitation version wins,
    /// including after the scheduler transitions Accepted into another state.
    pub(crate) fn record_schedule_answer_revision(
        &self,
        schedule_id: &str,
        room_id: &str,
        guest_device_id: &str,
        accepted: bool,
        revision: Option<u64>,
        owns: impl FnOnce() -> bool,
    ) -> Result<bool, StorageError> {
        self.record_schedule_answer_before_start(
            (schedule_id, room_id, guest_device_id),
            accepted,
            revision,
            0,
            owns,
        )
    }

    pub(crate) fn record_schedule_answer_before_start(
        &self,
        route: (&str, &str, &str),
        accepted: bool,
        revision: Option<u64>,
        now: i64,
        owns: impl FnOnce() -> bool,
    ) -> Result<bool, StorageError> {
        let (schedule_id, room_id, guest_device_id) = route;
        let mut conn = lock_mutex(&self.conn)?;
        let tx = conn
            .transaction()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let answer = if accepted { "Accepted" } else { "Declined" };
        let Ok(revision) = i64::try_from(revision.unwrap_or(0)) else {
            return Ok(false);
        };
        let changed=tx.execute(
            "UPDATE schedules SET
              status=CASE WHEN invitation_answer IS NULL AND (?1='Declined' OR status IN ('Planned','WaitingForPeer','Accepted')) THEN ?1 ELSE status END,
              invitation_answer=?1
             WHERE schedule_id=?2 AND room_id=?3 AND guest_device_id=?4 AND schedule_revision=?5
              AND status NOT IN ('Deleted','Cancelled','Completed','Failed','Missed')
              AND (invitation_answer=?1 OR (scheduled_start_utc_ms>?6 AND invitation_answer IS NULL AND status IN ('Planned','WaitingForPeer','Accepted','Claimed','Transferring','Ready')))",
            params![answer,schedule_id,room_id,guest_device_id,revision,now],
        ).map_err(|e|StorageError::Sqlite(e.to_string()))?;
        if !owns() {
            return Ok(false);
        }
        tx.commit()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(changed == 1)
    }

    /// Current host's addressed Create/Update. An old, conflicting,
    /// different-recipient or terminal row is never rewritten. Revisions are
    /// authoritative from the authenticated host; initial legacy=0 only.
    pub(crate) fn receive_schedule_revision(
        &self,
        schedule: &StoredSchedule,
        revision: Option<u64>,
        create: bool,
        mode: Option<&str>,
        owns: impl FnOnce() -> bool,
    ) -> Result<Option<bool>, StorageError> {
        let mut conn = lock_mutex(&self.conn)?;
        let tx = conn
            .transaction()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let current: Option<(String,String,String,i64,i64,String,i64)> = tx.query_row(
            "SELECT room_id, guest_device_id, media_id, planned_preload_utc_ms, scheduled_start_utc_ms, status, schedule_revision
                FROM schedules WHERE schedule_id=?1", params![schedule.schedule_id],
            |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?)))
            .optional().map_err(|e|StorageError::Sqlite(e.to_string()))?;
        if let Some(mode) = mode {
            let known = tx
                .query_row(
                    "SELECT schedule_call_mode FROM schedules WHERE schedule_id=?1",
                    params![schedule.schedule_id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()
                .map_err(|e| StorageError::Sqlite(e.to_string()))?
                .flatten();
            if known.as_deref().is_some_and(|known| known != mode) {
                return Ok(None);
            }
        }
        let Ok(wanted) = i64::try_from(revision.unwrap_or(0)) else {
            return Ok(None);
        };
        let changed = match current {
            None if create => {
                tx.execute("INSERT INTO schedules(schedule_id,room_id,media_id,scheduled_start_utc_ms,planned_preload_utc_ms,guest_device_id,status,created_at_ms,schedule_revision,schedule_call_mode)
                    VALUES(?1,?2,?3,?4,?5,?6,'Planned',?7,?8,?9)",
                    params![schedule.schedule_id,schedule.room_id,schedule.media_id,schedule.scheduled_start_utc_ms,schedule.planned_preload_utc_ms,
                            schedule.guest_device_id,schedule.created_at_ms,wanted,mode]).map_err(|e|StorageError::Sqlite(e.to_string()))?;
                true
            }
            Some((room, guest, media, preload, start, status, old))
                if room == schedule.room_id
                    && guest == schedule.guest_device_id
                    && !matches!(
                        status.as_str(),
                        "Deleted" | "Cancelled" | "Completed" | "Failed" | "Missed"
                    ) =>
            {
                if wanted == old
                    && media == schedule.media_id
                    && preload == schedule.planned_preload_utc_ms
                    && start == schedule.scheduled_start_utc_ms
                {
                    if let Some(mode) = mode {
                        let changed=tx.execute("UPDATE schedules SET schedule_call_mode=?1 WHERE schedule_id=?2 AND schedule_call_mode IS NULL",params![mode,schedule.schedule_id]).map_err(|e|StorageError::Sqlite(e.to_string()))?;
                        let stored: String = tx
                            .query_row(
                                "SELECT schedule_call_mode FROM schedules WHERE schedule_id=?1",
                                params![schedule.schedule_id],
                                |row| row.get(0),
                            )
                            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
                        if stored != mode {
                            return Ok(None);
                        }
                        changed == 1
                    } else {
                        false
                    }
                } else if revision.is_some() && wanted > old {
                    tx.execute("UPDATE schedules SET media_id=?1,planned_preload_utc_ms=?2,scheduled_start_utc_ms=?3,
                        schedule_revision=?4,invitation_answer=NULL,status='Planned',schedule_call_mode=COALESCE(schedule_call_mode,?6) WHERE schedule_id=?5",
                        params![schedule.media_id,schedule.planned_preload_utc_ms,schedule.scheduled_start_utc_ms,wanted,schedule.schedule_id,mode])
                        .map_err(|e|StorageError::Sqlite(e.to_string()))?;
                    true
                } else {
                    return Ok(None);
                }
            }
            _ => return Ok(None),
        };
        if !owns() {
            return Ok(None);
        }
        tx.commit()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(Some(changed))
    }

    /// Exact addressed terminal revision cannot be undone by a missed older Create.
    pub(crate) fn receive_schedule_cancel(
        &self,
        id: &str,
        room: &str,
        device: &str,
        revision: Option<u64>,
        owns: impl FnOnce() -> bool,
    ) -> Result<bool, StorageError> {
        if id.is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
            return Ok(false);
        }
        let Ok(revision) = i64::try_from(revision.unwrap_or(0)) else {
            return Ok(false);
        };
        let mut conn = lock_mutex(&self.conn)?;
        let tx = conn
            .transaction()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let current:Option<(String,String,i64,String)>=tx.query_row("SELECT room_id,guest_device_id,schedule_revision,status FROM schedules WHERE schedule_id=?1",params![id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(|e|StorageError::Sqlite(e.to_string()))?;
        match current {
            None => {
                tx.execute("INSERT INTO schedules(schedule_id,room_id,media_id,scheduled_start_utc_ms,planned_preload_utc_ms,guest_device_id,status,created_at_ms,schedule_revision) VALUES(?1,?2,'cancelled',0,0,?3,'Deleted',0,?4)",params![id,room,device,revision]).map_err(|e|StorageError::Sqlite(e.to_string()))?;
            }
            Some((r, g, old, status)) if r == room && g == device && revision >= old => {
                if !matches!(
                    status.as_str(),
                    "Completed" | "Failed" | "Missed" | "Deleted"
                ) {
                    tx.execute("UPDATE schedules SET status='Cancelled',schedule_revision=?1 WHERE schedule_id=?2",params![revision,id]).map_err(|e|StorageError::Sqlite(e.to_string()))?;
                }
            }
            _ => return Ok(false),
        }
        if !owns() {
            return Ok(false);
        }
        tx.commit()
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(true)
    }

    pub(crate) fn schedule_replay_cancellations(
        &self,
        room: &str,
        device: &str,
    ) -> Result<Vec<(String, u64)>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut statement=conn.prepare("SELECT schedule_id,schedule_revision FROM schedules WHERE room_id=?1 AND guest_device_id=?2 AND status IN ('Cancelled','Deleted') ORDER BY created_at_ms,schedule_id").map_err(|e|StorageError::Sqlite(e.to_string()))?;
        let rows = statement
            .query_map(params![room, device], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        rows.map(|r| {
            let (id, v) = r.map_err(|e| StorageError::Sqlite(e.to_string()))?;
            Ok((
                id,
                u64::try_from(v)
                    .map_err(|_| StorageError::Sqlite("invalid schedule revision".into()))?,
            ))
        })
        .collect()
    }

    fn valid_reminder_kind(kind: &str) -> bool {
        matches!(
            kind,
            "invitation"
                | "preload-soon"
                | "preload-start"
                | "preload-wait"
                | "party-soon"
                | "party-imminent"
                | "missed"
        )
    }

    /// At most one initial submission claim for the current exact reminder.
    /// The row is not proof of display, and a restart never reinterprets it
    /// as permission to resend an ambiguous in-flight OS request.
    pub fn claim_schedule_reminder(
        &self,
        schedule: &StoredSchedule,
        kind: &str,
    ) -> Result<bool, StorageError> {
        Ok(self
            .claim_schedule_reminder_revision(schedule, kind)?
            .is_some())
    }

    pub(crate) fn claim_schedule_reminder_revision(
        &self,
        schedule: &StoredSchedule,
        kind: &str,
    ) -> Result<Option<u64>, StorageError> {
        if !Self::valid_reminder_kind(kind) {
            return Ok(None);
        }
        let conn = lock_mutex(&self.conn)?;
        let revision: Option<i64> = conn.query_row("INSERT INTO schedule_reminder_receipts(schedule_id,kind,revision,planned_preload_utc_ms,scheduled_start_utc_ms,guest_device_id)
                SELECT schedule_id,?2,schedule_revision,planned_preload_utc_ms,scheduled_start_utc_ms,guest_device_id FROM schedules
                 WHERE schedule_id=?1 AND room_id=?3 AND guest_device_id=?4 AND planned_preload_utc_ms=?5 AND scheduled_start_utc_ms=?6 AND media_id=?7
                 AND ((?2='missed' AND status='Missed') OR (?2!='missed' AND status NOT IN ('Deleted','Cancelled','Completed','Failed','Declined','Missed')))
                ON CONFLICT(schedule_id,kind) DO UPDATE SET revision=excluded.revision,
                    planned_preload_utc_ms=excluded.planned_preload_utc_ms,scheduled_start_utc_ms=excluded.scheduled_start_utc_ms,
                    guest_device_id=excluded.guest_device_id WHERE excluded.revision!=schedule_reminder_receipts.revision
                RETURNING revision",
            params![schedule.schedule_id,kind,schedule.room_id,schedule.guest_device_id,schedule.planned_preload_utc_ms,schedule.scheduled_start_utc_ms,schedule.media_id],
            |row|row.get(0)).optional().map_err(|e|StorageError::Sqlite(e.to_string()))?;
        revision
            .map(u64::try_from)
            .transpose()
            .map_err(|_| StorageError::Sqlite("invalid reminder revision".into()))
    }

    /// A single additional durable claim, made immediately before retrying
    /// only a known pre-launch failure. Refuses a retime/cancel/replacement,
    /// an unclaimed initial attempt or an already unknown outcome.
    pub(crate) fn claim_schedule_reminder_not_started_retry(
        &self,
        schedule: &StoredSchedule,
        kind: &str,
        revision: u64,
    ) -> Result<bool, StorageError> {
        self.record_schedule_reminder_local_state(schedule, kind, revision, true)
    }

    /// Keep ambiguity local and durable, never turn it into another send.
    pub(crate) fn mark_schedule_reminder_outcome_unknown(
        &self,
        schedule: &StoredSchedule,
        kind: &str,
        revision: u64,
    ) -> Result<bool, StorageError> {
        self.record_schedule_reminder_local_state(schedule, kind, revision, false)
    }

    fn record_schedule_reminder_local_state(
        &self,
        schedule: &StoredSchedule,
        kind: &str,
        revision: u64,
        retry: bool,
    ) -> Result<bool, StorageError> {
        let Ok(revision) = i64::try_from(revision) else {
            return Ok(false);
        };
        if !Self::valid_reminder_kind(kind) {
            return Ok(false);
        }
        let unknown = format!("unknown:{kind}");
        let key = if retry {
            format!("retry:{kind}")
        } else {
            unknown.clone()
        };
        let conn = lock_mutex(&self.conn)?;
        let changed=conn.execute("INSERT INTO schedule_reminder_receipts(schedule_id,kind,revision,planned_preload_utc_ms,scheduled_start_utc_ms,guest_device_id)
            SELECT s.schedule_id,?7,s.schedule_revision,s.planned_preload_utc_ms,s.scheduled_start_utc_ms,s.guest_device_id
              FROM schedules s JOIN schedule_reminder_receipts initial ON initial.schedule_id=s.schedule_id
                   AND initial.kind=?2 AND initial.revision=s.schedule_revision
                   AND initial.planned_preload_utc_ms=s.planned_preload_utc_ms
                   AND initial.scheduled_start_utc_ms=s.scheduled_start_utc_ms AND initial.guest_device_id=s.guest_device_id
             WHERE s.schedule_id=?1 AND s.room_id=?3 AND s.guest_device_id=?4
                   AND s.planned_preload_utc_ms=?5 AND s.scheduled_start_utc_ms=?6 AND s.schedule_revision=?8 AND s.media_id=?11
                   AND ((?2='missed' AND s.status='Missed') OR (?2!='missed' AND s.status NOT IN ('Deleted','Cancelled','Completed','Failed','Declined','Missed')))
                   AND (?9=0 OR NOT EXISTS (SELECT 1 FROM schedule_reminder_receipts u WHERE u.schedule_id=s.schedule_id AND u.kind=?10 AND u.revision=s.schedule_revision))
             ON CONFLICT(schedule_id,kind) DO UPDATE SET revision=excluded.revision,
                 planned_preload_utc_ms=excluded.planned_preload_utc_ms,scheduled_start_utc_ms=excluded.scheduled_start_utc_ms,
                 guest_device_id=excluded.guest_device_id WHERE excluded.revision!=schedule_reminder_receipts.revision",
            params![schedule.schedule_id,kind,schedule.room_id,schedule.guest_device_id,schedule.planned_preload_utc_ms,
                schedule.scheduled_start_utc_ms,key,revision,i64::from(retry),unknown,schedule.media_id])
            .map_err(|e|StorageError::Sqlite(e.to_string()))?;
        Ok(changed == 1)
    }

    pub fn mark_missed_schedules(&self, now_ms: i64) -> Result<usize, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute("UPDATE schedules SET status='Missed' WHERE scheduled_start_utc_ms<=?1 AND status IN ('Planned','WaitingForPeer','Accepted','Claimed')",
            params![now_ms]).map_err(|e|StorageError::Sqlite(e.to_string()))
    }

    pub fn update_schedule_status(
        &self,
        schedule_id: &str,
        status: &str,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "UPDATE schedules SET status = ?1 \
             WHERE schedule_id = ?2 \
               AND status NOT IN ('Deleted', 'Cancelled', 'Completed', 'Failed', 'Missed')",
            params![status, schedule_id],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// A worker may report a result only for its exact still-claimed plan.
    pub(crate) fn finish_schedule_claim(
        &self,
        id: &str,
        revision: u64,
        status: &str,
    ) -> Result<bool, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let Ok(revision) = i64::try_from(revision) else {
            return Ok(false);
        };
        let changed=conn.execute("UPDATE schedules SET status=?1 WHERE schedule_id=?2 AND schedule_revision=?3 AND status='Claimed'",
            params![status,id,revision]).map_err(|e|StorageError::Sqlite(e.to_string()))?;
        Ok(changed == 1)
    }

    /// Atomically claim a due schedule for execution. Returns `true` only
    /// when this caller won the transition from a pending state (or from
    /// `Accepted`: the guest acknowledged, preload is still owed) to
    /// `Claimed`.
    pub fn claim_due_schedule(&self, schedule_id: &str, now_ms: i64) -> Result<bool, StorageError> {
        let Some(revision) = self.schedule_revision(schedule_id)? else {
            return Ok(false);
        };
        self.claim_due_schedule_revision(schedule_id, now_ms, revision)
    }

    pub(crate) fn claim_due_schedule_revision(
        &self,
        schedule_id: &str,
        now_ms: i64,
        revision: u64,
    ) -> Result<bool, StorageError> {
        let Ok(revision) = i64::try_from(revision) else {
            return Ok(false);
        };
        let conn = lock_mutex(&self.conn)?;
        let changed = conn
            .execute(
                "UPDATE schedules
                 SET status = 'Claimed'
                 WHERE schedule_id = ?1
                   AND status IN ('Planned', 'WaitingForPeer', 'Accepted')
                   AND planned_preload_utc_ms <= ?2
                   AND scheduled_start_utc_ms > ?2 AND schedule_revision=?3",
                params![schedule_id, now_ms, revision],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(changed == 1)
    }

    /// Recover schedules left in `Claimed` by a process crash. A claimed
    /// schedule has not reached `Transferring`, so it is safe to return it to
    /// the retryable waiting state.
    pub fn recover_claimed_schedules(&self, now_ms: i64) -> Result<usize, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "UPDATE schedules
             SET status = 'WaitingForPeer'
             WHERE status = 'Claimed'
               AND planned_preload_utc_ms <= ?1",
            params![now_ms],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))
    }

    /// Update the planned preload deadline of a schedule (rescheduling).
    /// Conditional on a live state so a stale `ScheduleUpdate` cannot edit a
    /// cancelled, deleted or finished schedule back into existence.
    pub fn update_schedule_preload(
        &self,
        schedule_id: &str,
        planned_preload_utc_ms: i64,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let _changed = conn
            .execute(
                "UPDATE schedules SET schedule_revision=schedule_revision+CASE WHEN planned_preload_utc_ms!=?1 THEN 1 ELSE 0 END, invitation_answer=CASE WHEN planned_preload_utc_ms!=?1 THEN NULL ELSE invitation_answer END, status=CASE WHEN planned_preload_utc_ms!=?1 THEN 'Planned' ELSE status END, planned_preload_utc_ms = ?1 \
                 WHERE schedule_id = ?2 \
                   AND status IN ('Planned', 'WaitingForPeer', 'Accepted')",
                params![planned_preload_utc_ms, schedule_id],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        // changed == 0 is a legitimate no-op: the guest applies the host's
        // updates and a late one may already be terminal. The host-facing
        // edit path checks editability itself before broadcasting.
        Ok(())
    }

    /// Update the media id of a schedule, under the same live-state guard as
    /// `update_schedule_preload`.
    pub fn update_schedule_media(
        &self,
        schedule_id: &str,
        media_id: &str,
    ) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let _changed = conn
            .execute(
                "UPDATE schedules SET schedule_revision=schedule_revision+CASE WHEN media_id!=?1 THEN 1 ELSE 0 END, invitation_answer=CASE WHEN media_id!=?1 THEN NULL ELSE invitation_answer END, status=CASE WHEN media_id!=?1 THEN 'Planned' ELSE status END, media_id = ?1 \
                 WHERE schedule_id = ?2 \
                   AND status IN ('Planned', 'WaitingForPeer', 'Accepted')",
                params![media_id, schedule_id],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        // changed == 0 is a legitimate no-op: the guest applies the host's
        // updates and a late one may already be terminal. The host-facing
        // edit path checks editability itself before broadcasting.
        Ok(())
    }

    /// Current status of one schedule row, including tombstones. `None` when
    /// the id has never existed.
    pub fn schedule_status(&self, schedule_id: &str) -> Result<Option<String>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare("SELECT status FROM schedules WHERE schedule_id = ?1")
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut rows = stmt
            .query_map(params![schedule_id], |row| row.get::<_, String>(0))
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        match rows.next() {
            Some(row) => Ok(Some(row.map_err(|e| StorageError::Sqlite(e.to_string()))?)),
            None => Ok(None),
        }
    }

    /// Atomically edit a live schedule's media, preload deadline and start
    /// time in one UPDATE. Returns the number of rows changed: 0 when the id
    /// was deleted, cancelled or finished, so an edit racing a delete can
    /// never report success against a tombstone.
    pub fn edit_schedule(
        &self,
        schedule_id: &str,
        media_id: &str,
        planned_preload_utc_ms: i64,
        scheduled_start_utc_ms: i64,
    ) -> Result<usize, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let changed = conn
            .execute(
                "UPDATE schedules
                 SET schedule_revision=schedule_revision+CASE WHEN media_id!=?1 OR planned_preload_utc_ms!=?2 OR scheduled_start_utc_ms!=?3 THEN 1 ELSE 0 END,
                     invitation_answer=CASE WHEN media_id!=?1 OR planned_preload_utc_ms!=?2 OR scheduled_start_utc_ms!=?3 THEN NULL ELSE invitation_answer END,
                     status=CASE WHEN media_id!=?1 OR planned_preload_utc_ms!=?2 OR scheduled_start_utc_ms!=?3 THEN 'Planned' ELSE status END,
                     media_id=?1, planned_preload_utc_ms=?2, scheduled_start_utc_ms=?3
                 WHERE schedule_id=?4
                   AND status IN ('Planned','WaitingForPeer','Accepted','Claimed','Transferring','Ready','PreloadFailed')",
                params![
                    media_id,
                    planned_preload_utc_ms,
                    scheduled_start_utc_ms,
                    schedule_id
                ],
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(changed)
    }

    // ── Cache Entries ──────────────────────────────────────────────────────

    /// Store or update a cache entry.
    pub fn upsert_cache_entry(&self, entry: &StoredCacheEntry) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "INSERT OR REPLACE INTO cache_entries
             (media_id, filename, file_size, full_hash, cache_root, bytes_available, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                entry.media_id,
                entry.filename,
                i64::try_from(entry.file_size)
                    .map_err(|_| StorageError::Sqlite("file_size overflows i64".to_string()))?,
                entry.full_hash,
                entry.cache_root,
                i64::try_from(entry.bytes_available).map_err(|_| {
                    StorageError::Sqlite("bytes_available overflows i64".to_string())
                })?,
                entry.created_at_ms,
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    fn decode_cache_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredCacheEntry> {
        let file_size: i64 = row.get(2)?;
        let bytes_available: i64 = row.get(5)?;
        Ok(StoredCacheEntry {
            media_id: row.get(0)?,
            filename: row.get(1)?,
            file_size: u64::try_from(file_size).unwrap_or(0),
            full_hash: row.get(3)?,
            cache_root: row.get(4)?,
            bytes_available: u64::try_from(bytes_available).unwrap_or(0),
            created_at_ms: row.get(6)?,
        })
    }

    /// A retention decision concerns one registered ID, not the full cache.
    pub(crate) fn cache_entry(
        &self,
        media_id: &str,
    ) -> Result<Option<StoredCacheEntry>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.query_row(
            "SELECT media_id, filename, file_size, full_hash, cache_root, bytes_available, created_at_ms
             FROM cache_entries WHERE media_id=?1",
            params![media_id],
            Self::decode_cache_entry,
        )
        .optional()
        .map_err(|e| StorageError::Sqlite(e.to_string()))
    }

    /// Get all cache entries.
    pub fn list_cache_entries(&self) -> Result<Vec<StoredCacheEntry>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT media_id, filename, file_size, full_hash, cache_root, bytes_available, created_at_ms
                 FROM cache_entries",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([], Self::decode_cache_entry)
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut entries = Vec::new();
        for row in rows {
            entries.push(row.map_err(|e| StorageError::Sqlite(e.to_string()))?);
        }
        Ok(entries)
    }

    /// Delete a cache entry by media_id.
    pub fn delete_cache_entry(&self, media_id: &str) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "DELETE FROM cache_entries WHERE media_id = ?1",
            params![media_id],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    // ── Chat Messages ──────────────────────────────────────────────────────

    /// Persist a chat message.
    pub fn insert_chat_message(&self, msg: &StoredChatMessage) -> Result<(), StorageError> {
        let conn = lock_mutex(&self.conn)?;
        conn.execute(
            "INSERT OR IGNORE INTO chat_messages
             (message_id, room_id, sender, body, created_host_time_us)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                msg.message_id,
                msg.room_id,
                msg.sender,
                msg.body,
                msg.created_host_time_us,
            ],
        )
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// Get recent chat messages for a room.
    pub fn get_chat_messages(
        &self,
        room_id: &str,
        limit: usize,
    ) -> Result<Vec<StoredChatMessage>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT message_id, room_id, sender, body, created_host_time_us
                 FROM chat_messages
                 WHERE room_id = ?1
                 ORDER BY created_host_time_us DESC
                 LIMIT ?2",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map(params![room_id, limit as i64], |row| {
                Ok(StoredChatMessage {
                    message_id: row.get(0)?,
                    room_id: row.get(1)?,
                    sender: row.get(2)?,
                    body: row.get(3)?,
                    created_host_time_us: row.get(4)?,
                })
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut messages = Vec::new();
        for row in rows {
            messages.push(row.map_err(|e| StorageError::Sqlite(e.to_string()))?);
        }
        messages.reverse();
        Ok(messages)
    }

    // ── Scheduling helpers ────────────────────────────────────────────────

    // NOTE: the preload-deadline formula
    // previously lived here as a DUPLICATE that divided bytes by a
    // bits-per-second goodput without ×8 (reading the transfer as 8×
    // faster than reality and scheduling preload 8× too late). There is
    // exactly ONE canonical implementation now:
    // `scheduling::calculate_preload_start` (bits-correct). Callers and
    // tests route through it; this storage layer never recomputes the
    // formula.

    /// Return all schedules whose planned preload time has passed but which
    /// have not yet started (status = "Planned") — these are overdue for
    /// preload initiation.
    pub fn overdue_schedules(&self) -> Result<Vec<StoredSchedule>, StorageError> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        self.due_schedules(now_ms)
    }

    /// Schedules due for preload at the given `now_ms` (injectable clock):
    /// status "Planned" or "WaitingForPeer" (both not-yet-started) and
    /// `planned_preload_utc_ms <= now_ms`.
    pub fn due_schedules(&self, now_ms: i64) -> Result<Vec<StoredSchedule>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT schedule_id, room_id, media_id, scheduled_start_utc_ms,
                        planned_preload_utc_ms, guest_device_id, status, created_at_ms
                 FROM schedules
                 WHERE status IN ('Planned', 'WaitingForPeer', 'Accepted')
                   AND planned_preload_utc_ms <= ?1 AND scheduled_start_utc_ms > ?1
                 ORDER BY planned_preload_utc_ms",
            )
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map(params![now_ms], |row| {
                Ok(StoredSchedule {
                    schedule_id: row.get(0)?,
                    room_id: row.get(1)?,
                    media_id: row.get(2)?,
                    scheduled_start_utc_ms: row.get(3)?,
                    planned_preload_utc_ms: row.get(4)?,
                    guest_device_id: row.get(5)?,
                    status: row.get(6)?,
                    created_at_ms: row.get(7)?,
                })
            })
            .map_err(|e| StorageError::Sqlite(e.to_string()))?;
        let mut schedules = Vec::new();
        for row in rows {
            schedules.push(row.map_err(|e| StorageError::Sqlite(e.to_string()))?);
        }
        Ok(schedules)
    }

    /// The earliest future preload deadline among still-pending schedules
    /// (Planned or WaitingForPeer) after `now_ms` (injectable clock).
    /// `None` when nothing is pending.
    pub fn next_preload_deadline(&self, now_ms: i64) -> Result<Option<i64>, StorageError> {
        let conn = lock_mutex(&self.conn)?;
        let result = conn.query_row(
            "SELECT MIN(planned_preload_utc_ms)
             FROM schedules
             WHERE status IN ('Planned', 'WaitingForPeer', 'Accepted')
               AND planned_preload_utc_ms > ?1 AND scheduled_start_utc_ms > ?1",
            params![now_ms],
            |row| row.get::<_, Option<i64>>(0),
        );
        match result {
            Ok(deadline) => Ok(deadline),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(StorageError::Sqlite(e.to_string())),
        }
    }

    // ── Cache retention ───────────────────────────────────────────────────

    /// Retention action: Keep leaves the cache entry untouched.
    pub fn retention_keep(&self, _media_id: &str) -> Result<(), StorageError> {
        // No-op: the cache entry remains as-is.
        Ok(())
    }

    /// Retention action: Remove deletes only the Movie Party cache entry and
    /// any associated cached data on disk.  Never deletes the host's
    /// original media file.
    pub fn retention_remove(&self, media_id: &str) -> Result<(), StorageError> {
        // Delete the cache entry from the database
        self.delete_cache_entry(media_id)?;
        Ok(())
    }
}

/// Run one SQL batch, mapping rusqlite failures into [`StorageError`].
///
/// The `sql` is always an internal `MIGRATION_*` literal — never user input.
fn exec_sql(conn: &Connection, sql: &str) -> Result<(), StorageError> {
    conn.execute_batch(sql)
        .map_err(|e| StorageError::Sqlite(e.to_string()))
}

/// True when `table` has a column named `column`.
///
/// Lets the runner make `ALTER TABLE ... ADD COLUMN` steps idempotent: a
/// database interrupted between the `ALTER` and the `user_version` stamp
/// still reports the old version, so the step is re-entered — and without
/// this check it would die on `duplicate column name` (F51).
///
/// `table`/`column` are always internal literals, never user input, so the
/// interpolated `PRAGMA table_info` cannot be influenced from outside.
fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool, StorageError> {
    let mut statement = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| StorageError::Sqlite(e.to_string()))?;

    for name in columns {
        if name.map_err(|e| StorageError::Sqlite(e.to_string()))? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

// ── Migrations ──────────────────────────────────────────────────────────────

const MIGRATION_001: &str = "
CREATE TABLE IF NOT EXISTS device_identity (
    device_id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    public_key TEXT NOT NULL,
    platform TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    key_label TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS schedules (
    schedule_id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL,
    media_id TEXT NOT NULL,
    scheduled_start_utc_ms INTEGER NOT NULL,
    planned_preload_utc_ms INTEGER NOT NULL,
    guest_device_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'Planned',
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS cache_entries (
    media_id TEXT PRIMARY KEY,
    filename TEXT NOT NULL,
    file_size INTEGER NOT NULL,
    full_hash TEXT NOT NULL,
    cache_root TEXT NOT NULL,
    bytes_available INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS chat_messages (
    message_id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL,
    sender TEXT NOT NULL,
    body TEXT NOT NULL,
    created_host_time_us INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_schedules_start ON schedules(scheduled_start_utc_ms);
CREATE INDEX IF NOT EXISTS idx_chat_room ON chat_messages(room_id, created_host_time_us);
";

/// v2: M4 moved private identity material into the platform secure store and
/// needs a stable Keychain/Credential Manager entry label beside public metadata.
/// The conditional migration also repairs databases produced by the prior v1
/// schema declaration, which recorded `user_version = 1` without this column.
const MIGRATION_002: &str = "
ALTER TABLE device_identity ADD COLUMN key_label TEXT NOT NULL DEFAULT '';
";

/// v3: persistent per-provider Provider Shared capture
/// diagnostics — the empirical classification record (§38:
/// provider support is empirical, never guessed). `shared_available`
/// flips only when a real diagnostic on this device verified capture.
const MIGRATION_003: &str = "
CREATE TABLE IF NOT EXISTS providers (
    provider_id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    shared_available INTEGER NOT NULL DEFAULT 0,
    shared_reason TEXT NOT NULL DEFAULT '',
    verified_at_ms INTEGER,
    sample_seconds INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_providers_recent ON providers(provider_id, verified_at_ms);
";

/// v4: saved movie-partner friends — the chosen Tailscale tailnet peers.
/// `peer_key` (full MagicDNS name) is the stable identity; IP and probe
/// results are cached observations that refresh on each verification.
const MIGRATION_004: &str = "
CREATE TABLE IF NOT EXISTS friends (
    peer_key TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    ip TEXT,
    added_at_ms INTEGER NOT NULL,
    last_verified_at_ms INTEGER,
    last_path TEXT,
    last_latency_ms INTEGER
);
";

/// v5: explicit friend connection states for the Tailscale friend
/// architecture. The Movie Party friend identity (peer_key + editable
/// display name) stays separate from the Tailnet node identity; this
/// column records WHERE the friend is in the external-user invitation
/// flow:
///   INVITED            — accepted from a movieparty://friend link; the
///                        friend's device has not been observed in this
///                        device's tailnet status yet.
///   TAILSCALE_JOINED   — the expected peer IS in the live tailnet
///                        status with a usable address (the friend
///                        authenticated with THEIR OWN Tailscale identity
///                        and joined/authorized on the tailnet).
///   MOVIE_PARTY_VERIFIED — a real `tailscale ping` answered through
///                        the tunnel (Movie Party-level verification).
/// ONLINE/OFFLINE is derived at read time from the live status and is
/// never persisted — it is an observation, not an identity fact.
/// `pending` is a transient label meaning "INVITED and not yet joined".
///
/// The step is split in two so the runner can make the `ADD COLUMN` half
/// conditional: `ALTER TABLE ... ADD COLUMN` is NOT idempotent in SQLite,
/// and re-running it is exactly what bricked databases (F51 —
/// `duplicate column name: connection_state`).
const MIGRATION_005_ADD_COLUMN: &str = "
ALTER TABLE friends ADD COLUMN connection_state TEXT NOT NULL DEFAULT 'INVITED';
";

/// v5 (part 2): map v4 rows onto the new states.
///
/// Idempotent by construction, which matters because this runs again on a
/// database that was physically altered but still reports `user_version`
/// 4 (the interrupted-F51 state). The first statement only lifts rows
/// still sitting on the column default, so a resumed run can never demote
/// a row that a later code path already promoted; the second only ever
/// promotes.
const MIGRATION_005_BACKFILL: &str = "
UPDATE friends SET connection_state = 'TAILSCALE_JOINED'
    WHERE connection_state = 'INVITED' AND ip IS NOT NULL;
UPDATE friends SET connection_state = 'MOVIE_PARTY_VERIFIED'
    WHERE last_verified_at_ms IS NOT NULL;
";

/// v6: friendship is a claim about a device IDENTITY, so the row must be able to
/// say which key it trusts, which lifecycle stage the friendship is in, and — for
/// `Removed`/`Blocked` — must keep saying so after a restart. `connection_state`
/// stays what it always was: where the peer is on the network. Trust is separate,
/// because the two answer different questions and must not overwrite each other.
/// One stored invitation, as the receiving side needs it to decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteRecord {
    /// SENT for an offer this device issued, RECEIVED for one addressed to it.
    /// The direction is part of the row's authority: only a RECEIVED row can be
    /// accepted here, so a local caller cannot turn our own outgoing link into a
    /// friendship with ourselves.
    pub direction: String,
    pub device_id: String,
    pub public_key: String,
    pub peer_key: String,
    pub display_name: String,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
    pub outcome: String,
}

/// An invitation addressed to this device that is still waiting on a decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingInvite {
    pub nonce: String,
    pub device_id: String,
    pub public_key: String,
    pub peer_key: String,
    pub display_name: String,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
}

/// An invitation this device issued and nobody has accepted yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentInviteRecord {
    pub nonce: String,
    pub recipient_peer_key: Option<String>,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
}

/// What the single acceptance transaction did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptOutcome {
    /// The invitation was pending and the friendship was written with it.
    Applied,
    /// The invitation had already been settled ACCEPTED but the friendship row
    /// was missing or unbound — an interrupted acceptance. The friendship is now
    /// complete without consuming anything a second time.
    Recovered,
    /// Already accepted, friendship intact: a repeat decision changes nothing.
    AlreadyAccepted,
    /// Declined, revoked or expired: refused.
    Settled,
}

/// One invitation's exchange state: what the link asked for, who accepted it,
/// and what the issuer answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteExchange {
    pub nonce: String,
    pub direction: String,
    /// The device that issued the invitation. On a SENT row this is our own
    /// identity; on a RECEIVED row it is the sender the acceptance must target.
    pub issuer_device_id: String,
    pub issuer_public_key: String,
    pub issuer_peer_key: String,
    pub display_name: String,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
    pub outcome: String,
    pub acceptor_device_id: Option<String>,
    pub acceptor_public_key: Option<String>,
    pub acceptor_peer_key: Option<String>,
    pub acceptor_display_name: Option<String>,
    pub ack_at_ms: Option<i64>,
    pub ack_attempts: i64,
}

/// What the issuer's single acceptance transaction decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssuerAcceptance {
    /// The invitation was pending and the friendship was written with it.
    Accepted,
    /// The same device asked again: idempotent, nothing new was created.
    AlreadyAccepted,
    /// A different device presented an invitation already used by someone else.
    Spent,
    /// The issuer withdrew this invitation.
    Revoked,
    /// The invitation lapsed before the acceptance reached us.
    Expired,
    /// No such invitation was ever issued here.
    Unknown,
    /// The issuer has blocked this identity.
    Blocked,
    /// The acceptor's device identity contradicts a friendship already on file
    /// for that peer key (identity substitution), so nothing was changed.
    IdentityConflict,
}

/// What a signed answer changed on the recipient side.
///
/// A transaction that ran is not a friendship: only [`RecipientAck::Accepted`]
/// says the contact row moved, and every other value leaves trust alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecipientAck {
    /// The answer landed on the open invitation and the contact is now a friend.
    Accepted,
    /// The same answer arrived again for the invitation it already settled.
    AlreadyApplied,
    /// The invitation was answered by a different decision, or is not open.
    Settled,
    /// A newer invitation for the same identity is pending: this answer belongs
    /// to the one it superseded and may not decide the newer one.
    Superseded,
    /// The invitation lapsed before the answer arrived; nothing was promoted.
    Expired,
    /// The contact is blocked or gone: no trust state changed.
    Refused,
    /// The answer names a device or key this invitation was not prepared for.
    IdentityMismatch,
    /// No such invitation was ever received here.
    Unknown,
}

/// Facts a retry needs to rebuild the signed acceptance after a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAcceptance {
    pub nonce: String,
    pub issuer_device_id: String,
    pub issuer_public_key: String,
    pub issuer_peer_key: String,
    pub issuer_display_name: String,
    pub expires_at_ms: i64,
    pub acceptor_peer_key: String,
    pub acceptor_display_name: String,
}

/// What preparing a local acceptance produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepareAcceptance {
    /// The ledger row is open and the contact row is waiting for confirmation.
    Ready,
    /// Already accepted, revoked, expired, or not an invitation we received.
    Settled,
    /// This peer name is bound to a different device; nothing was changed.
    IdentityConflict,
}

fn migration_006_add_column(column: &str) -> String {
    let declaration = match column {
        "peer_device_id" => "TEXT",
        "public_key" => "TEXT",
        // No default: an absent trust state must never read as a claim of
        // friendship. The backfill below sets it explicitly for every row.
        "trust_state" => "TEXT",
        "state_changed_at_ms" => "INTEGER",
        other => unreachable!("v6 asks for an unknown column {other}"),
    };
    format!("ALTER TABLE friends ADD COLUMN {column} {declaration};")
}

/// v6 (part 2): the invite ledger. One row per issued or received invitation,
/// keyed by its nonce, so an answered, declined, revoked or lapsed invite can
/// never be accepted again. `CREATE TABLE IF NOT EXISTS` is idempotent, so an
/// interrupted step resumes without a guard.
const MIGRATION_006_INVITES: &str = "
CREATE TABLE IF NOT EXISTS friend_invites (
    nonce            TEXT PRIMARY KEY,
    direction        TEXT NOT NULL CHECK (direction IN ('SENT', 'RECEIVED')),
    peer_device_id   TEXT NOT NULL,
    public_key       TEXT NOT NULL,
    peer_key         TEXT NOT NULL,
    display_name     TEXT NOT NULL,
    issued_at_ms     INTEGER NOT NULL,
    expires_at_ms    INTEGER NOT NULL,
    outcome          TEXT NOT NULL DEFAULT 'PENDING'
                     CHECK (outcome IN ('PENDING', 'ACCEPTED', 'DECLINED', 'REVOKED', 'EXPIRED')),
    updated_at_ms    INTEGER NOT NULL
);
";

/// v6 (part 3): place every pre-existing friend on the new lifecycle.
///
/// A row already treated as a friend becomes `ACCEPTED`; one still waiting on an
/// invitation becomes `INVITED`. Their `public_key` stays NULL, which is the
/// honest answer: this build never recorded an identity for them, so they must
/// re-invite before their key can be trusted. Idempotent because it only ever
/// touches rows with no trust state yet, and never demotes one that has it.
/// Batch 9: which friend an issued invitation was handed to.
///
/// `friend_invites` records the inviter's own identity (an invite is signed by
/// the device that created it, so `peer_key` is *ours*), which means nothing in
/// the ledger could answer "have I already asked this person?". The wizard needs
/// that to report a duplicate request from storage rather than inferring it from
/// a trust state.
const MIGRATION_007_ADD_COLUMN: &str =
    "ALTER TABLE friend_invites ADD COLUMN recipient_peer_key TEXT;";

const MIGRATION_007_INDEX: &str = "CREATE INDEX IF NOT EXISTS idx_friend_invites_recipient \
    ON friend_invites (recipient_peer_key, direction, outcome);";

/// v8: the shared watchlist.
///
/// One row per proposed movie. The full entry travels as a JSON payload
/// because the watchlist merges whole rows (last-writer-wins), so the columns
/// the merge actually filters or orders by are also lifted out and indexed:
/// tombstones, priority and proposal time.
const MIGRATION_008_WATCHLIST: &str = "
CREATE TABLE IF NOT EXISTS watchlist_entries (
    entry_id        TEXT PRIMARY KEY,
    payload         TEXT NOT NULL,
    priority        INTEGER NOT NULL,
    watched         INTEGER NOT NULL CHECK (watched IN (0, 1)),
    deleted         INTEGER NOT NULL CHECK (deleted IN (0, 1)),
    updated_at_ms   INTEGER NOT NULL,
    created_at_ms   INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_watchlist_order
    ON watchlist_entries (deleted, priority DESC, created_at_ms);
";

/// v9: interrupted parties for Continue watching.
///
/// The candidate travels as a JSON payload (it is read whole and re-validated
/// on the way out); only the recency column is lifted out so the prune query
/// can order without parsing every row.
const MIGRATION_009_CONTINUE_WATCHING: &str = "
CREATE TABLE IF NOT EXISTS continue_watching (
    session_id      TEXT PRIMARY KEY,
    payload         TEXT NOT NULL,
    updated_at_ms   INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_continue_watching_recent
    ON continue_watching (updated_at_ms DESC);
";

const MIGRATION_010_SOCIAL: &str = "
CREATE TABLE IF NOT EXISTS social_recommendations (
    recommendation_id TEXT PRIMARY KEY,
    payload           TEXT NOT NULL,
    deleted           INTEGER NOT NULL CHECK (deleted IN (0, 1)),
    updated_at_ms     INTEGER NOT NULL,
    created_at_ms     INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_social_recommendations_order
    ON social_recommendations (deleted, created_at_ms);

CREATE TABLE IF NOT EXISTS social_watch_history (
    history_id    TEXT PRIMARY KEY,
    payload       TEXT NOT NULL,
    deleted       INTEGER NOT NULL CHECK (deleted IN (0, 1)),
    device_id     TEXT NOT NULL,
    started_at_ms INTEGER NOT NULL,
    ended_at_ms   INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_social_history_recent
    ON social_watch_history (deleted, ended_at_ms DESC);

CREATE TABLE IF NOT EXISTS social_viewing_stats (
    device_id     TEXT PRIMARY KEY,
    payload       TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS social_playlists (
    playlist_id   TEXT PRIMARY KEY,
    payload       TEXT NOT NULL,
    deleted       INTEGER NOT NULL CHECK (deleted IN (0, 1)),
    updated_at_ms INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_social_playlists_order
    ON social_playlists (deleted, created_at_ms);

-- One row, id pinned to 0: the owner's privacy switches.
CREATE TABLE IF NOT EXISTS social_preferences (
    id            INTEGER PRIMARY KEY CHECK (id = 0),
    share_history INTEGER NOT NULL CHECK (share_history IN (0, 1)),
    share_stats   INTEGER NOT NULL CHECK (share_stats IN (0, 1))
);

-- The discovery index: one row per searchable document, restated from the
-- social tables on every rebuild, so it can never drift from them.
CREATE TABLE IF NOT EXISTS social_search_docs (
    kind          TEXT NOT NULL,
    document_id   TEXT NOT NULL,
    title         TEXT NOT NULL,
    note          TEXT NOT NULL,
    provider      TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (kind, document_id)
);
CREATE INDEX IF NOT EXISTS idx_social_search_docs_recent
    ON social_search_docs (updated_at_ms DESC);

-- The inverted index: lowercase tokens with the field they came from and how
-- often they occur there. The primary key is what makes reindexing idempotent.
CREATE TABLE IF NOT EXISTS social_search_terms (
    term        TEXT NOT NULL,
    kind        TEXT NOT NULL,
    document_id TEXT NOT NULL,
    field       TEXT NOT NULL,
    occurrences INTEGER NOT NULL,
    PRIMARY KEY (term, kind, document_id, field)
);
CREATE INDEX IF NOT EXISTS idx_social_search_terms_prefix
    ON social_search_terms (term, kind);
";

/// M14: the phones the desktop has paired for remote control. The token is
/// stored only as a SHA-256 digest, so the database itself grants nothing.
const MIGRATION_011_MOBILE_DEVICES: &str = "
CREATE TABLE IF NOT EXISTS mobile_devices (
    device_id        TEXT PRIMARY KEY,
    name             TEXT NOT NULL,
    platform         TEXT NOT NULL,
    token_hash       TEXT NOT NULL UNIQUE,
    capabilities     INTEGER NOT NULL,
    created_at_ms    INTEGER NOT NULL,
    last_seen_at_ms  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_mobile_devices_seen
    ON mobile_devices (last_seen_at_ms);
";

/// v12: the reciprocal acknowledgement.
///
/// Until now a RECEIVED invitation settled to ACCEPTED as soon as the recipient
/// clicked, and a SENT invitation could always be accepted because nothing ever
/// told the issuer. These columns record who actually accepted which link and
/// how the issuer answered:
///
/// * `acceptor_*` is filled on **both** sides — on a RECEIVED row when this
///   device starts accepting, on a SENT row when the issuer applies the
///   acceptance. It is what makes "accepted by device X" a stored fact rather
///   than something re-derived from a link.
/// * `ack_at_ms` is when the issuer decided, `ack_attempts` how many times the
///   recipient has tried to reach them. A pending row with attempts > 0 is an
///   honest "we asked, they have not answered".
fn migration_012_add_column(column: &str) -> String {
    let declaration = match column {
        "acceptor_device_id"
        | "acceptor_public_key"
        | "acceptor_peer_key"
        | "acceptor_display_name" => "TEXT",
        "ack_at_ms" => "INTEGER",
        // Existing rows have never been acknowledged: zero attempts is the
        // truthful default, not a missing value.
        "ack_attempts" => "INTEGER NOT NULL DEFAULT 0",
        other => unreachable!("v12 asks for an unknown column {other}"),
    };
    format!("ALTER TABLE friend_invites ADD COLUMN {column} {declaration};")
}

const MIGRATION_012_INDEX: &str = "CREATE INDEX IF NOT EXISTS idx_friend_invites_ack \
    ON friend_invites (direction, outcome, acceptor_device_id);";

const MIGRATION_006_BACKFILL: &str = "
UPDATE friends SET trust_state = 'ACCEPTED',
    state_changed_at_ms = COALESCE(state_changed_at_ms, added_at_ms)
    WHERE trust_state IS NULL
      AND connection_state IN ('TAILSCALE_JOINED', 'MOVIE_PARTY_VERIFIED');
UPDATE friends SET trust_state = 'INVITED',
    state_changed_at_ms = COALESCE(state_changed_at_ms, added_at_ms)
    WHERE trust_state IS NULL;
";

// ── Tests ───────────────────────────────────────────────────────────────────
/// Read the `user_version` schema header, propagating a read failure.
///
/// Deliberately NOT `.unwrap_or(0)`. `0` means "no schema yet" and is below
/// every supported version, so coercing an unreadable header to 0 would let a
/// database this build cannot understand pass the `SchemaTooNew` guard in
/// [`MoviePartyDb::run_migrations`] and have migrations applied to it. This is
/// a separate function so that contract is directly testable.
/// Map one `mobile_devices` row. Column order is fixed by the queries above.
fn mobile_device_from_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<crate::mobile::PairedDevice> {
    Ok(crate::mobile::PairedDevice {
        device_id: row.get(0)?,
        name: row.get(1)?,
        platform: row.get(2)?,
        token_hash: row.get(3)?,
        capabilities: row.get::<_, i64>(4)? as u8,
        created_at_ms: row.get(5)?,
        last_seen_at_ms: row.get(6)?,
    })
}

fn ensure_supported_schema(conn: &Connection) -> Result<i32, StorageError> {
    let current = read_schema_version(conn)?;
    if current > CURRENT_SCHEMA_VERSION {
        return Err(StorageError::SchemaTooNew {
            found: current,
            supported: CURRENT_SCHEMA_VERSION,
        });
    }
    Ok(current)
}

fn read_schema_version(conn: &Connection) -> Result<i32, StorageError> {
    conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0))
        .map_err(|e| StorageError::Sqlite(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_database_and_runs_migrations() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let version = db.schema_version().expect("version");
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
    }

    /// M12 upgrade path: an install that is already on v9 gains the social
    /// tables in place, without losing what it had stored.
    fn paired_phone(device_id: &str, token: &str, capabilities: u8) -> crate::mobile::PairedDevice {
        crate::mobile::PairedDevice {
            device_id: device_id.into(),
            name: "Ann's iPhone".into(),
            platform: "iOS".into(),
            token_hash: crate::mobile::token_hash(token),
            capabilities,
            created_at_ms: 1_000,
            last_seen_at_ms: 1_000,
        }
    }

    #[test]
    fn mobile_devices_round_trip_and_revocation_removes_the_credential() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let granted = crate::mobile::Capability::default_grant();
        db.upsert_mobile_device(&paired_phone("dev-a", "token-a", granted))
            .expect("stored");
        db.upsert_mobile_device(&paired_phone("dev-b", "token-b", 1))
            .expect("stored");

        let listed = db.list_mobile_devices().expect("listed");
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].device_id, "dev-a");
        assert_eq!(listed[0].capabilities, granted);

        let found = db
            .mobile_device_by_token_hash(&crate::mobile::token_hash("token-a"))
            .expect("lookup");
        assert_eq!(found.map(|device| device.name), Some("Ann's iPhone".into()));
        assert!(db
            .mobile_device_by_token_hash("not-a-digest")
            .expect("lookup")
            .is_none());

        assert!(db.delete_mobile_device("dev-a").expect("deleted"));
        assert!(!db.delete_mobile_device("dev-a").expect("second delete"));
        assert!(db
            .mobile_device_by_token_hash(&crate::mobile::token_hash("token-a"))
            .expect("lookup")
            .is_none());
        assert_eq!(db.list_mobile_devices().expect("listed").len(), 1);
    }

    #[test]
    fn mobile_device_capabilities_narrow_in_place_and_last_seen_moves() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        db.upsert_mobile_device(&paired_phone(
            "dev-a",
            "token-a",
            crate::mobile::Capability::default_grant(),
        ))
        .expect("stored");

        let narrowed = crate::mobile::mask(&[crate::mobile::Capability::ViewRoom]);
        assert!(db
            .set_mobile_device_capabilities("dev-a", narrowed)
            .expect("updated"));
        let stored = db
            .mobile_device_by_token_hash(&crate::mobile::token_hash("token-a"))
            .expect("lookup")
            .expect("present");
        assert_eq!(stored.capabilities, narrowed);
        // The credential and the pairing time survive a permission change.
        assert_eq!(stored.created_at_ms, 1_000);
        assert!(!db
            .set_mobile_device_capabilities("missing", narrowed)
            .expect("updated"));

        db.touch_mobile_device("dev-a", 5_000).expect("touched");
        let touched = db.list_mobile_devices().expect("listed");
        assert_eq!(touched[0].last_seen_at_ms, 5_000);
    }

    #[test]
    fn mobile_devices_unseen_for_long_are_purged() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        db.upsert_mobile_device(&paired_phone("dev-a", "token-a", 1))
            .expect("stored");
        db.touch_mobile_device("dev-a", 10_000).expect("touched");
        assert_eq!(db.purge_mobile_devices_before(9_999).expect("purged"), 0);
        assert_eq!(db.purge_mobile_devices_before(10_001).expect("purged"), 1);
        assert!(db.list_mobile_devices().expect("listed").is_empty());
    }

    /// M14 upgrade path: an install on v10 gains the device table in place and
    /// keeps everything else it had stored.
    #[test]
    fn migration_v11_adds_mobile_devices_to_a_v10_database() {
        let dir = std::env::temp_dir().join(format!("mp-mobile-mig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("mobile.db");
        {
            let db = MoviePartyDb::open(&db_path).expect("open at v11");
            db.upsert_mobile_device(&paired_phone("dev-a", "token-a", 1))
                .expect("stored");
        }
        {
            let conn = Connection::open(&db_path).expect("open raw");
            conn.execute_batch(
                "DROP TABLE IF EXISTS mobile_devices;
                 PRAGMA user_version=10;",
            )
            .expect("rewind to v10");
            let has_table: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='mobile_devices'",
                    [],
                    |row| row.get(0),
                )
                .expect("count");
            assert_eq!(has_table, 0, "the fixture must look like v10");
        }

        let db = MoviePartyDb::open(&db_path).expect("migrate to the current schema");
        assert_eq!(
            db.schema_version().expect("version"),
            CURRENT_SCHEMA_VERSION
        );
        assert!(db.list_mobile_devices().expect("listed").is_empty());
        db.upsert_mobile_device(&paired_phone("dev-b", "token-b", 1))
            .expect("pairing works after the upgrade");
        assert_eq!(db.list_mobile_devices().expect("listed").len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migration_v10_adds_social_tables_to_a_v9_database() {
        let dir = std::env::temp_dir().join(format!("mp-social-mig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("social.db");

        let stored = crate::social::Recommendation::new(
            crate::social::RecommendationInput {
                title: "Heat".into(),
                year: Some(1995),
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
        {
            let db = MoviePartyDb::open(&db_path).expect("open at v10");
            db.upsert_recommendation(&stored).expect("stored");
        }

        // Rewind the header and drop the M12 tables: exactly the shape of a
        // database written by the previous release.
        {
            let conn = Connection::open(&db_path).expect("open raw");
            conn.execute_batch(
                "DROP TABLE IF EXISTS social_recommendations;
                 DROP TABLE IF EXISTS social_watch_history;
                 DROP TABLE IF EXISTS social_viewing_stats;
                 DROP TABLE IF EXISTS social_playlists;
                 DROP TABLE IF EXISTS social_preferences;
                 DROP TABLE IF EXISTS social_search_terms;
                 DROP TABLE IF EXISTS social_search_docs;
                 PRAGMA user_version=9;",
            )
            .expect("rewind to v9");
            let has_table: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='social_playlists'",
                    [],
                    |row| row.get(0),
                )
                .expect("count");
            assert_eq!(has_table, 0, "the fixture must look like v9");
        }

        let db = MoviePartyDb::open(&db_path).expect("migrate to the current schema");
        assert_eq!(
            db.schema_version().expect("version"),
            CURRENT_SCHEMA_VERSION,
            "a v9 database must be brought all the way up, not left at v10"
        );
        // The tables are usable immediately and the old rows are gone with the
        // dropped table, so nothing half-migrated is offered to the UI.
        db.save_social_share_policy(crate::social::SharePolicy {
            share_history: true,
            share_stats: false,
        })
        .expect("policy saved");
        assert_eq!(
            db.social_share_policy().expect("policy"),
            crate::social::SharePolicy {
                share_history: true,
                share_stats: false
            }
        );
        db.upsert_episode_playlist(
            &crate::social::episodes::EpisodePlaylist::new("Season 1", vec![], "device-a", 1_000)
                .expect("playlist"),
        )
        .expect("playlist stored");
        assert_eq!(db.list_episode_playlists().expect("loaded").len(), 1);
        assert!(db.list_recommendations().expect("loaded").is_empty());
        // The discovery index is created by the same migration and is usable.
        assert_eq!(
            db.reindex_social(&[crate::social::search::SearchDoc {
                kind: crate::social::search::SearchKind::Recommendation,
                document_id: "rec-1".into(),
                title: "Heat".into(),
                note: String::new(),
                provider: String::new(),
                updated_at_ms: 1_000,
            }])
            .expect("indexed"),
            1
        );
        assert_eq!(
            db.search_social("heat", &[], 10).expect("searched").len(),
            1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m41g_watchlist_retained_overflow_matches_reopened_storage() {
        let dir = std::env::temp_dir().join(format!("m41g-overflow-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("watchlist.sqlite");
        let db = MoviePartyDb::open(&path).unwrap();
        let mut original = Vec::new();
        for i in 0..200 {
            let mut item =
                test_watchlist_entry(&format!("owned-{i:03}"), &format!("Movie {i}"), 1000);
            item.priority = 200 - i;
            db.upsert_watchlist_entry(&item).unwrap();
            original.push(item);
        }
        let mut deleted = test_watchlist_entry("deleted-before", "Deleted", 2000);
        deleted.deleted = true;
        db.upsert_watchlist_entry(&deleted).unwrap();
        let mut newcomer = test_watchlist_entry("new-high", "New high priority", 3000);
        newcomer.priority = 999;
        let before = db.list_watchlist_entries().unwrap();
        let received = db.merge_watchlist_entries(&[newcomer.clone()]).unwrap();
        drop(db);
        let db = MoviePartyDb::open(&path).unwrap();
        let reopened = db.list_watchlist_entries().unwrap();
        let live = |items: &[crate::watchlist::WatchlistEntry]| {
            items.iter().filter(|e| !e.deleted).count()
        };
        let ids = |items: &[crate::watchlist::WatchlistEntry]| {
            items
                .iter()
                .map(|e| e.entry_id.clone())
                .collect::<std::collections::BTreeSet<_>>()
        };
        println!("M41G actual overflow pre={} returned={} reopened={} retained_delete={} newcomer_first={}", live(&before), live(&received), live(&reopened), reopened.iter().any(|e| e == &deleted), received.first() == Some(&newcomer));
        assert_eq!(live(&before), 200);
        assert_eq!(live(&reopened), 201);
        assert_eq!(
            ids(&received),
            ids(&reopened),
            "return and durable dispositions must agree"
        );
        assert!(original.iter().all(|e| reopened.contains(e)));
        assert!(reopened.contains(&deleted));
        assert_eq!(received.first(), Some(&newcomer));
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn m41g_watchlist_three_offline_copies_reopen_conflict_and_bound_atomically() {
        let dir = std::env::temp_dir().join(format!("m41g-offline-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&dir).unwrap();
        let paths = ["a", "b", "c"].map(|id| dir.join(format!("{id}.db")));
        let dbs = paths.each_ref().map(|p| MoviePartyDb::open(p).unwrap());
        let base = test_watchlist_entry("shared", "Same film", 1000);
        for db in &dbs {
            db.upsert_watchlist_entry(&base).unwrap();
        }
        for i in 0..199 {
            dbs[0]
                .upsert_watchlist_entry(&test_watchlist_entry(
                    &format!("a-{i}"),
                    &format!("A {i}"),
                    1000,
                ))
                .unwrap();
        }
        for (i, db) in dbs.iter().enumerate() {
            let mut edit = base.clone();
            edit.updated_at_ms = 2000;
            edit.updated_by_device_id = format!("device-{i}");
            edit.priority = (10 + i) as u32;
            edit.watched = i == 1;
            edit.deleted = i == 2;
            db.upsert_watchlist_entry(&edit).unwrap();
            if i > 0 {
                db.upsert_watchlist_entry(&test_watchlist_entry(
                    &format!("offline-{i}"),
                    "Same film",
                    2500,
                ))
                .unwrap();
            }
        }
        let rows = dbs
            .each_ref()
            .map(|db| db.list_watchlist_entries_checked().unwrap());
        for (i, db) in dbs.iter().enumerate() {
            for j in [2, 0, 1] {
                if i != j {
                    for page in crate::watchlist::sync_pages(&rows[j], 160).unwrap() {
                        db.merge_watchlist_entries(&page).unwrap();
                    }
                }
            }
        }
        let expected = dbs[0].list_watchlist_entries_checked().unwrap();
        assert_eq!(expected.len(), 202);
        assert_eq!(expected.iter().filter(|r| !r.deleted).count(), 201);
        assert!(expected.iter().any(|r| r.entry_id == "shared" && r.deleted));
        assert_eq!(
            expected
                .iter()
                .filter(|r| r.title == "Same film" && !r.deleted)
                .count(),
            2,
            "separately proposed offline rows retained"
        );
        for db in &dbs {
            assert_eq!(db.list_watchlist_entries_checked().unwrap(), expected);
        }
        drop(dbs);
        for path in &paths {
            assert_eq!(
                MoviePartyDb::open(path)
                    .unwrap()
                    .list_watchlist_entries_checked()
                    .unwrap(),
                expected
            );
        }
        let db = MoviePartyDb::open_in_memory().unwrap();
        let inventory = (0..2048)
            .map(|i| test_watchlist_entry(&format!("full-{i}"), "Retained", 1000))
            .collect::<Vec<_>>();
        for page in crate::watchlist::sync_pages(&inventory, 160).unwrap() {
            db.merge_watchlist_entries(&page).unwrap();
        }
        let initial = db.list_watchlist_entries_checked().unwrap();
        let mut edited = initial[0].clone();
        edited.title = "Changed".into();
        edited.updated_at_ms = 3000;
        assert!(db
            .merge_watchlist_entries(&[
                edited.clone(),
                test_watchlist_entry("over-cap", "New", 3000)
            ])
            .is_err());
        assert_eq!(db.list_watchlist_entries_checked().unwrap(), initial);
        let mut invalid = test_watchlist_entry("invalid", "Valid", 3000);
        invalid.title = "".into();
        assert!(db.merge_watchlist_entries(&[edited, invalid]).is_err());
        assert_eq!(db.list_watchlist_entries_checked().unwrap(), initial);
        println!("M41G actual three reopened SQLite stores: 201 live (200 active), 1 tombstone; identical union, both overflow and malformed pages atomic; retained bound 2048 untouched");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn m41g_schedule_revision_reminders_and_migration_reopen() {
        let dir = std::env::temp_dir().join(format!("m41g-schedule-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("schedule.db");
        let db = MoviePartyDb::open(&path).unwrap();
        let mut row = test_schedule("owned");
        row.scheduled_start_utc_ms = 40000;
        row.planned_preload_utc_ms = 20000;
        row.status = "Accepted".into();
        db.insert_schedule(&row).unwrap();
        drop(db);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("DROP TABLE schedule_reminder_receipts; DROP TABLE watchlist_local_files; ALTER TABLE schedules DROP COLUMN schedule_revision; ALTER TABLE schedules DROP COLUMN invitation_answer; ALTER TABLE schedules DROP COLUMN schedule_call_mode; PRAGMA user_version=12;").unwrap();
        }
        let db = MoviePartyDb::open(&path).unwrap();
        assert_eq!(raw_user_version(&path), 13);
        assert_eq!(db.schedule_revision("owned").unwrap(), Some(0));
        assert_eq!(db.schedule_call_mode("owned").unwrap(), None);
        let mut known = row.clone();
        known.schedule_id = "known".into();
        db.insert_schedule_with_mode(&known, Some("VOICE_ONLY"))
            .unwrap();
        assert_eq!(
            db.schedule_answer("owned").unwrap().as_deref(),
            Some("Accepted")
        );
        assert!(db.claim_schedule_reminder(&row, "invitation").unwrap());
        drop(db);
        let db = MoviePartyDb::open(&path).unwrap();
        assert_eq!(
            db.schedule_call_mode("known").unwrap().as_deref(),
            Some("VOICE_ONLY")
        );
        assert!(!db.claim_schedule_reminder(&row, "invitation").unwrap());
        assert!(db
            .record_schedule_answer("owned", &row.room_id, &row.guest_device_id, true)
            .unwrap());
        assert!(!db
            .record_schedule_answer("owned", &row.room_id, &row.guest_device_id, false)
            .unwrap());
        db.edit_schedule("owned", "new-media", 22000, 45000)
            .unwrap();
        assert_eq!(db.schedule_revision("owned").unwrap(), Some(1));
        assert_eq!(db.schedule_answer("owned").unwrap(), None);
        assert!(!db.claim_schedule_reminder(&row, "invitation").unwrap());
        assert!(!db.claim_due_schedule_revision("owned", 23000, 0).unwrap());
        assert!(!db
            .record_schedule_answer("owned", &row.room_id, &row.guest_device_id, true)
            .unwrap());
        assert!(!db
            .record_schedule_answer_revision(
                "owned",
                &row.room_id,
                &row.guest_device_id,
                true,
                Some(u64::MAX),
                || true
            )
            .unwrap());
        let changed = db.list_schedules().unwrap().pop().unwrap();
        assert!(db.claim_schedule_reminder(&changed, "invitation").unwrap());
        assert!(db
            .record_schedule_answer_revision(
                "owned",
                &row.room_id,
                &row.guest_device_id,
                true,
                Some(1),
                || true
            )
            .unwrap());
        assert!(db.claim_due_schedule_revision("owned", 23000, 1).unwrap());
        assert!(db
            .finish_schedule_claim("owned", 1, "Transferring")
            .unwrap());
        assert!(db
            .record_schedule_answer_revision(
                "owned",
                &row.room_id,
                &row.guest_device_id,
                true,
                Some(1),
                || true
            )
            .unwrap());
        assert!(!db
            .record_schedule_answer_revision(
                "owned",
                &row.room_id,
                &row.guest_device_id,
                false,
                Some(1),
                || true
            )
            .unwrap());
        assert_eq!(
            db.schedule_status("owned").unwrap().as_deref(),
            Some("Transferring")
        );
        db.update_schedule_status("owned", "Cancelled").unwrap();
        assert!(!db.claim_schedule_reminder(&changed, "party-soon").unwrap());
        let mut past = test_schedule("missed");
        past.scheduled_start_utc_ms = 100;
        past.planned_preload_utc_ms = 0;
        db.insert_schedule(&past).unwrap();
        assert_eq!(db.mark_missed_schedules(200).unwrap(), 1);
        assert!(db.claim_schedule_reminder(&past, "missed").unwrap());
        assert!(!db.claim_schedule_reminder(&past, "missed").unwrap());
        assert!(!db.claim_due_schedule("missed", 200).unwrap());
        let mut missing = test_schedule("missing-cancel");
        missing.scheduled_start_utc_ms = 50000;
        missing.planned_preload_utc_ms = 25000;
        assert!(db
            .receive_schedule_cancel(
                "missing-cancel",
                &missing.room_id,
                &missing.guest_device_id,
                Some(2),
                || true
            )
            .unwrap());
        assert_eq!(
            db.receive_schedule_revision(&missing, Some(1), true, Some("VOICE_ONLY"), || true)
                .unwrap(),
            None
        );
        assert_eq!(
            db.receive_schedule_revision(&missing, Some(3), true, Some("VOICE_ONLY"), || true)
                .unwrap(),
            None
        );
        assert!(!db
            .receive_schedule_cancel("owned", "wrong-room", &row.guest_device_id, Some(2), || {
                true
            })
            .unwrap());
        println!("M41G actual schema12→13 migration + durable answer/reminder across reopen, stale revision refused, accepted transfer retained, missed no execution");
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn m41g_durable_pending_invitation_order_hold_expiry_and_reopen() {
        let dir = std::env::temp_dir().join(format!("m41g-pending-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("pending.db");
        let db = MoviePartyDb::open(&path).unwrap();
        let mut a = test_schedule("a");
        a.scheduled_start_utc_ms = 80000;
        a.planned_preload_utc_ms = 20000;
        let mut b = a.clone();
        b.schedule_id = "b".into();
        b.scheduled_start_utc_ms = 90000;
        let mut other = a.clone();
        other.schedule_id = "other".into();
        other.guest_device_id = "different".into();
        for row in [&a, &b, &other] {
            assert_eq!(
                db.receive_schedule_revision(row, Some(0), true, Some("OFF"), || true)
                    .unwrap(),
                Some(true)
            );
        }
        let choose = |db: &MoviePartyDb, preferred: Option<&str>| {
            db.next_schedule_invitation(&a.room_id, &a.guest_device_id, preferred, 1000)
                .unwrap()
                .map(|i| i.0)
        };
        assert_eq!(choose(&db, None).as_deref(), Some("a"));
        assert_eq!(choose(&db, Some("b")).as_deref(), Some("b"));
        assert!(
            !db.record_schedule_answer_before_start(
                ("a", &a.room_id, &a.guest_device_id),
                true,
                Some(0),
                80000,
                || true
            )
            .unwrap(),
            "expired first arrival"
        );
        assert!(db
            .record_schedule_answer_revision(
                "a",
                &a.room_id,
                &a.guest_device_id,
                true,
                Some(0),
                || true
            )
            .unwrap());
        assert_eq!(choose(&db, Some("a")).as_deref(), Some("b"));
        drop(db);
        let db = MoviePartyDb::open(&path).unwrap();
        assert_eq!(choose(&db, None).as_deref(), Some("b"));
        assert!(!db
            .hold_unstamped_schedule_edit("b", "different-room", &b.guest_device_id, || true)
            .unwrap());
        assert_eq!(choose(&db, None).as_deref(), Some("b"));
        assert!(db
            .hold_unstamped_schedule_edit("b", &b.room_id, &b.guest_device_id, || true)
            .unwrap());
        assert_eq!(choose(&db, None), None);
        assert!(!db
            .record_schedule_answer_revision(
                "b",
                &b.room_id,
                &b.guest_device_id,
                false,
                None,
                || true
            )
            .unwrap());
        b.scheduled_start_utc_ms = 100000;
        assert_eq!(
            db.receive_schedule_revision(&b, Some(1), false, None, || true)
                .unwrap(),
            Some(true)
        );
        assert_eq!(choose(&db, None).as_deref(), Some("b"));
        assert!(db
            .receive_schedule_cancel("b", &b.room_id, &b.guest_device_id, Some(1), || true)
            .unwrap());
        assert_eq!(choose(&db, None), None);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn m39_watchlist_merge_rolls_back_the_complete_frame_on_storage_failure() {
        let db = MoviePartyDb::open_in_memory().unwrap();
        let before = test_watchlist_entry("w-base", "Base", 1000);
        db.upsert_watchlist_entry(&before).unwrap();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute_batch("CREATE TRIGGER m39_deny BEFORE INSERT ON watchlist_entries WHEN NEW.entry_id = 'w-z-deny' BEGIN SELECT RAISE(ABORT,'synthetic disk refusal'); END;").unwrap();
        }
        let first = test_watchlist_entry("w-a-first", "First", 2000);
        let denied = test_watchlist_entry("w-z-deny", "Denied", 2000);
        assert!(db.merge_watchlist_entries(&[first, denied]).is_err());
        assert_eq!(db.list_watchlist_entries().unwrap(), vec![before]);
    }

    #[test]
    fn watchlist_round_trips_in_display_order() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let mut low = crate::watchlist::WatchlistEntry {
            entry_id: "low".to_string(),
            title: "Alien".to_string(),
            year: Some(1979),
            tmdb_id: None,
            poster_path: None,
            source_kind: "localFile".to_string(),
            media_id: None,
            priority: 1,
            watched: false,
            added_by_device_id: "device-a".to_string(),
            added_by_name: "Ada".to_string(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            updated_by_device_id: "device-a".to_string(),
            deleted: false,
        };
        let mut high = low.clone();
        high.entry_id = "high".to_string();
        high.title = "Heat".to_string();
        high.priority = 9;
        low.priority = 1;

        db.upsert_watchlist_entry(&low).expect("insert low");
        db.upsert_watchlist_entry(&high).expect("insert high");

        let listed = db.list_watchlist_entries().expect("list");
        let ids: Vec<&str> = listed.iter().map(|entry| entry.entry_id.as_str()).collect();
        assert_eq!(ids, vec!["high", "low"], "priority order was not preserved");

        // A re-upsert replaces the row in place (no duplicate).
        high.watched = true;
        high.updated_at_ms = 5_000;
        db.upsert_watchlist_entry(&high).expect("update");
        let listed = db.list_watchlist_entries().expect("list");
        assert_eq!(listed.len(), 2);
        assert!(listed[0].watched);
    }

    #[test]
    fn watchlist_tombstones_are_listed_until_cleanup_deletes_them() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let mut entry = crate::watchlist::WatchlistEntry {
            entry_id: "a".to_string(),
            title: "Dune".to_string(),
            year: None,
            tmdb_id: None,
            poster_path: None,
            source_kind: "online".to_string(),
            media_id: None,
            priority: 1,
            watched: false,
            added_by_device_id: "device-a".to_string(),
            added_by_name: "Ada".to_string(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            updated_by_device_id: "device-a".to_string(),
            deleted: false,
        };
        db.upsert_watchlist_entry(&entry).expect("insert");
        entry.deleted = true;
        entry.updated_at_ms = 2_000;
        db.upsert_watchlist_entry(&entry).expect("tombstone");

        // Still present (needed to teach peers about the removal)...
        assert_eq!(db.list_watchlist_entries().expect("list").len(), 1);
        // ...and physically removed by cleanup.
        let removed = db
            .delete_watchlist_entries_by_ids(&["a".to_string()])
            .expect("cleanup");
        assert_eq!(removed, 1);
        assert!(db.list_watchlist_entries().expect("list").is_empty());

        db.upsert_watchlist_entry(&entry).expect("insert again");
        db.clear_watchlist().expect("clear");
        assert!(db.list_watchlist_entries().expect("list").is_empty());
    }

    #[test]
    fn a_corrupt_watchlist_payload_does_not_hide_the_other_rows() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let entry = crate::watchlist::WatchlistEntry {
            entry_id: "good".to_string(),
            title: "Dune".to_string(),
            year: None,
            tmdb_id: None,
            poster_path: None,
            source_kind: "online".to_string(),
            media_id: None,
            priority: 1,
            watched: false,
            added_by_device_id: "device-a".to_string(),
            added_by_name: "Ada".to_string(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            updated_by_device_id: "device-a".to_string(),
            deleted: false,
        };
        db.upsert_watchlist_entry(&entry).expect("insert");
        db.execute_sql_for_test(
            "INSERT INTO watchlist_entries
                (entry_id, payload, priority, watched, deleted, updated_at_ms, created_at_ms)
             VALUES ('broken', 'not json', 0, 0, 0, 1, 1)",
        )
        .expect("corrupt row");

        let listed = db.list_watchlist_entries().expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].entry_id, "good");
    }

    #[test]
    fn a_failed_probe_cannot_promote_a_friend_from_a_stale_address() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let resolving = "tara-win.tailc930b7.ts.net.";
        let stalled = "dev-mac.tailc930b7.ts.net.";
        for peer in [resolving, stalled] {
            db.upsert_friend(&StoredFriend {
                peer_key: peer.to_string(),
                display_name: peer.to_string(),
                ip: if peer == stalled {
                    Some("100.64.0.5".to_string())
                } else {
                    None
                },
                added_at_ms: 1_000,
                last_verified_at_ms: None,
                last_path: None,
                last_latency_ms: None,
                connection_state: FriendConnectionState::Invited,
            })
            .expect("insert");
        }

        // Resolving a fresh address IS evidence of on-network status.
        db.update_friend_verification(resolving, Some("100.64.0.9"), None, None, None)
            .expect("resolve");
        assert_eq!(
            state_of(&db, resolving),
            FriendConnectionState::TailscaleJoined,
            "real evidence failed to promote"
        );

        // A probe that found nothing must not promote by falling back to the
        // address an earlier probe left behind.
        db.update_friend_verification(stalled, None, None, None, None)
            .expect("failed probe");
        let stored = {
            let friends = db.list_friends().expect("list");
            friends
                .into_iter()
                .find(|friend| friend.peer_key == stalled)
                .expect("row")
        };
        assert_eq!(
            stored.connection_state,
            FriendConnectionState::Invited,
            "a failed probe promoted a friend from stale data"
        );
        assert_eq!(
            stored.ip.as_deref(),
            Some("100.64.0.5"),
            "the cached address should survive a failed probe, not be wiped"
        );
    }

    fn state_of(db: &MoviePartyDb, peer_key: &str) -> FriendConnectionState {
        db.list_friends()
            .expect("list")
            .into_iter()
            .find(|friend| friend.peer_key == peer_key)
            .expect("row")
            .connection_state
    }

    #[test]
    fn a_block_follows_the_key_rather_than_the_device_id() {
        use crate::friends::FriendshipState;
        let db = MoviePartyDb::open_in_memory().expect("open");
        let peer = "priya-mac.tailc930b7.ts.net.";
        db.upsert_friend(&stored_friend(peer, FriendConnectionState::Invited))
            .expect("insert");
        db.set_friend_identity(peer, "device-one", "KEY-BYTES")
            .expect("bind");
        db.set_friend_trust_state(peer, FriendshipState::Blocked, 5_000)
            .expect("block");

        assert_eq!(
            db.trust_for_identity("device-one", "OTHER-KEY")
                .expect("read"),
            Some(FriendshipState::Blocked)
        );
        // Reinstalling changes the device id, not the key. A block that could be
        // evaded by reinstalling would not be a block.
        assert_eq!(
            db.trust_for_identity("device-two", "KEY-BYTES")
                .expect("read"),
            Some(FriendshipState::Blocked)
        );
        // An identity never seen before has no position at all — which is not the
        // same answer as "blocked", and must not be coerced into one.
        assert_eq!(
            db.trust_for_identity("device-three", "UNKNOWN")
                .expect("read"),
            None
        );
    }

    #[test]
    fn removal_is_a_position_that_survives_and_can_be_taken_up_again() {
        use crate::friends::FriendshipState;
        let db = MoviePartyDb::open_in_memory().expect("open");
        let peer = "sam-win.tailc930b7.ts.net.";
        db.upsert_friend(&stored_friend(peer, FriendConnectionState::Invited))
            .expect("insert");
        db.set_friend_identity(peer, "device-sam", "SAM-KEY")
            .expect("bind");
        db.set_friend_trust_state(peer, FriendshipState::Removed, 6_000)
            .expect("remove");
        assert_eq!(
            db.trust_for_identity("device-sam", "SAM-KEY")
                .expect("read"),
            Some(FriendshipState::Removed),
            "removal must remain a recorded position, not become 'never known'"
        );
        // Re-adding is an explicit move back to PENDING_ACCEPTANCE, never a
        // silent return to friendship.
        db.set_friend_trust_state(peer, FriendshipState::PendingAcceptance, 7_000)
            .expect("re-add");
        assert_eq!(
            db.trust_for_identity("device-sam", "SAM-KEY")
                .expect("read"),
            Some(FriendshipState::PendingAcceptance)
        );
    }

    #[test]
    fn an_invitation_settles_exactly_once() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let invite = crate::friends::create_invite(
            &crate::identity::DeviceIdentity::from_seed_for_tests(
                "7d1a9c3e-2b4f-7a61-9c3e-0000000000ab",
                [4u8; 32],
            ),
            "Riya",
            "riya-mac.tailc930b7.ts.net.",
            1_000,
            60_000,
        )
        .expect("invite");
        db.record_friend_invite(&invite, "RECEIVED", 1_100)
            .expect("record");
        // Receiving the same link twice does not create a second decision.
        db.record_friend_invite(&invite, "RECEIVED", 1_200)
            .expect("record again");
        assert_eq!(db.pending_friend_invites(1_300).expect("pending").len(), 1);

        assert!(
            db.settle_friend_invite(&invite.nonce, "ACCEPTED", 1_400)
                .expect("settle"),
            "the first acceptance should take effect"
        );
        assert!(
            !db.settle_friend_invite(&invite.nonce, "DECLINED", 1_500)
                .expect("settle again"),
            "a settled invite accepted a second decision"
        );
        assert_eq!(
            db.friend_invite_outcome(&invite.nonce)
                .expect("read")
                .as_deref(),
            Some("ACCEPTED")
        );
        assert!(db
            .pending_friend_invites(1_600)
            .expect("pending")
            .is_empty());
    }

    #[test]
    fn an_answered_invite_never_presents_itself_as_still_pending() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let invite = crate::friends::create_invite(
            &crate::identity::DeviceIdentity::from_seed_for_tests(
                "7d1a9c3e-2b4f-7a61-9c3e-0000000000cd",
                [5u8; 32],
            ),
            "Dev",
            "dev-mac.tailc930b7.ts.net.",
            1_000,
            60_000,
        )
        .expect("invite");
        db.record_friend_invite(&invite, "RECEIVED", 1_100)
            .expect("record");
        assert_eq!(db.pending_friend_invites(1_200).expect("pending").len(), 1);
        // Past its expiry the invite is simply not offered for a decision again.
        assert!(
            db.pending_friend_invites(invite.expires_at_ms)
                .expect("pending")
                .is_empty(),
            "an expired invite was still offered"
        );
        // Revocation works the same way without touching expiry arithmetic.
        let other = crate::friends::create_invite(
            &crate::identity::DeviceIdentity::from_seed_for_tests(
                "7d1a9c3e-2b4f-7a61-9c3e-0000000000ef",
                [6u8; 32],
            ),
            "Ann",
            "ann-mac.tailc930b7.ts.net.",
            1_000,
            60_000,
        )
        .expect("invite");
        db.record_friend_invite(&other, "SENT", 1_100)
            .expect("record");
        db.settle_friend_invite(&other.nonce, "REVOKED", 1_200)
            .expect("revoke");
        assert_eq!(
            db.friend_invite_outcome(&other.nonce)
                .expect("read")
                .as_deref(),
            Some("REVOKED")
        );
    }

    #[test]
    fn migration_v6_is_safe_to_repeat_after_an_interruption() {
        // The interrupted state: some columns present, version still 5.
        let db = MoviePartyDb::open_in_memory().expect("open");
        let conn = db.conn.lock().expect("lock");
        assert!(
            column_exists(&conn, "friends", "trust_state").expect("column check"),
            "v6 did not add the trust state"
        );
        assert!(column_exists(&conn, "friends", "peer_device_id").expect("check"));
        assert!(column_exists(&conn, "friends", "public_key").expect("check"));
        assert!(column_exists(&conn, "friends", "state_changed_at_ms").expect("check"));
        drop(conn);
        // Applying the same step again must not abort on a duplicate column.
        {
            let conn = db.conn.lock().expect("lock");
            MoviePartyDb::apply_migration_body(&conn, 6).expect("v6 re-run");
        }
        assert!(
            db.list_friends().expect("list").is_empty(),
            "a repeated migration invented a row"
        );
    }

    fn stored_friend(peer_key: &str, state: FriendConnectionState) -> StoredFriend {
        StoredFriend {
            peer_key: peer_key.to_string(),
            display_name: peer_key.split('.').next().unwrap_or(peer_key).to_string(),
            ip: None,
            added_at_ms: 1_000,
            last_verified_at_ms: None,
            last_path: None,
            last_latency_ms: None,
            connection_state: state,
        }
    }

    #[test]
    fn friends_crud_round_trip() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        assert!(db.list_friends().expect("empty list").is_empty());

        let friend = StoredFriend {
            peer_key: "rahul-mac.tailc930b7.ts.net.".to_string(),
            display_name: "rahul-mac".to_string(),
            ip: Some("100.64.0.42".to_string()),
            added_at_ms: 1_000,
            last_verified_at_ms: None,
            last_path: None,
            last_latency_ms: None,
            connection_state: FriendConnectionState::TailscaleJoined,
        };
        db.upsert_friend(&friend).expect("insert");

        // Re-add with fresh verification data → upsert refreshes, no dupes.
        db.update_friend_verification(
            "rahul-mac.tailc930b7.ts.net.",
            Some("100.64.0.43"),
            Some(2_000),
            Some("direct"),
            Some(23),
        )
        .expect("verify update");

        let friends = db.list_friends().expect("list");
        assert_eq!(friends.len(), 1);
        assert_eq!(friends[0].peer_key, "rahul-mac.tailc930b7.ts.net.");
        assert_eq!(friends[0].ip.as_deref(), Some("100.64.0.43"));
        assert_eq!(friends[0].last_verified_at_ms, Some(2_000));
        assert_eq!(friends[0].last_path.as_deref(), Some("direct"));
        assert_eq!(friends[0].last_latency_ms, Some(23));
        assert_eq!(
            friends[0].connection_state,
            FriendConnectionState::MoviePartyVerified,
            "a successful ping promotes the persisted state"
        );

        db.delete_friend("rahul-mac.tailc930b7.ts.net.")
            .expect("delete");
        assert!(db.list_friends().expect("list after delete").is_empty());
        // Deleting an unknown peer key is a no-op, not an error.
        db.delete_friend("never-saved").expect("idempotent delete");
    }

    #[test]
    fn friends_upsert_replaces_cached_observations() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        db.upsert_friend(&StoredFriend {
            peer_key: "pc.tailnet.ts.net.".to_string(),
            display_name: "pc".to_string(),
            ip: Some("100.64.0.9".to_string()),
            added_at_ms: 1,
            last_verified_at_ms: Some(50),
            last_path: Some("direct".to_string()),
            last_latency_ms: Some(10),
            connection_state: FriendConnectionState::MoviePartyVerified,
        })
        .expect("first add");
        // Second add of the same peer with no verification yet clears the
        // stale verification but keeps exactly one row.
        db.upsert_friend(&StoredFriend {
            peer_key: "pc.tailnet.ts.net.".to_string(),
            display_name: "pc-renamed".to_string(),
            ip: None,
            added_at_ms: 2,
            last_verified_at_ms: None,
            last_path: None,
            last_latency_ms: None,
            connection_state: FriendConnectionState::Invited,
        })
        .expect("second add");
        let friends = db.list_friends().expect("list");
        assert_eq!(friends.len(), 1);
        assert_eq!(friends[0].display_name, "pc-renamed");
        assert_eq!(
            friends[0].added_at_ms, 1,
            "original added_at is kept by ON CONFLICT"
        );
        assert!(friends[0].ip.is_none());
        assert!(friends[0].last_verified_at_ms.is_none());
    }

    #[test]
    fn migration_v4_upgrades_v3_database() {
        // Build a v3 database (no friends table), then reopen through
        // MoviePartyDb::open so the migration path runs against a real file.
        let dir = std::env::temp_dir().join(format!("mp-friends-mig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("friends.db");
        {
            let conn = Connection::open(&db_path).expect("open raw");
            conn.execute_batch(MIGRATION_001).expect("v1 schema");
            conn.execute_batch(MIGRATION_003).expect("v3 schema");
            conn.execute_batch("PRAGMA user_version=3;")
                .expect("set v3");
        }
        let db = MoviePartyDb::open(&db_path).expect("migrate to v5");
        assert_eq!(
            db.schema_version().expect("version"),
            CURRENT_SCHEMA_VERSION
        );
        // The friends table is usable immediately after migration.
        db.upsert_friend(&StoredFriend {
            peer_key: "k".to_string(),
            display_name: "k".to_string(),
            ip: None,
            added_at_ms: 1,
            last_verified_at_ms: None,
            last_path: None,
            last_latency_ms: None,
            connection_state: FriendConnectionState::Invited,
        })
        .expect("insert post-migration");
        assert_eq!(db.list_friends().expect("list").len(), 1);
        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn migration_v5_backfills_existing_friends_states() {
        // Build a v4 friends database with one verified friend and one
        // joined-but-unverified friend, then migrate to v5 and confirm
        // the connection_state backfill preserves their progress.
        let dir = std::env::temp_dir().join(format!("mp-friends-mig5-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("friends.db");
        {
            let conn = Connection::open(&db_path).expect("open raw");
            conn.execute_batch(MIGRATION_001).expect("v1 schema");
            conn.execute_batch(MIGRATION_003).expect("v3 schema");
            conn.execute_batch(MIGRATION_004).expect("v4 friends");
            conn.execute_batch(
                "INSERT INTO friends (peer_key, display_name, ip, added_at_ms, last_verified_at_ms, last_path, last_latency_ms)
                 VALUES
                    ('verified.tailnet.ts.net.', 'V', '100.64.0.1', 1, 500, 'direct', 12),
                    ('joined.tailnet.ts.net.',   'J', '100.64.0.2', 2, NULL, NULL, NULL),
                    ('bare.tailnet.ts.net.',     'B', NULL, 3, NULL, NULL, NULL);",
            )
            .expect("seed v4 friends");
            conn.execute_batch("PRAGMA user_version=4;")
                .expect("set v4");
        }
        let db = MoviePartyDb::open(&db_path).expect("migrate to v5");
        let friends = db.list_friends().expect("list");
        let by_key = |k: &str| {
            friends
                .iter()
                .find(|f| f.peer_key == k)
                .unwrap_or_else(|| panic!("missing {k}"))
                .connection_state
        };
        assert_eq!(
            by_key("verified.tailnet.ts.net."),
            FriendConnectionState::MoviePartyVerified
        );
        assert_eq!(
            by_key("joined.tailnet.ts.net."),
            FriendConnectionState::TailscaleJoined
        );
        assert_eq!(
            by_key("bare.tailnet.ts.net."),
            FriendConnectionState::Invited
        );
        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_dir(&dir);
    }

    // ── F51 regression suite: migration interruption safety ──────────────
    //
    // The previous runner stamped `user_version` only after all batches had
    // run, and MIGRATION_005's `ALTER TABLE ADD COLUMN` is not idempotent.
    // An interrupt between the two left a database that failed on EVERY
    // subsequent launch with `duplicate column name: connection_state`.

    /// Scratch v4 friends database with three rows covering every backfill
    /// branch: verified, joined-but-unverified, and bare/unobserved.
    fn scratch_v4_friends_db(tag: &str) -> (PathBuf, PathBuf) {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("mp-f51-{tag}-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("movie_party.db");
        {
            let conn = Connection::open(&db_path).expect("open raw");
            conn.execute_batch(MIGRATION_001).expect("v1 schema");
            conn.execute_batch(MIGRATION_003).expect("v3 providers");
            conn.execute_batch(MIGRATION_004).expect("v4 friends");
            conn.execute_batch(
                "INSERT INTO friends (peer_key, display_name, ip, added_at_ms, last_verified_at_ms, last_path, last_latency_ms)
                 VALUES
                    ('verified.tailnet.ts.net.', 'V', '100.64.0.1', 1, 500, 'direct', 12),
                    ('joined.tailnet.ts.net.',   'J', '100.64.0.2', 2, NULL, NULL, NULL),
                    ('bare.tailnet.ts.net.',     'B', NULL, 3, NULL, NULL, NULL);",
            )
            .expect("seed v4 friends");
            conn.execute_batch("PRAGMA user_version=4;")
                .expect("stamp v4");
        }
        (dir, db_path)
    }

    fn friend_state(friends: &[StoredFriend], peer_key: &str) -> FriendConnectionState {
        friends
            .iter()
            .find(|friend| friend.peer_key == peer_key)
            .unwrap_or_else(|| panic!("missing {peer_key}"))
            .connection_state
    }

    fn raw_user_version(db_path: &Path) -> i32 {
        let conn = Connection::open(db_path).expect("open raw");
        conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0))
            .expect("user_version")
    }

    /// MP-11: a `PRAGMA user_version` read that FAILS must surface as an error,
    /// never be coerced to 0.
    ///
    /// 0 is below every supported version, so a swallowed read failure would
    /// let an unreadable database sail past the `SchemaTooNew` guard and have
    /// migrations run against it. Asserting on `read_schema_version` directly
    /// is what makes this test discriminating: a reintroduced `.unwrap_or(0)`
    /// returns `Ok(0)` here and fails the assertion.
    #[test]
    fn schema_version_read_failure_is_propagated_not_defaulted_to_zero() {
        let dir = std::env::temp_dir().join(format!("mp-notadb-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("garbage.db");
        // Not a SQLite file: the header read fails with SQLITE_NOTADB.
        std::fs::write(&db_path, b"definitely not a sqlite database").expect("write");

        // Opening is lazy, so this succeeds; the read is what must fail.
        let conn = Connection::open(&db_path).expect("lazy open");

        let result = read_schema_version(&conn);

        assert!(
            result.is_err(),
            "an unreadable schema header must be an error, not version 0 (got {result:?})"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// MP-13: the identity lookup must be deterministic and must not let a
    /// stale row win.
    ///
    /// The table is meant to hold exactly one row, but a failed rotation delete
    /// can leave two. An unordered `LIMIT 1` then returns whichever row SQLite
    /// visits first, which is how a rotated-away identity could be silently
    /// resurrected on the next launch. Newest must win, repeatably.
    #[test]
    fn identity_lookup_is_deterministic_and_prefers_the_newest_row() {
        let db = MoviePartyDb::open_in_memory().expect("open");

        let stale = StoredIdentity {
            device_id: "device-stale".to_string(),
            display_name: "Old Name".to_string(),
            public_key: "old-key".to_string(),
            platform: "macos".to_string(),
            created_at_ms: 1_000,
            key_label: "label-stale".to_string(),
        };
        let fresh = StoredIdentity {
            device_id: "device-fresh".to_string(),
            display_name: "New Name".to_string(),
            public_key: "new-key".to_string(),
            platform: "macos".to_string(),
            created_at_ms: 2_000,
            key_label: "label-fresh".to_string(),
        };

        // Reproduces the two-row state a failed rotation delete would leave.
        db.upsert_identity(&stale).expect("stale row");
        db.upsert_identity(&fresh).expect("fresh row");

        let first = db.get_identity().expect("lookup").expect("some row");
        assert_eq!(
            first.device_id, "device-fresh",
            "the newest identity must win, not an arbitrary row"
        );
        // Repeatable: no dependence on physical row order.
        for _ in 0..5 {
            let again = db.get_identity().expect("lookup").expect("some row");
            assert_eq!(again.device_id, first.device_id);
        }

        // With the stale row gone the answer is unchanged, and an empty table
        // still reports "no identity".
        db.delete_identity().expect("delete");
        assert!(db.get_identity().expect("lookup").is_none());
    }

    /// A. Normal v4 → v5 upgrade.
    #[test]
    fn f51_a_normal_v4_to_v5_upgrade() {
        let (dir, db_path) = scratch_v4_friends_db("a");
        let db = MoviePartyDb::open(&db_path).expect("v4 -> v5 upgrade");

        assert_eq!(
            db.schema_version().expect("version"),
            CURRENT_SCHEMA_VERSION
        );
        let friends = db.list_friends().expect("list");
        assert_eq!(friends.len(), 3);
        assert_eq!(
            friend_state(&friends, "verified.tailnet.ts.net."),
            FriendConnectionState::MoviePartyVerified
        );
        assert_eq!(
            friend_state(&friends, "joined.tailnet.ts.net."),
            FriendConnectionState::TailscaleJoined
        );
        assert_eq!(
            friend_state(&friends, "bare.tailnet.ts.net."),
            FriendConnectionState::Invited
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// B. Schema already fully upgraded, but `user_version` still at 4.
    #[test]
    fn f51_b_already_upgraded_schema_with_stale_user_version() {
        let (dir, db_path) = scratch_v4_friends_db("b");
        {
            let conn = Connection::open(&db_path).expect("open raw");
            // ALTER *and* backfill completed; the process died before the
            // version stamp was written.
            conn.execute_batch(MIGRATION_005_ADD_COLUMN).expect("alter");
            conn.execute_batch(MIGRATION_005_BACKFILL)
                .expect("backfill");
        }
        assert_eq!(raw_user_version(&db_path), 4, "version deliberately stale");

        let db = MoviePartyDb::open(&db_path).expect("stale-version upgrade must succeed");
        assert_eq!(
            db.schema_version().expect("version"),
            CURRENT_SCHEMA_VERSION
        );

        let friends = db.list_friends().expect("list");
        assert_eq!(
            friend_state(&friends, "verified.tailnet.ts.net."),
            FriendConnectionState::MoviePartyVerified,
            "a re-run must not demote an already-verified friend"
        );
        assert_eq!(
            friend_state(&friends, "joined.tailnet.ts.net."),
            FriendConnectionState::TailscaleJoined
        );
        assert_eq!(
            friend_state(&friends, "bare.tailnet.ts.net."),
            FriendConnectionState::Invited
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// C. Repeated migration execution.
    #[test]
    fn f51_c_repeated_migration_execution() {
        let (dir, db_path) = scratch_v4_friends_db("c");
        for round in 0..3 {
            let db = MoviePartyDb::open(&db_path)
                .unwrap_or_else(|e| panic!("round {round} failed: {e}"));
            assert_eq!(
                db.schema_version().expect("version"),
                CURRENT_SCHEMA_VERSION
            );
        }
        let db = MoviePartyDb::open(&db_path).expect("final open");
        assert_eq!(
            db.list_friends().expect("list").len(),
            3,
            "repeated opens must not duplicate rows"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D. Interrupted migration — the exact reproduced F51 scenario.
    ///
    /// Before the fix this failed forever with
    /// `duplicate column name: connection_state`.
    #[test]
    fn f51_d_interrupted_migration_does_not_brick() {
        let (dir, db_path) = scratch_v4_friends_db("d");
        {
            let conn = Connection::open(&db_path).expect("open raw");
            // The ALTER committed, then the process died: the column is
            // present, the rows are still on the column default, and the
            // version still says 4.
            conn.execute_batch(MIGRATION_005_ADD_COLUMN).expect("alter");
        }
        assert_eq!(raw_user_version(&db_path), 4);

        let db = MoviePartyDb::open(&db_path)
            .expect("F51 regression: the interrupted upgrade must recover, not brick");

        assert_eq!(
            db.schema_version().expect("version"),
            CURRENT_SCHEMA_VERSION
        );
        let friends = db.list_friends().expect("list");
        assert_eq!(friends.len(), 3);
        assert_eq!(
            friend_state(&friends, "verified.tailnet.ts.net."),
            FriendConnectionState::MoviePartyVerified,
            "the interrupted backfill is completed on resume"
        );
        assert_eq!(
            friend_state(&friends, "joined.tailnet.ts.net."),
            FriendConnectionState::TailscaleJoined,
            "the interrupted backfill is completed on resume"
        );
        assert_eq!(
            friend_state(&friends, "bare.tailnet.ts.net."),
            FriendConnectionState::Invited
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// E. Opening an existing v5 database is a no-op that preserves data.
    #[test]
    fn f51_e_opening_an_existing_v5_database() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("mp-f51-e-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("movie_party.db");

        {
            let db = MoviePartyDb::open(&db_path).expect("create v5");
            assert_eq!(
                db.schema_version().expect("version"),
                CURRENT_SCHEMA_VERSION
            );
            db.upsert_friend(&StoredFriend {
                peer_key: "keep.tailnet.ts.net.".to_string(),
                display_name: "Keep".to_string(),
                ip: Some("100.64.0.7".to_string()),
                added_at_ms: 42,
                last_verified_at_ms: Some(99),
                last_path: Some("direct".to_string()),
                last_latency_ms: Some(7),
                connection_state: FriendConnectionState::MoviePartyVerified,
            })
            .expect("insert");
        }

        let db = MoviePartyDb::open(&db_path).expect("reopen existing v5");
        assert_eq!(
            db.schema_version().expect("version"),
            CURRENT_SCHEMA_VERSION
        );
        let friends = db.list_friends().expect("list");
        assert_eq!(friends.len(), 1, "reopening must not disturb existing rows");
        assert_eq!(friends[0].display_name, "Keep");
        assert_eq!(
            friends[0].connection_state,
            FriendConnectionState::MoviePartyVerified
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F. A database from a NEWER build is refused, not downgraded.
    #[test]
    fn f51_f_newer_schema_version_is_refused_not_downgraded() {
        let (dir, db_path) = scratch_v4_friends_db("f");
        {
            let conn = Connection::open(&db_path).expect("open raw");
            conn.execute_batch("PRAGMA user_version=99;")
                .expect("simulate a newer build");
        }

        let error = match MoviePartyDb::open(&db_path) {
            Ok(_) => panic!("a newer schema must be refused, never silently downgraded"),
            Err(error) => error,
        };
        assert!(
            matches!(
                error,
                StorageError::SchemaTooNew {
                    found: 99,
                    supported: CURRENT_SCHEMA_VERSION
                }
            ),
            "unexpected error: {error}"
        );

        assert_eq!(
            raw_user_version(&db_path),
            99,
            "the newer build's version must be left untouched"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn friend_state_transitions_never_demote_verification() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        db.upsert_friend(&StoredFriend {
            peer_key: "v.tailnet.ts.net.".to_string(),
            display_name: "v".to_string(),
            ip: None,
            added_at_ms: 1,
            last_verified_at_ms: None,
            last_path: None,
            last_latency_ms: None,
            connection_state: FriendConnectionState::Invited,
        })
        .expect("insert invited");

        // INVITED → TAILSCALE_JOINED via a live observation.
        db.mark_friend_joined("v.tailnet.ts.net.", "100.64.0.5")
            .expect("mark joined");
        let friend = &db.list_friends().expect("list")[0];
        assert_eq!(
            friend.connection_state,
            FriendConnectionState::TailscaleJoined
        );
        assert_eq!(friend.ip.as_deref(), Some("100.64.0.5"));

        // JOINED → VERIFIED via a successful ping.
        db.update_friend_verification(
            "v.tailnet.ts.net.",
            Some("100.64.0.5"),
            Some(9_000),
            Some("direct"),
            Some(20),
        )
        .expect("verify");
        let friend = &db.list_friends().expect("list")[0];
        assert_eq!(
            friend.connection_state,
            FriendConnectionState::MoviePartyVerified
        );

        // A later joined-observation or failed ping must NOT demote.
        db.mark_friend_joined("v.tailnet.ts.net.", "100.64.0.6")
            .expect("observe again");
        db.update_friend_verification("v.tailnet.ts.net.", Some("100.64.0.6"), None, None, None)
            .expect("failed probe");
        let friend = &db.list_friends().expect("list")[0];
        assert_eq!(
            friend.connection_state,
            FriendConnectionState::MoviePartyVerified,
            "verification is sticky across later observations"
        );
        assert_eq!(friend.ip.as_deref(), Some("100.64.0.6"));
    }

    #[test]
    fn upgrades_v1_identity_table_missing_key_label() {
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch(
            "
            CREATE TABLE device_identity (
                device_id TEXT PRIMARY KEY,
                display_name TEXT NOT NULL,
                public_key TEXT NOT NULL,
                platform TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );
            INSERT INTO device_identity VALUES
                ('legacy-id', 'Legacy fixture', 'legacy-public', 'macos', 42);
            PRAGMA user_version=1;
            ",
        )
        .expect("legacy schema");
        let db = MoviePartyDb {
            conn: Mutex::new(conn),
            path: PathBuf::from(":memory:"),
        };

        db.run_migrations().expect("upgrade");

        let conn = lock_mutex(&db.conn).expect("lock");
        let has_key_label = column_exists(&conn, "device_identity", "key_label").expect("columns");
        assert!(has_key_label);
        for column in [
            "schedule_id",
            "schedule_revision",
            "invitation_answer",
            "schedule_call_mode",
        ] {
            assert!(column_exists(&conn, "schedules", column).expect("columns"));
        }
        drop(conn);
        assert_eq!(
            db.schema_version().expect("version"),
            CURRENT_SCHEMA_VERSION
        );
        let identity = db.get_identity().unwrap().unwrap();
        assert_eq!(identity.device_id, "legacy-id");
        assert_eq!(identity.display_name, "Legacy fixture");
        assert_eq!(identity.public_key, "legacy-public");
        assert_eq!(identity.created_at_ms, 42);
        assert!(identity.key_label.is_empty());
        assert!(db.list_schedules().unwrap().is_empty());
        let plan = test_schedule("legacy-first-plan");
        db.insert_schedule_with_mode(&plan, Some("OFF")).unwrap();
        db.run_migrations().expect("idempotent repeat");
        assert_eq!(
            db.list_schedules().unwrap()[0].schedule_id,
            plan.schedule_id
        );
        assert_eq!(db.schedule_revision(&plan.schedule_id).unwrap(), Some(0));
        assert_eq!(
            db.schedule_call_mode(&plan.schedule_id).unwrap().as_deref(),
            Some("OFF")
        );
    }

    #[test]
    fn m41g_v13_resumes_partial_schedule_schema_without_losing_existing_answers() {
        let db = MoviePartyDb::open_in_memory().unwrap();
        let mut accepted = test_schedule("legacy-accepted");
        accepted.status = "Accepted".into();
        let mut declined = test_schedule("legacy-declined");
        declined.status = "Declined".into();
        let mut existing = test_schedule("existing-answer");
        existing.status = "Transferring".into();
        db.insert_schedule(&accepted).unwrap();
        db.insert_schedule(&declined).unwrap();
        db.insert_schedule_with_mode(&existing, Some("VOICE_ONLY"))
            .unwrap();
        db.execute_sql_for_test(
            "UPDATE schedules SET invitation_answer='Accepted' WHERE schedule_id='existing-answer';
             ALTER TABLE schedules DROP COLUMN schedule_revision;
             PRAGMA user_version=12;",
        )
        .unwrap();
        db.run_migrations().unwrap();
        assert_eq!(db.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
        for (id, answer) in [
            ("legacy-accepted", "Accepted"),
            ("legacy-declined", "Declined"),
            ("existing-answer", "Accepted"),
        ] {
            assert_eq!(db.schedule_answer(id).unwrap().as_deref(), Some(answer));
            assert_eq!(db.schedule_revision(id).unwrap(), Some(0));
        }
        assert_eq!(
            db.schedule_call_mode("existing-answer").unwrap().as_deref(),
            Some("VOICE_ONLY")
        );
        assert_eq!(
            db.list_schedules()
                .unwrap()
                .iter()
                .find(|s| s.schedule_id == "existing-answer")
                .unwrap()
                .status,
            "Transferring"
        );
        db.run_migrations().unwrap();
        assert_eq!(db.list_schedules().unwrap().len(), 3);
        assert_eq!(
            db.schedule_answer("existing-answer").unwrap().as_deref(),
            Some("Accepted")
        );
    }

    #[test]
    fn persists_and_retrieves_identity() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let identity = StoredIdentity {
            device_id: "test-device-id".to_string(),
            display_name: "Test Host".to_string(),
            public_key: "base64key".to_string(),
            platform: "macos".to_string(),
            created_at_ms: 1_000_000,
            key_label: "movie-party-device-signing-key".to_string(),
        };

        db.upsert_identity(&identity).expect("upsert");
        let retrieved = db.get_identity().expect("get").expect("some");
        assert_eq!(retrieved, identity);
    }

    #[test]
    fn identity_key_label_round_trips() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let identity = StoredIdentity {
            device_id: "label-device".to_string(),
            display_name: "Label".to_string(),
            public_key: "pk".to_string(),
            platform: "macos".to_string(),
            created_at_ms: 1,
            key_label: "custom-key-label".to_string(),
        };
        db.upsert_identity(&identity).expect("upsert");
        let retrieved = db.get_identity().expect("get").expect("some");
        assert_eq!(retrieved.key_label, "custom-key-label");
    }

    #[test]
    fn persists_and_lists_schedules() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let schedule = StoredSchedule {
            schedule_id: "sched-1".to_string(),
            room_id: "room-1".to_string(),
            media_id: "media-1".to_string(),
            scheduled_start_utc_ms: 10_000_000,
            planned_preload_utc_ms: 7_000_000,
            guest_device_id: "guest-1".to_string(),
            status: "Planned".to_string(),
            created_at_ms: 1_000_000,
        };

        db.insert_schedule(&schedule).expect("insert");
        let list = db.list_schedules().expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].schedule_id, "sched-1");

        db.update_schedule_status("sched-1", "Transferring")
            .expect("update");
        let updated = db.list_schedules().expect("list2");
        assert_eq!(updated[0].status, "Transferring");

        db.delete_schedule("sched-1").expect("delete");
        let empty = db.list_schedules().expect("list3");
        assert!(empty.is_empty());

        // M24B: the delete is a tombstone — the row survives with status
        // `Deleted`, so a stale ScheduleCreate/Update replay cannot resurrect
        // the schedule.
        let rows = db
            .conn
            .lock()
            .expect("lock")
            .query_row(
                "SELECT status FROM schedules WHERE schedule_id = 'sched-1'",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("tombstone row exists");
        assert_eq!(rows, "Deleted");
        // A refused re-insert is a silent no-op (the guarded INSERT selects no
        // row), so assert on the surviving state rather than on an error.
        db.insert_schedule(&schedule).expect("insert returns ok");
        let still_empty = db.list_schedules().expect("list4");
        assert!(
            still_empty.is_empty(),
            "re-inserting a deleted id must not resurrect it"
        );
        db.update_schedule_status("sched-1", "Planned").ok();
        db.update_schedule_start("sched-1", 99_999).ok();
        db.update_schedule_preload("sched-1", 99_999).ok();
        db.update_schedule_media("sched-1", "media-2").ok();
        let still_deleted = db
            .conn
            .lock()
            .expect("lock")
            .query_row(
                "SELECT status FROM schedules WHERE schedule_id = 'sched-1'",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("row after stale writes");
        assert_eq!(
            still_deleted, "Deleted",
            "no stale write may revive a deleted schedule"
        );
    }

    /// MP-068: a deletion is durable. Reopening the same database keeps the
    /// tombstone and keeps the id out of Upcoming, and a `ScheduleCreate`
    /// replayed after the restart is refused rather than resurrecting it.
    #[test]
    fn a_schedule_deletion_survives_a_restart_and_a_replayed_create() {
        let dir = std::env::temp_dir().join(format!(
            "mp-sched-restart-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("schedules.db");
        let schedule = StoredSchedule {
            schedule_id: "sched-restart".to_string(),
            room_id: "r".to_string(),
            media_id: "m".to_string(),
            scheduled_start_utc_ms: 1_786_811_400_000,
            planned_preload_utc_ms: 1_786_800_600_000,
            guest_device_id: "guest".to_string(),
            status: "Planned".to_string(),
            created_at_ms: 1,
        };
        {
            let db = MoviePartyDb::open(&db_path).expect("open");
            db.insert_schedule(&schedule).expect("insert");
            assert_eq!(db.delete_schedule("sched-restart").expect("delete"), 1);
        }
        {
            let db = MoviePartyDb::open(&db_path).expect("reopen");
            assert!(
                db.list_schedules().expect("list").is_empty(),
                "the restart must not bring the screening back"
            );
            db.insert_schedule(&schedule)
                .expect("replayed create returns ok");
            assert!(
                db.list_schedules().expect("list2").is_empty(),
                "a replayed create after a restart must not resurrect it"
            );
            let status: String = db
                .conn
                .lock()
                .expect("lock")
                .query_row(
                    "SELECT status FROM schedules WHERE schedule_id = 'sched-restart'",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .expect("tombstone still there");
            assert_eq!(status, "Deleted");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn claim_due_schedule_is_atomic_and_one_winner_only() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let schedule = StoredSchedule {
            schedule_id: "claim-1".to_string(),
            room_id: "room".to_string(),
            media_id: "media".to_string(),
            scheduled_start_utc_ms: 100,
            planned_preload_utc_ms: 50,
            guest_device_id: "guest".to_string(),
            status: "Planned".to_string(),
            created_at_ms: 1,
        };

        db.insert_schedule(&schedule).expect("insert");
        assert!(db.claim_due_schedule("claim-1", 60).expect("claim"));
        assert!(!db.claim_due_schedule("claim-1", 60).expect("claim2"));
        assert_eq!(db.list_schedules().expect("list")[0].status, "Claimed");
    }

    #[test]
    fn claimed_schedule_recovers_after_restart_before_execution() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let schedule = StoredSchedule {
            schedule_id: "claimed-restart".to_string(),
            room_id: "room".to_string(),
            media_id: "media".to_string(),
            scheduled_start_utc_ms: 100,
            planned_preload_utc_ms: 50,
            guest_device_id: "guest".to_string(),
            status: "Claimed".to_string(),
            created_at_ms: 1,
        };

        db.insert_schedule(&schedule).expect("insert");
        assert_eq!(db.recover_claimed_schedules(60).expect("recover"), 1);
        let due = db.due_schedules(60).expect("due");
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].status, "WaitingForPeer");
    }

    #[test]
    fn persists_and_manages_cache_entries() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let entry = StoredCacheEntry {
            media_id: "local-abc".to_string(),
            filename: "movie.mkv".to_string(),
            file_size: 4_500_000_000,
            full_hash: "hash123".to_string(),
            cache_root: "/tmp/cache".to_string(),
            bytes_available: 2_000_000_000,
            created_at_ms: 1_000_000,
        };

        db.upsert_cache_entry(&entry).expect("upsert");
        let list = db.list_cache_entries().expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].bytes_available, 2_000_000_000);

        db.delete_cache_entry("local-abc").expect("delete");
        let empty = db.list_cache_entries().expect("list2");
        assert!(empty.is_empty());
    }

    #[test]
    fn f09_owned_keyed_cache_read_matches_registry_and_records_indexed_cost() {
        use std::time::Instant;
        let db = MoviePartyDb::open_in_memory().unwrap();
        const COUNT: u32 = 8192;
        let target = format!("owned-{:05}", COUNT - 1);
        for index in 0..COUNT {
            db.upsert_cache_entry(&StoredCacheEntry {
                media_id: format!("owned-{index:05}"),
                filename: format!("fixture-{index}.mp4"),
                file_size: u64::from(index) * 1024,
                full_hash: "owned-fixture-digest".into(),
                cache_root: "/owned-fixture-only".into(),
                bytes_available: u64::from(index),
                created_at_ms: i64::from(index),
            })
            .unwrap();
        }
        let exact = |entry: StoredCacheEntry| {
            assert_eq!(entry.media_id, target);
            assert_eq!(entry.filename, format!("fixture-{}.mp4", COUNT - 1));
            assert_eq!(entry.file_size, u64::from(COUNT - 1) * 1024);
            assert_eq!(entry.full_hash, "owned-fixture-digest");
            assert_eq!(entry.cache_root, "/owned-fixture-only");
            assert_eq!(entry.bytes_available, u64::from(COUNT - 1));
            assert_eq!(entry.created_at_ms, i64::from(COUNT - 1));
        };
        let scan = || {
            db.list_cache_entries()
                .unwrap()
                .into_iter()
                .find(|entry| entry.media_id == target)
                .unwrap()
        };
        let read = || db.cache_entry(&target).unwrap().unwrap();
        exact(scan());
        exact(read());
        assert!(db.cache_entry("absent';--").unwrap().is_none());
        assert_eq!(db.list_cache_entries().unwrap().len(), COUNT as usize);
        let plan = lock_mutex(&db.conn)
            .unwrap()
            .query_row(
                "EXPLAIN QUERY PLAN SELECT media_id FROM cache_entries WHERE media_id=?1",
                params![target],
                |row| row.get::<_, String>(3),
            )
            .unwrap();
        assert!(
            plan.contains("SEARCH cache_entries") && plan.contains("media_id=?"),
            "{plan}"
        );
        let mut before = Vec::with_capacity(32);
        let mut after = Vec::with_capacity(32);
        for round in 0..32 {
            let (old, new) = if round % 2 == 0 {
                let clock = Instant::now();
                let x = std::hint::black_box(scan());
                let old = clock.elapsed();
                let clock = Instant::now();
                let y = std::hint::black_box(read());
                let new = clock.elapsed();
                exact(x);
                exact(y);
                (old, new)
            } else {
                let clock = Instant::now();
                let y = std::hint::black_box(read());
                let new = clock.elapsed();
                let clock = Instant::now();
                let x = std::hint::black_box(scan());
                let old = clock.elapsed();
                exact(x);
                exact(y);
                (old, new)
            };
            before.push(old.as_nanos());
            after.push(new.as_nanos());
        }
        println!("F09_OWNED_CACHE_TIMINGS rows={COUNT} index={plan:?} before_ns={before:?} after_ns={after:?}");
    }

    #[test]
    fn persists_and_retrieves_chat_messages() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let msg = StoredChatMessage {
            message_id: "msg-1".to_string(),
            room_id: "room-1".to_string(),
            sender: "Host".to_string(),
            body: "Hello!".to_string(),
            created_host_time_us: 1000,
        };

        db.insert_chat_message(&msg).expect("insert");
        let messages = db.get_chat_messages("room-1", 10).expect("get");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].body, "Hello!");

        // Insert another message
        let msg2 = StoredChatMessage {
            message_id: "msg-2".to_string(),
            room_id: "room-1".to_string(),
            sender: "Guest".to_string(),
            body: "Hi!".to_string(),
            created_host_time_us: 2000,
        };
        db.insert_chat_message(&msg2).expect("insert2");

        // Should return in chronological order with limit
        let messages = db.get_chat_messages("room-1", 1).expect("get2");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].body, "Hi!");
    }

    #[test]
    fn duplicate_schedule_id_is_idempotent() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let schedule = StoredSchedule {
            schedule_id: "dup".to_string(),
            room_id: "room".to_string(),
            media_id: "media".to_string(),
            scheduled_start_utc_ms: 100,
            planned_preload_utc_ms: 50,
            guest_device_id: "guest".to_string(),
            status: "Planned".to_string(),
            created_at_ms: 1,
        };

        db.insert_schedule(&schedule).expect("first");
        db.insert_schedule(&schedule).expect("second (upsert)");
        let list = db.list_schedules().expect("list");
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn restart_persistence_with_file() {
        let dir = std::env::temp_dir().join(format!("mp_test_{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("dir");
        let db_path = dir.join("test.db");

        {
            let db = MoviePartyDb::open(&db_path).expect("open1");
            db.upsert_identity(&StoredIdentity {
                device_id: "persistent-device".to_string(),
                display_name: "Persistent".to_string(),
                public_key: "key".to_string(),
                platform: "macos".to_string(),
                created_at_ms: 100,
                key_label: "persistent-key".to_string(),
            })
            .expect("upsert1");
        }

        // Reopen — identity must survive
        {
            let db = MoviePartyDb::open(&db_path).expect("open2");
            let identity = db.get_identity().expect("get").expect("exists");
            assert_eq!(identity.device_id, "persistent-device");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_identity_row_surfaces_read_error() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        {
            let conn = db.conn.lock().expect("conn");
            conn.execute(
                "INSERT INTO device_identity
                 (device_id, display_name, public_key, platform, created_at_ms, key_label)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params!["bad", "Bad", "pk", "macos", "not-an-integer", "label"],
            )
            .expect("insert");
        }

        assert!(
            db.get_identity().is_err(),
            "corrupt identity metadata must surface an error, not look like first launch"
        );
    }

    /// Regression: the storage-layer duplicate divided BYTES by
    /// a BITS-per-second goodput (8× optimistic). The canonical
    /// scheduling::calculate_preload_start is bits-correct: 1 GB at
    /// 10 Mbps takes 800 s, ×1.4 = 1120 s ≈ 1_120_000 ms before the
    /// 15-min preparation margin.
    #[test]
    fn preload_deadline_uses_the_canonical_bits_correct_formula() {
        let start = crate::scheduling::calculate_preload_start(crate::scheduling::PreloadInputs {
            remaining_bytes: 1_000_000_000,
            conservative_goodput_bps: 10_000_000,
            scheduled_start_utc_ms: 1_000_000_000,
        })
        .expect("valid inputs");
        // 1e9 bytes × 8 / 1e7 bps = 800 s; ×1.4 = 1120 s = 1_120_000 ms;
        // − 15 min margin (900_000 ms).
        assert_eq!(start, 1_000_000_000 - 1_120_000 - 900_000);
    }

    #[test]
    fn preload_deadline_zero_goodput_is_an_error_not_a_guess() {
        // The canonical function refuses to guess on unknown throughput;
        // the caller (adaptive_preload_deadline) supplies the fallback.
        let result = crate::scheduling::calculate_preload_start(crate::scheduling::PreloadInputs {
            remaining_bytes: 1_000,
            conservative_goodput_bps: 0,
            scheduled_start_utc_ms: 1_000,
        });
        assert_eq!(
            result,
            Err(crate::scheduling::SchedulingError::MissingGoodput)
        );
    }

    #[test]
    fn overdue_schedules_returns_planned_past_preload() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let schedule = StoredSchedule {
            schedule_id: "overdue-1".to_string(),
            room_id: "room-1".to_string(),
            media_id: "media-1".to_string(),
            scheduled_start_utc_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64
                + 60_000,
            planned_preload_utc_ms: 1, // Way in the past
            guest_device_id: "guest-1".to_string(),
            status: "Planned".to_string(),
            created_at_ms: 1_000_000,
        };
        db.insert_schedule(&schedule).expect("insert");

        let overdue = db.overdue_schedules().expect("overdue");
        assert_eq!(overdue.len(), 1);
        assert_eq!(overdue[0].schedule_id, "overdue-1");

        // Mark as transferring — should no longer be overdue
        db.update_schedule_status("overdue-1", "Transferring")
            .expect("update");
        let overdue_after = db.overdue_schedules().expect("overdue2");
        assert!(overdue_after.is_empty());
    }

    #[test]
    fn next_preload_deadline_returns_none_when_no_pending_schedule_exists() {
        let db = MoviePartyDb::open_in_memory().expect("open");

        assert_eq!(db.next_preload_deadline(100).expect("deadline"), None);
    }

    #[test]
    fn retention_remove_deletes_cache_entry() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let entry = StoredCacheEntry {
            media_id: "to-delete".to_string(),
            filename: "movie.mkv".to_string(),
            file_size: 4_500_000_000,
            full_hash: "hash123".to_string(),
            cache_root: "/tmp/cache".to_string(),
            bytes_available: 2_000_000_000,
            created_at_ms: 1_000_000,
        };
        db.upsert_cache_entry(&entry).expect("upsert");
        assert_eq!(db.list_cache_entries().expect("list").len(), 1);

        db.retention_remove("to-delete").expect("remove");
        assert!(db.list_cache_entries().expect("list2").is_empty());
    }

    fn sent_invite(nonce_seed: u8, ours: &str, now_ms: i64) -> crate::friends::FriendInvite {
        let identity = crate::identity::DeviceIdentity::from_seed_for_tests(ours, [nonce_seed; 32]);
        crate::friends::create_invite(
            &identity,
            "Abhijai",
            ours,
            now_ms,
            crate::friends::FRIEND_INVITE_TTL_MS,
        )
        .expect("invite")
    }

    #[test]
    fn an_issued_invitation_can_be_attributed_to_the_friend_it_was_handed_to() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let ours = "abhijai-mac.tailc930b7.ts.net.";
        let priya = "priya-mac.tailc930b7.ts.net.";
        let now = 1_767_225_600_000_i64;
        let invite = sent_invite(3, ours, now);
        let nonce = invite.nonce.clone();
        db.record_friend_invite(&invite, "SENT", now)
            .expect("record");

        // The invite names its sender, so until it is attributed there is no way
        // to know who it was handed to — and no duplicate may be reported.
        assert_eq!(
            db.pending_sent_invite_for_recipient(priya, now)
                .expect("query"),
            None
        );
        db.set_invite_recipient(&nonce, priya).expect("attribute");
        assert_eq!(
            db.pending_sent_invite_for_recipient(priya, now)
                .expect("query"),
            Some(nonce.clone())
        );
        // Another friend's row must not inherit it.
        assert_eq!(
            db.pending_sent_invite_for_recipient("someone-else.tailc930b7.ts.net.", now)
                .expect("query"),
            None
        );
    }

    #[test]
    fn a_settled_or_expired_invitation_is_no_longer_outstanding() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let ours = "abhijai-mac.tailc930b7.ts.net.";
        let priya = "priya-mac.tailc930b7.ts.net.";
        let now = 1_767_225_600_000_i64;
        let invite = sent_invite(5, ours, now);
        let nonce = invite.nonce.clone();
        let expires = invite.expires_at_ms;
        db.record_friend_invite(&invite, "SENT", now)
            .expect("record");
        db.set_invite_recipient(&nonce, priya).expect("attribute");
        assert!(db
            .pending_sent_invite_for_recipient(priya, now)
            .expect("query")
            .is_some());

        // Past its expiry the same row stops counting, without any cleanup.
        assert!(db
            .pending_sent_invite_for_recipient(priya, expires)
            .expect("query")
            .is_none());

        // And once it is accepted it is a friendship, not a pending request.
        let second = sent_invite(6, ours, now);
        let second_nonce = second.nonce.clone();
        db.record_friend_invite(&second, "SENT", now)
            .expect("record");
        db.set_invite_recipient(&second_nonce, priya)
            .expect("attribute");
        assert!(db
            .settle_friend_invite(&second_nonce, "ACCEPTED", now)
            .expect("settle"));
        assert_eq!(
            db.pending_sent_invite_for_recipient(priya, now)
                .expect("query"),
            Some(nonce),
            "the still-pending first invite is the outstanding one"
        );
    }

    #[test]
    fn an_invitation_we_received_is_never_attributed_as_one_we_sent() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let now = 1_767_225_600_000_i64;
        let invite = sent_invite(9, "priya-mac.tailc930b7.ts.net.", now);
        let nonce = invite.nonce.clone();
        db.record_friend_invite(&invite, "RECEIVED", now)
            .expect("record");
        let error = db
            .set_invite_recipient(&nonce, "someone")
            .expect_err("a received invite is not ours to attribute");
        assert!(error.to_string().contains("MP-STORE-004"), "{error}");
    }

    // ── Reciprocal acknowledgement (v12) ──────────────────────────────────

    fn issuer_identity() -> crate::identity::DeviceIdentity {
        crate::identity::DeviceIdentity::from_seed_for_tests(
            "7d1a9c3e-2b4f-7a61-9c3e-0000000000cd",
            [21u8; 32],
        )
    }

    fn acceptor_identity() -> crate::identity::DeviceIdentity {
        crate::identity::DeviceIdentity::from_seed_for_tests(
            "7d1a9c3e-2b4f-7a61-9c3e-0000000000ef",
            [22u8; 32],
        )
    }

    fn issuer_invite(db: &MoviePartyDb, now_ms: i64, ttl_ms: i64) -> crate::friends::FriendInvite {
        let invite = crate::friends::create_invite(
            &issuer_identity(),
            "Abhi",
            "abhi-mac.tailc930b7.ts.net.",
            now_ms,
            ttl_ms,
        )
        .expect("invite");
        db.record_friend_invite(&invite, "SENT", now_ms)
            .expect("record");
        invite
    }

    fn accept(
        db: &MoviePartyDb,
        nonce: &str,
        identity: &crate::identity::DeviceIdentity,
        now_ms: i64,
    ) -> IssuerAcceptance {
        db.apply_incoming_friend_acceptance(
            nonce,
            &identity.device_id,
            &identity.public_key_base64(),
            "riya-mac.tailc930b7.ts.net.",
            "Riya",
            now_ms,
            Some("100.64.0.9"),
        )
        .expect("apply")
    }

    fn accept_as(
        db: &MoviePartyDb,
        nonce: &str,
        identity: &crate::identity::DeviceIdentity,
        peer_key: &str,
        now_ms: i64,
    ) -> IssuerAcceptance {
        db.apply_incoming_friend_acceptance(
            nonce,
            &identity.device_id,
            &identity.public_key_base64(),
            peer_key,
            "Riya",
            now_ms,
            Some("100.64.0.9"),
        )
        .expect("apply")
    }

    /// Record an invitation this device received, the way the exchange path does.
    fn received_invite(
        db: &MoviePartyDb,
        now_ms: i64,
        ttl_ms: i64,
    ) -> crate::friends::FriendInvite {
        let invite = crate::friends::create_invite(
            &issuer_identity(),
            "Abhi",
            "abhi-mac.tailc930b7.ts.net.",
            now_ms,
            ttl_ms,
        )
        .expect("invite");
        db.record_friend_invite(&invite, "RECEIVED", now_ms)
            .expect("record");
        invite
    }

    fn prepare_received(db: &MoviePartyDb, nonce: &str, now_ms: i64) {
        assert_eq!(
            db.prepare_friend_acceptance(
                nonce,
                &acceptor_identity().device_id,
                &acceptor_identity().public_key_base64(),
                "riya-mac.tailc930b7.ts.net.",
                "Riya",
                now_ms,
            )
            .expect("prepare"),
            PrepareAcceptance::Ready
        );
    }

    fn recipient_ack(
        db: &MoviePartyDb,
        nonce: &str,
        outcome: &str,
        now_ms: i64,
        ip: Option<&str>,
    ) -> RecipientAck {
        db.record_friend_acceptance_ack(
            nonce,
            &acceptor_identity().device_id,
            &acceptor_identity().public_key_base64(),
            outcome,
            now_ms,
            ip,
        )
        .expect("ack")
    }

    #[test]
    fn migration_v12_adds_the_acknowledgement_columns_to_a_v11_database() {
        let dir = std::env::temp_dir().join(format!("mp-ack-mig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("ack.db");
        {
            let db = MoviePartyDb::open(&db_path).expect("open at v12");
            issuer_invite(&db, 1_000, 60_000);
        }
        {
            let conn = Connection::open(&db_path).expect("open raw");
            // Exactly the v6 shape plus v7's column — what a v11 database holds.
            conn.execute_batch(
                "DROP TABLE friend_invites;
                 CREATE TABLE friend_invites (
                    nonce            TEXT PRIMARY KEY,
                    direction        TEXT NOT NULL CHECK (direction IN ('SENT', 'RECEIVED')),
                    peer_device_id   TEXT NOT NULL,
                    public_key       TEXT NOT NULL,
                    peer_key         TEXT NOT NULL,
                    display_name     TEXT NOT NULL,
                    issued_at_ms     INTEGER NOT NULL,
                    expires_at_ms    INTEGER NOT NULL,
                    outcome          TEXT NOT NULL DEFAULT 'PENDING'
                                     CHECK (outcome IN ('PENDING', 'ACCEPTED', 'DECLINED', 'REVOKED', 'EXPIRED')),
                    updated_at_ms    INTEGER NOT NULL,
                    recipient_peer_key TEXT
                 );
                 PRAGMA user_version=11;",
            )
            .expect("rewind to v11");
        }

        let db = MoviePartyDb::open(&db_path).expect("migrate to v12");
        assert_eq!(
            db.schema_version().expect("version"),
            CURRENT_SCHEMA_VERSION
        );
        let invite = issuer_invite(&db, 1_000, 60_000);
        let exchange = db
            .invite_exchange(&invite.nonce)
            .expect("read")
            .expect("row");
        assert_eq!(exchange.ack_attempts, 0, "existing rows start at zero");
        assert_eq!(exchange.acceptor_device_id, None);
        // And the new columns are writable on the migrated table.
        assert_eq!(
            accept(&db, &invite.nonce, &acceptor_identity(), 1_100),
            IssuerAcceptance::Accepted
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_acceptance_applies_once_and_a_second_device_cannot_spend_the_same_link() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let invite = issuer_invite(&db, 1_000, 60_000);
        assert_eq!(
            accept(&db, &invite.nonce, &acceptor_identity(), 1_100),
            IssuerAcceptance::Accepted
        );
        // The same device repeating itself is idempotent, not a second friend.
        assert_eq!(
            accept(&db, &invite.nonce, &acceptor_identity(), 1_200),
            IssuerAcceptance::AlreadyAccepted
        );
        // A different device presenting the same link is refused.
        let stranger = crate::identity::DeviceIdentity::from_seed_for_tests(
            "7d1a9c3e-2b4f-7a61-9c3e-0000000000aa",
            [23u8; 32],
        );
        assert_eq!(
            accept(&db, &invite.nonce, &stranger, 1_300),
            IssuerAcceptance::Spent
        );
        let friends = db.list_friends().expect("friends");
        assert_eq!(friends.len(), 1);
        assert_eq!(friends[0].peer_key, "riya-mac.tailc930b7.ts.net.");
        assert_eq!(
            db.friend_invite_outcome(&invite.nonce)
                .expect("read")
                .as_deref(),
            Some("ACCEPTED")
        );
    }

    #[test]
    fn a_revoked_link_cannot_establish_friendship_even_though_it_is_still_on_disk() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let invite = issuer_invite(&db, 1_000, 60_000);
        assert!(
            db.revoke_sent_invite(&invite.nonce, 1_050).expect("revoke"),
            "the issuer can withdraw its own pending invitation"
        );
        // The acceptance was prepared by the other device before it heard about
        // the revocation; applying it now must change nothing.
        assert_eq!(
            accept(&db, &invite.nonce, &acceptor_identity(), 1_100),
            IssuerAcceptance::Revoked
        );
        assert!(db.list_friends().expect("friends").is_empty());
        assert_eq!(
            db.friend_invite_outcome(&invite.nonce)
                .expect("read")
                .as_deref(),
            Some("REVOKED")
        );
    }

    #[test]
    fn an_acceptance_after_the_signed_expiry_refuses_and_records_the_expiry() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let invite = issuer_invite(&db, 1_000, 1_000);
        assert_eq!(
            accept(&db, &invite.nonce, &acceptor_identity(), 2_500),
            IssuerAcceptance::Expired
        );
        assert!(db.list_friends().expect("friends").is_empty());
        assert_eq!(
            db.friend_invite_outcome(&invite.nonce)
                .expect("read")
                .as_deref(),
            Some("EXPIRED")
        );
    }

    #[test]
    fn an_unknown_or_received_nonce_is_never_an_acceptance() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        assert_eq!(
            accept(&db, "AAAAAAAAAAAAAAAAAAAAAA", &acceptor_identity(), 1_100),
            IssuerAcceptance::Unknown
        );
        let received = crate::friends::create_invite(
            &issuer_identity(),
            "Abhi",
            "abhi-mac.tailc930b7.ts.net.",
            1_000,
            60_000,
        )
        .expect("invite");
        db.record_friend_invite(&received, "RECEIVED", 1_010)
            .expect("record as received");
        assert_eq!(
            accept(&db, &received.nonce, &acceptor_identity(), 1_100),
            IssuerAcceptance::Unknown,
            "an invitation we received is not ours to accept into friendship"
        );
    }

    #[test]
    fn an_identity_collision_is_refused_without_rewriting_the_existing_friend() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let first = issuer_invite(&db, 1_000, 60_000);
        assert_eq!(
            accept(&db, &first.nonce, &acceptor_identity(), 1_100),
            IssuerAcceptance::Accepted
        );
        let second = issuer_invite(&db, 1_200, 60_000);
        let impostor = crate::identity::DeviceIdentity::from_seed_for_tests(
            "7d1a9c3e-2b4f-7a61-9c3e-0000000000bb",
            [24u8; 32],
        );
        assert_eq!(
            accept(&db, &second.nonce, &impostor, 1_300),
            IssuerAcceptance::IdentityConflict
        );
        let identity = db
            .friend_identity_for_peer("riya-mac.tailc930b7.ts.net.")
            .expect("read")
            .expect("still bound");
        assert_eq!(identity.0, acceptor_identity().device_id);
    }

    #[test]
    fn a_prepared_acceptance_is_a_contact_awaiting_confirmation_and_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("mp-ack-pending-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("pending.db");
        let invite = {
            let db = MoviePartyDb::open(&db_path).expect("open");
            let invite = crate::friends::create_invite(
                &issuer_identity(),
                "Abhi",
                "abhi-mac.tailc930b7.ts.net.",
                1_000,
                60_000,
            )
            .expect("invite");
            db.record_friend_invite(&invite, "RECEIVED", 1_010)
                .expect("record");
            assert_eq!(
                db.prepare_friend_acceptance(
                    &invite.nonce,
                    &acceptor_identity().device_id,
                    &acceptor_identity().public_key_base64(),
                    "riya-mac.tailc930b7.ts.net.",
                    "Riya",
                    1_100,
                )
                .expect("prepare"),
                PrepareAcceptance::Ready
            );
            invite
        };

        {
            let db = MoviePartyDb::open(&db_path).expect("reopen");
            let friends = db.list_friends().expect("friends");
            assert_eq!(friends.len(), 1);
            assert_eq!(
                db.friend_trust_state("abhi-mac.tailc930b7.ts.net.")
                    .expect("trust"),
                Some(crate::friends::FriendshipState::AwaitingConfirmation),
                "a local decision is not a friendship"
            );
            let pending = db.pending_acceptance_acks(1_200).expect("pending");
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].nonce, invite.nonce);
            assert_eq!(pending[0].acceptor_peer_key, "riya-mac.tailc930b7.ts.net.");
            assert_eq!(
                pending[0].issuer_public_key,
                issuer_identity().public_key_base64()
            );
            // Preparing again (a retry) bumps the attempt count, not the state.
            assert_eq!(
                db.prepare_friend_acceptance(
                    &invite.nonce,
                    &acceptor_identity().device_id,
                    &acceptor_identity().public_key_base64(),
                    "riya-mac.tailc930b7.ts.net.",
                    "Riya",
                    1_300,
                )
                .expect("prepare again"),
                PrepareAcceptance::Ready
            );
            assert_eq!(
                db.invite_exchange(&invite.nonce)
                    .expect("read")
                    .expect("row")
                    .ack_attempts,
                2
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_confirmed_acknowledgement_promotes_the_contact_and_a_refusal_removes_it() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let accepted = crate::friends::create_invite(
            &issuer_identity(),
            "Abhi",
            "abhi-mac.tailc930b7.ts.net.",
            1_000,
            60_000,
        )
        .expect("invite");
        db.record_friend_invite(&accepted, "RECEIVED", 1_010)
            .expect("record");
        db.prepare_friend_acceptance(
            &accepted.nonce,
            &acceptor_identity().device_id,
            &acceptor_identity().public_key_base64(),
            "riya-mac.tailc930b7.ts.net.",
            "Riya",
            1_100,
        )
        .expect("prepare");
        assert_eq!(
            db.record_friend_acceptance_ack(
                &accepted.nonce,
                &acceptor_identity().device_id,
                &acceptor_identity().public_key_base64(),
                "ACCEPTED",
                1_200,
                Some("100.64.0.4")
            )
            .expect("confirm"),
            RecipientAck::Accepted
        );
        assert_eq!(
            db.friend_trust_state("abhi-mac.tailc930b7.ts.net.")
                .expect("trust"),
            Some(crate::friends::FriendshipState::Accepted)
        );
        let friend = db.list_friends().expect("friends").remove(0);
        assert_eq!(friend.ip.as_deref(), Some("100.64.0.4"));
        assert_eq!(
            friend.last_verified_at_ms, None,
            "a signed acceptance is a friendship, not a ping"
        );

        db.record_friend_invite(&accepted, "RECEIVED", 1_300)
            .expect("re-record");
        assert_eq!(
            db.prepare_friend_acceptance(
                &accepted.nonce,
                &acceptor_identity().device_id,
                &acceptor_identity().public_key_base64(),
                "riya-mac.tailc9307.ts.net.",
                "Riya",
                1_400,
            )
            .expect("prepare"),
            PrepareAcceptance::Settled,
            "a settled invitation cannot be accepted twice"
        );
        // A refusal only removes the provisional row, never an established friend.
        db.record_friend_acceptance_ack(
            &accepted.nonce,
            &acceptor_identity().device_id,
            &acceptor_identity().public_key_base64(),
            "REVOKED",
            1_500,
            None,
        )
        .expect("refuse");
        assert_eq!(
            db.friend_trust_state("abhi-mac.tailc930b7.ts.net.")
                .expect("trust"),
            Some(crate::friends::FriendshipState::Accepted),
            "an established friendship must not be deleted by a late refusal"
        );
    }

    #[test]
    fn a_late_acceptance_cannot_overturn_a_newer_block_or_removal() {
        use crate::friends::FriendshipState;
        for newer in [FriendshipState::Blocked, FriendshipState::Removed] {
            let db = MoviePartyDb::open_in_memory().expect("open");
            let invite = received_invite(&db, 1_000, 60_000);
            prepare_received(&db, &invite.nonce, 1_050);
            db.set_friend_trust_state(&invite.from_peer_key, newer, 1_100)
                .expect("block");
            assert_eq!(
                recipient_ack(&db, &invite.nonce, "ACCEPTED", 1_200, Some("100.64.0.4")),
                RecipientAck::Refused,
                "a completed transaction is not a friendship"
            );
            assert_eq!(
                db.friend_trust_state(&invite.from_peer_key).expect("trust"),
                Some(newer),
                "a late acknowledgement must not resurrect a {newer:?} contact"
            );
            assert_eq!(
                db.list_friends().expect("friends").len(),
                1,
                "the block keeps one contact row, not a second provisional one"
            );
            assert_eq!(
                db.invite_exchange(&invite.nonce)
                    .expect("exchange")
                    .expect("row")
                    .outcome,
                "ACCEPTED",
                "the decision is settled so the acknowledgement is not retried"
            );
            // A retry after a lost answer is safe and does not promote again.
            assert_eq!(
                recipient_ack(&db, &invite.nonce, "ACCEPTED", 1_300, None),
                RecipientAck::AlreadyApplied
            );
            assert_eq!(
                db.friend_trust_state(&invite.from_peer_key).expect("trust"),
                Some(newer)
            );
        }
    }

    #[test]
    fn an_acknowledgement_after_the_deadline_grants_nothing() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let invite = received_invite(&db, 1_000, 500);
        prepare_received(&db, &invite.nonce, 1_050);
        assert_eq!(
            recipient_ack(&db, &invite.nonce, "ACCEPTED", 1_500, Some("100.64.0.4")),
            RecipientAck::Expired
        );
        assert_eq!(
            db.friend_trust_state(&invite.from_peer_key).expect("trust"),
            None,
            "an expired invitation leaves no provisional contact behind"
        );
        assert_eq!(
            db.invite_exchange(&invite.nonce)
                .expect("exchange")
                .expect("row")
                .outcome,
            "EXPIRED"
        );
        assert_eq!(
            recipient_ack(&db, &invite.nonce, "ACCEPTED", 1_600, None),
            RecipientAck::Settled,
            "a retry after the deadline is not a success either"
        );
    }

    #[test]
    fn an_acknowledgement_for_another_device_identity_is_refused() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let invite = received_invite(&db, 1_000, 60_000);
        prepare_received(&db, &invite.nonce, 1_050);
        let impostor = crate::identity::DeviceIdentity::from_seed_for_tests(
            "7d1a9c3e-2b4f-7a61-9c3e-0000000000aa",
            [23u8; 32],
        );
        assert_eq!(
            db.record_friend_acceptance_ack(
                &invite.nonce,
                &impostor.device_id,
                &impostor.public_key_base64(),
                "ACCEPTED",
                1_200,
                Some("100.64.0.4"),
            )
            .expect("ack"),
            RecipientAck::IdentityMismatch,
            "the answer must name the device and key this invitation was prepared for"
        );
        assert_eq!(
            db.friend_trust_state(&invite.from_peer_key).expect("trust"),
            Some(crate::friends::FriendshipState::AwaitingConfirmation)
        );
        assert_eq!(
            db.invite_exchange(&invite.nonce)
                .expect("exchange")
                .expect("row")
                .outcome,
            "PENDING",
            "a mismatched answer must not settle the invitation either"
        );
    }

    #[test]
    fn an_answer_for_a_superseded_invitation_cannot_decide_the_newer_one() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let old = received_invite(&db, 1_000, 60_000);
        prepare_received(&db, &old.nonce, 1_050);
        // The same identity issues a second invitation while the first answer is
        // still in flight; the second one is the open decision.
        let newer = received_invite(&db, 1_100, 60_000);
        prepare_received(&db, &newer.nonce, 1_150);
        assert_eq!(
            recipient_ack(&db, &old.nonce, "ACCEPTED", 1_200, Some("100.64.0.4")),
            RecipientAck::Superseded
        );
        assert_eq!(
            db.invite_exchange(&old.nonce)
                .expect("exchange")
                .expect("row")
                .outcome,
            "PENDING",
            "the superseded answer changed nothing"
        );
        assert_eq!(
            db.friend_trust_state(&old.from_peer_key).expect("trust"),
            Some(crate::friends::FriendshipState::AwaitingConfirmation),
            "the newer invitation is still waiting for its own answer"
        );
        assert_eq!(
            recipient_ack(&db, &newer.nonce, "ACCEPTED", 1_300, None),
            RecipientAck::Accepted
        );
    }

    #[test]
    fn an_answer_naming_a_different_pinned_key_is_refused_without_rebinding() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let invite = received_invite(&db, 1_000, 60_000);
        prepare_received(&db, &invite.nonce, 1_050);
        let other_key = crate::identity::DeviceIdentity::from_seed_for_tests(
            &invite.from_device_id,
            [31u8; 32],
        )
        .public_key_base64();
        assert_ne!(other_key, invite.from_public_key);
        db.set_friend_identity(&invite.from_peer_key, &invite.from_device_id, &other_key)
            .expect("repin");
        assert_eq!(
            recipient_ack(&db, &invite.nonce, "ACCEPTED", 1_200, None),
            RecipientAck::IdentityMismatch,
            "the answer was written against the key the invitation named"
        );
        assert_eq!(
            db.friend_trust_state(&invite.from_peer_key).expect("trust"),
            Some(crate::friends::FriendshipState::AwaitingConfirmation),
            "no silent rebind and no silent promotion"
        );
    }

    #[test]
    fn a_recipient_specific_invitation_cannot_be_spent_by_another_device() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let invite = issuer_invite(&db, 1_000, 60_000);
        db.set_invite_recipient(&invite.nonce, "priya-mac.tailc930b7.ts.net.")
            .expect("attribute");
        let stranger = crate::identity::DeviceIdentity::from_seed_for_tests(
            "7d1a9c3e-2b4f-7a61-9c3e-0000000000ee",
            [5u8; 32],
        );
        assert_eq!(
            accept_as(
                &db,
                &invite.nonce,
                &stranger,
                "stranger-mac.tailc930b7.ts.net.",
                1_100
            ),
            IssuerAcceptance::IdentityConflict,
            "the link was written for one person, and a forwarded link is not that person"
        );
        assert_eq!(
            db.friend_trust_state("priya-mac.tailc930b7.ts.net.")
                .expect("state"),
            None
        );
        assert_eq!(
            db.friend_invite_outcome(&invite.nonce).expect("outcome"),
            Some("PENDING".to_string()),
            "a refused acceptance leaves the intended recipient able to use it"
        );
    }

    #[test]
    fn a_peer_name_bound_to_one_key_is_never_rebound_by_a_second_key() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        let first = issuer_invite(&db, 1_000, 60_000);
        assert_eq!(
            accept(&db, &first.nonce, &acceptor_identity(), 1_100),
            IssuerAcceptance::Accepted
        );
        let pinned = db
            .friend_identity_for_peer("riya-mac.tailc930b7.ts.net.")
            .expect("identity")
            .expect("pinned");
        assert_eq!(pinned.1, acceptor_identity().public_key_base64());

        let second = issuer_invite(&db, 1_200, 60_000);
        let impostor = crate::identity::DeviceIdentity::from_seed_for_tests(
            &acceptor_identity().device_id,
            [9u8; 32],
        );
        assert_ne!(impostor.public_key_base64(), pinned.1);
        assert_eq!(
            accept_as(
                &db,
                &second.nonce,
                &impostor,
                "riya-mac.tailc930b7.ts.net.",
                1_300
            ),
            IssuerAcceptance::IdentityConflict,
            "the same device id with a different key is a collision, not an upgrade"
        );
        assert_eq!(
            db.friend_identity_for_peer("riya-mac.tailc930b7.ts.net.")
                .expect("identity")
                .expect("pinned")
                .1,
            pinned.1,
            "the pinned key was not replaced"
        );
        assert_eq!(
            db.friend_trust_state("riya-mac.tailc930b7.ts.net.")
                .expect("state"),
            Some(crate::friends::FriendshipState::Accepted)
        );
    }

    #[test]
    fn an_acceptance_and_a_revocation_racing_cannot_both_win() {
        use std::sync::Arc;
        for round in 0..24 {
            let db = Arc::new(MoviePartyDb::open_in_memory().expect("open"));
            let invite = issuer_invite(&db, 1_000, 60_000);
            let acceptor = acceptor_identity();
            let accepting = {
                let db = db.clone();
                let nonce = invite.nonce.clone();
                std::thread::spawn(move || {
                    db.apply_incoming_friend_acceptance(
                        &nonce,
                        &acceptor.device_id,
                        &acceptor.public_key_base64(),
                        "riya-mac.tailc930b7.ts.net.",
                        "Riya",
                        1_500,
                        None,
                    )
                    .expect("apply")
                })
            };
            let revoking = {
                let db = db.clone();
                let nonce = invite.nonce.clone();
                std::thread::spawn(move || db.revoke_sent_invite(&nonce, 1_500).expect("revoke"))
            };
            let accepted = accepting.join().expect("join");
            let revoked = revoking.join().expect("join");
            let outcome = db
                .friend_invite_outcome(&invite.nonce)
                .expect("read")
                .expect("row");
            let friends = db.list_friends().expect("friends");
            match (accepted, revoked, outcome.as_str(), friends.len()) {
                (IssuerAcceptance::Accepted, false, "ACCEPTED", 1) => {}
                (IssuerAcceptance::Accepted, true, "REVOKED", 0) => {
                    // The revocation landed after the friendship was written. The
                    // pair is friends and the link is closed; nothing is half-applied.
                }
                (IssuerAcceptance::Revoked, true, "REVOKED", 0) => {}
                (accepted, revoked, outcome, friends) => panic!(
                    "round {round}: acceptance {accepted:?} and revocation {revoked} left {outcome} with {friends} friends"
                ),
            }
        }
    }

    fn test_schedule(id: &str) -> StoredSchedule {
        StoredSchedule {
            schedule_id: id.to_string(),
            room_id: "room".to_string(),
            media_id: "media-1".to_string(),
            scheduled_start_utc_ms: 20_000,
            planned_preload_utc_ms: 10_000,
            guest_device_id: "guest".to_string(),
            status: "Planned".to_string(),
            created_at_ms: 1,
        }
    }

    fn test_watchlist_entry(
        id: &str,
        title: &str,
        updated_at_ms: i64,
    ) -> crate::watchlist::WatchlistEntry {
        crate::watchlist::WatchlistEntry {
            entry_id: id.to_string(),
            title: title.to_string(),
            year: Some(2021),
            tmdb_id: None,
            poster_path: None,
            source_kind: "localFile".to_string(),
            media_id: None,
            priority: 1,
            watched: false,
            added_by_device_id: "device-a".to_string(),
            added_by_name: "Ada".to_string(),
            created_at_ms: 1_000,
            updated_at_ms,
            updated_by_device_id: "device-a".to_string(),
            deleted: false,
        }
    }

    #[test]
    fn edit_schedule_never_reports_success_on_a_tombstone() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        db.insert_schedule(&test_schedule("s-del")).expect("insert");
        assert_eq!(db.delete_schedule("s-del").expect("delete"), 1);
        assert_eq!(
            db.schedule_status("s-del").expect("status").as_deref(),
            Some("Deleted")
        );
        assert_eq!(
            db.edit_schedule("s-del", "media-2", 1, 2)
                .expect("edit returns rows"),
            0,
            "an edit racing a delete must change no row"
        );
        assert_eq!(
            db.schedule_status("s-del").expect("status").as_deref(),
            Some("Deleted")
        );
    }

    #[test]
    fn failed_schedule_edit_commit_returns_error_and_preserves_the_row() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        db.insert_schedule(&test_schedule("s-fail"))
            .expect("insert");
        db.execute_sql_for_test(
            "CREATE TRIGGER fail_schedule_update BEFORE UPDATE ON schedules
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .expect("trigger");
        let result = db.edit_schedule("s-fail", "media-2", 555, 999);
        assert!(
            result.is_err(),
            "a failed durable commit must not be acknowledged"
        );
        let rows = db.list_schedules().expect("list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].media_id, "media-1");
        assert_eq!(rows[0].scheduled_start_utc_ms, 20_000);
    }

    #[test]
    fn failed_watchlist_commit_returns_error_and_keeps_the_durable_row() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        db.upsert_watchlist_entry(&test_watchlist_entry("w-fail", "Dune", 1_000))
            .expect("insert");
        db.execute_sql_for_test(
            "CREATE TRIGGER fail_watchlist_update BEFORE UPDATE ON watchlist_entries
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .expect("trigger");
        let result = db.upsert_watchlist_entry(&test_watchlist_entry("w-fail", "Changed", 2_000));
        assert!(
            result.is_err(),
            "a failed durable commit must not be acknowledged"
        );
        let rows = db.list_watchlist_entries().expect("list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Dune");
    }

    #[test]
    fn stale_offline_watchlist_copy_cannot_resurrect_a_deleted_entry() {
        let db = MoviePartyDb::open_in_memory().expect("open");
        db.upsert_watchlist_entry(&test_watchlist_entry("w-del", "Alien", 1_000))
            .expect("insert");
        let mut removed = test_watchlist_entry("w-del", "Alien", 2_000);
        removed.deleted = true;
        db.upsert_watchlist_entry(&removed).expect("tombstone");
        assert!(
            db.list_watchlist_entries()
                .expect("list")
                .iter()
                .find(|entry| entry.entry_id == "w-del")
                .expect("tombstone visible")
                .deleted
        );
        // A peer still holding the older live copy pushes it again: the
        // tombstone must remain.
        db.upsert_watchlist_entry(&test_watchlist_entry("w-del", "Alien", 1_500))
            .expect("stale upsert is accepted but ignored");
        let after_stale = db.list_watchlist_entries().expect("list");
        let row = after_stale
            .iter()
            .find(|entry| entry.entry_id == "w-del")
            .expect("row");
        assert!(
            row.deleted,
            "stale offline state must not resurrect a deletion"
        );
        // A genuinely newer restore is allowed.
        db.upsert_watchlist_entry(&test_watchlist_entry("w-del", "Alien", 3_000))
            .expect("newer restore");
        let after_restore = db.list_watchlist_entries().expect("list");
        let row = after_restore
            .iter()
            .find(|entry| entry.entry_id == "w-del")
            .expect("row");
        assert!(!row.deleted, "a newer restore wins by LWW");
    }
}
