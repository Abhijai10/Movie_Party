//! M41G: local durable Watchlist owns a single independent transaction lane.
//! Room/call/player state never waits with its lock held on SQLite or networking.
use super::guest_media_tx::RoomSource;
use super::*;
use std::collections::{BTreeSet, VecDeque};

const RECEIVE_PAGES: usize = 64;
const RETRY_COUNT: usize = 3;
const SYNC_PENDING: &str = "Watchlist saved locally; room synchronization is not confirmed.";
const SYNC_REFUSED: &str = "Watchlist sync could not be saved. Existing rows were retained.";

#[derive(Default)]
pub(super) struct WatchlistOutbox {
    running: bool,
    pending: Option<Outgoing>,
    read_running: bool,
    read_owner: Option<RoomSource>,
}
struct Outgoing {
    owner: RoomSource,
    entries: Vec<WatchlistEntry>,
}
#[derive(Default)]
pub(super) struct WatchlistInbox {
    running: bool,
    pages: VecDeque<(RoomSource, Vec<WatchlistEntry>)>,
    repair: Option<RoomSource>,
}

fn local_error(e: crate::storage::StorageError) -> String {
    match e {
        crate::storage::StorageError::Watchlist(error) => error.to_string(),
        other => storage_failure_message("the watchlist could not be saved or loaded", &other),
    }
}

fn live(entries: Vec<WatchlistEntry>) -> Vec<WatchlistEntry> {
    entries.into_iter().filter(|e| !e.deleted).collect()
}

impl AppRuntime {
    fn watchlist_db(&self) -> Result<Arc<crate::storage::sqlite::MoviePartyDb>, String> {
        self.lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_owned())
    }

    pub fn list_watchlist(&self) -> Result<Vec<WatchlistEntry>, String> {
        self.watchlist_db()?
            .list_watchlist_entries_checked()
            .map(live)
            .map_err(local_error)
    }

    /// Only the native owned file dialog calls this; a webview cannot
    /// manufacture an arbitrary local file path to read or persist.
    pub fn register_watchlist_file_choice(
        &self,
        path: std::path::PathBuf,
    ) -> Result<crate::watchlist::FileChoice, String> {
        let path = std::fs::canonicalize(path).map_err(|_| "Movie file is unavailable.")?;
        let basename = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Invalid movie filename.")?
            .to_owned();
        let stamp = crate::watchlist::local_file_stamp(&path)
            .ok_or("Movie file changed or is unavailable.")?;
        let token = Uuid::now_v7().to_string();
        let choice = crate::watchlist::FileSelection {
            token: token.clone(),
            basename: basename.clone(),
            path,
            stamp,
            at: Instant::now(),
        };
        *self
            .inner
            .watchlist_file_choice
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(choice);
        Ok(crate::watchlist::FileChoice {
            choice_id: token,
            basename,
        })
    }

    pub fn add_watchlist_entry(
        &self,
        input: WatchlistInput,
    ) -> Result<Vec<WatchlistEntry>, String> {
        self.add_watchlist_entry_with_choice(input, None)
    }

    pub fn add_watchlist_entry_with_choice(
        &self,
        input: WatchlistInput,
        choice: Option<String>,
    ) -> Result<Vec<WatchlistEntry>, String> {
        let _gate = self
            .inner
            .watchlist_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let chosen = if let Some(token) = choice.as_ref() {
            let selected = self
                .inner
                .watchlist_file_choice
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .filter(|file| {
                    &file.token == token
                        && file.at.elapsed() < Duration::from_secs(1800)
                        && input.source_kind == "localFile"
                        && input.media_id.as_deref() == Some(file.basename.as_str())
                })
                .ok_or("MP-WATCH-011 Choose the movie file again.")?;
            if crate::watchlist::local_file_stamp(&selected.path).as_ref() != Some(&selected.stamp)
            {
                return Err("MP-WATCH-011 The movie file changed. Choose it again.".into());
            }
            Some(selected)
        } else {
            None
        };
        let identity = self.inner.identity();
        let display_name = self.lock().local_participant.display_name.clone();
        let db = self.watchlist_db()?;
        let entries = db
            .change_watchlist_entries_with_file(
                |rows| {
                    let entry = match crate::watchlist::find_duplicate(rows, &input) {
                        Some(row) => row.clone(),
                        None => {
                            if rows.iter().filter(|row| !row.deleted).count()
                                >= crate::watchlist::MAX_WATCHLIST_ENTRIES
                            {
                                return Err(crate::watchlist::WatchlistError::TooManyEntries);
                            }
                            let entry = crate::watchlist::new_entry(
                                input,
                                &identity.device_id,
                                &display_name,
                                wall_now_ms(),
                                rows,
                            )?;
                            rows.push(entry.clone());
                            entry
                        }
                    };
                    Ok(chosen.map(|file| crate::watchlist::LocalAssociation {
                        entry_id: entry.entry_id.clone(),
                        metadata: crate::watchlist::association_key(&entry),
                        basename: file.basename,
                        path: file.path,
                        stamp: file.stamp,
                    }))
                },
                || true,
            )
            .map_err(local_error)?;
        if let Some(token) = choice {
            let mut stored = self
                .inner
                .watchlist_file_choice
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if stored.as_ref().is_some_and(|file| file.token == token) {
                stored.take();
            }
        }
        self.commit_watchlist_projection(&entries);
        let origin = RoomSource::capture(&self.lock());
        self.publish_watchlist_owned(&origin, &entries);
        Ok(live(entries))
    }

    /// Private local reference only, never a peer-proposed basename or path.
    /// A changed title/year/TMDB identity or replaced/missing file requires
    /// a fresh explicit pick before scheduling.
    pub fn resolve_watchlist_file(&self, entry_id: &str) -> Result<Option<String>, String> {
        let _gate = self
            .inner
            .watchlist_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db = self.watchlist_db()?;
        let rows = db.list_watchlist_entries_checked().map_err(local_error)?;
        let Some(row) = rows.iter().find(|e| e.entry_id == entry_id && !e.deleted) else {
            return Ok(None);
        };
        let Some(file) = db.watchlist_local_file(entry_id).map_err(local_error)? else {
            return Ok(None);
        };
        if file.metadata != crate::watchlist::association_key(row)
            || crate::watchlist::local_file_stamp(&file.path).as_ref() != Some(&file.stamp)
        {
            return Ok(None);
        }
        Ok(file.path.to_str().map(str::to_owned))
    }

    pub fn set_watchlist_priority(
        &self,
        entry_id: &str,
        priority: u32,
    ) -> Result<Vec<WatchlistEntry>, String> {
        self.mutate_watchlist_entry(entry_id, |entry| entry.priority = priority)
    }

    pub fn move_watchlist_entry(
        &self,
        entry_id: &str,
        delta: i32,
    ) -> Result<Vec<WatchlistEntry>, String> {
        let identity = self.inner.identity();
        self.change_watchlist(|rows| {
            crate::watchlist::reorder(rows, entry_id, delta, &identity.device_id, wall_now_ms())
        })
    }

    pub fn move_watchlist_proposed_entry(
        &self,
        scope: &crate::watchlist::VisibleWatchlistMove,
    ) -> Result<Vec<WatchlistEntry>, String> {
        let identity = self.inner.identity();
        self.change_watchlist(|rows| {
            crate::watchlist::reorder_visible_proposal(rows, scope, &identity.device_id, wall_now_ms())
        })
    }

    pub fn set_watchlist_watched(
        &self,
        entry_id: &str,
        watched: bool,
    ) -> Result<Vec<WatchlistEntry>, String> {
        self.mutate_watchlist_entry(entry_id, |entry| entry.watched = watched)
    }

    pub fn remove_watchlist_entry(&self, entry_id: &str) -> Result<Vec<WatchlistEntry>, String> {
        self.mutate_watchlist_entry(entry_id, |entry| entry.deleted = true)
    }

    fn mutate_watchlist_entry(
        &self,
        entry_id: &str,
        mutate: impl FnOnce(&mut WatchlistEntry),
    ) -> Result<Vec<WatchlistEntry>, String> {
        let identity = self.inner.identity();
        self.change_watchlist(|rows| {
            let entry = rows
                .iter_mut()
                .find(|entry| entry.entry_id == entry_id && !entry.deleted)
                .ok_or(crate::watchlist::WatchlistError::UnknownEntry)?;
            mutate(entry);
            crate::watchlist::touch(entry, &identity.device_id, wall_now_ms());
            Ok(())
        })
    }

    fn change_watchlist(
        &self,
        change: impl FnOnce(&mut Vec<WatchlistEntry>) -> Result<(), crate::watchlist::WatchlistError>,
    ) -> Result<Vec<WatchlistEntry>, String> {
        let _gate = self
            .inner
            .watchlist_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db = self.watchlist_db()?;
        let entries = db
            .change_watchlist_entries(change, || true)
            .map_err(local_error)?;
        // Owner's local data is global. A committed local edit may sync to
        // the currently authenticated room, never to an obsolete transport.
        self.commit_watchlist_projection(&entries);
        let origin = RoomSource::capture(&self.lock());
        self.publish_watchlist_owned(&origin, &entries);
        Ok(live(entries))
    }

    pub fn merge_peer_watchlist(
        &self,
        incoming: Vec<WatchlistEntry>,
    ) -> Result<Vec<WatchlistEntry>, String> {
        let _gate = self
            .inner
            .watchlist_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entries = self
            .watchlist_db()?
            .merge_watchlist_entries(&incoming)
            .map_err(local_error)?;
        self.commit_watchlist_projection(&entries);
        Ok(live(entries))
    }

    /// Called after a real durable transaction, not on a poll or failed write.
    /// Snapshot retains only active rows; the open desktop list fetches all
    /// durable live rows when the revision changes, including saved overflow.
    pub(super) fn commit_watchlist_projection(&self, entries: &[WatchlistEntry]) {
        let digest: [u8; 32] =
            Sha256::digest(serde_json::to_vec(entries).unwrap_or_default()).into();
        let snapshot = {
            let mut state = self.lock();
            if state.watchlist_digest == digest {
                return;
            }
            state.watchlist_digest = digest;
            state.watchlist_revision = state.watchlist_revision.wrapping_add(1);
            state.watchlist = entries
                .iter()
                .filter(|e| !e.deleted)
                .take(crate::watchlist::MAX_WATCHLIST_ENTRIES)
                .cloned()
                .collect();
            snapshot_from_state(&state)
        };
        self.inner.emit(snapshot);
    }

    fn watchlist_notice(&self, owner: &RoomSource, notice: Option<&str>) {
        let snapshot = {
            let mut state = self.lock();
            if !owner.owns(&state) || state.watchlist_sync_notice.as_deref() == notice {
                return;
            }
            state.watchlist_sync_notice = notice.map(str::to_owned);
            snapshot_from_state(&state)
        };
        self.inner.emit(snapshot);
    }

    /// Current host canonical fanout only. Build and validate all pages before
    /// state lock; no cross-room fanout when a transaction outlives its seat.
    fn publish_watchlist_owned(&self, owner: &RoomSource, entries: &[WatchlistEntry]) {
        let target = {
            let state = self.lock();
            if !owner.owns(&state) || state.credentials.is_none() {
                return;
            }
            if Self::is_host_role(&state) {
                Some((
                    state.credentials.as_ref().unwrap().room_id.clone(),
                    state.local_participant.id.clone(),
                ))
            } else {
                None
            }
        };
        if let Some((room, sender)) = target {
            match quic::watchlist_event_pages(&room, &sender, entries) {
                Ok(pages) => {
                    let mut state = self.lock();
                    if !owner.owns(&state) || !Self::is_host_role(&state) {
                        return;
                    }
                    for entries in pages {
                        Self::send_host_event(
                            &mut state,
                            QuicServerEvent::WatchlistSync { entries },
                        );
                    }
                    drop(state);
                    self.watchlist_notice(owner, None);
                }
                Err(_) => self.watchlist_notice(owner, Some(SYNC_PENDING)),
            }
        } else if owner.client.is_some() {
            self.queue_watchlist_outgoing(owner.clone(), entries.to_vec());
        }
    }

    pub fn sync_watchlist_with_peer(&self) -> AppSnapshot {
        self.push_local_watchlist_to_host();
        self.snapshot()
    }

    pub fn push_local_watchlist_to_host(&self) {
        let owner = RoomSource::capture(&self.lock());
        self.push_watchlist_owned(owner);
    }

    pub(super) fn push_watchlist_owned(&self, owner: RoomSource) {
        let start = {
            let mut slot = self
                .inner
                .watchlist_outbox
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            slot.read_owner = Some(owner);
            if slot.read_running {
                false
            } else {
                slot.read_running = true;
                true
            }
        };
        if !start {
            return;
        }
        let runtime = self.clone();
        // One coalesced read job with one successor, no unbounded spawn when
        // reconnect, periodic reconciliation and a missed page coincide.
        tauri::async_runtime::spawn_blocking(move || loop {
            let owner = {
                let mut slot = runtime
                    .inner
                    .watchlist_outbox
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                match slot.read_owner.take() {
                    Some(owner) => owner,
                    None => {
                        slot.read_running = false;
                        break;
                    }
                }
            };
            let _gate = runtime
                .inner
                .watchlist_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !owner.owns(&runtime.lock()) {
                continue;
            }
            match runtime
                .watchlist_db()
                .and_then(|db| db.list_watchlist_entries_checked().map_err(local_error))
            {
                Ok(entries) => {
                    runtime.commit_watchlist_projection(&entries);
                    runtime.publish_watchlist_owned(&owner, &entries);
                }
                Err(_) => runtime.watchlist_notice(&owner, Some(SYNC_REFUSED)),
            }
        });
    }

    fn queue_watchlist_outgoing(&self, owner: RoomSource, entries: Vec<WatchlistEntry>) {
        let start = {
            let mut slot = self
                .inner
                .watchlist_outbox
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            // Every successor is the exact full current durable union, not a
            // partial delta. A replaced unsent job is therefore represented.
            slot.pending = Some(Outgoing { owner, entries });
            if slot.running {
                false
            } else {
                slot.running = true;
                true
            }
        };
        if !start {
            return;
        }
        let runtime = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                let next = {
                    let mut slot = runtime
                        .inner
                        .watchlist_outbox
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    match slot.pending.take() {
                        Some(next) => next,
                        None => {
                            slot.running = false;
                            break;
                        }
                    }
                };
                let Some(client) = next.owner.client.as_ref() else {
                    continue;
                };
                if !next.owner.owns(&runtime.lock()) {
                    continue;
                }
                // Empty pull is compatible with old peers and gives a fresh
                // authoritative snapshot on join, reconnect and reconciliation.
                let Ok(mut pages) = client.watchlist_pages(&next.entries) else {
                    runtime.watchlist_notice(&next.owner, Some(SYNC_PENDING));
                    continue;
                };
                pages.insert(0, vec![]);
                let deadline = Instant::now() + Duration::from_secs(120);
                let mut complete = true;
                'pages: for page in pages {
                    let mut acknowledged = false;
                    for attempt in 0..RETRY_COUNT {
                        if !next.owner.owns(&runtime.lock()) || Instant::now() >= deadline {
                            complete = false;
                            break 'pages;
                        }
                        if runtime
                            .inner
                            .watchlist_outbox
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .pending
                            .is_some()
                        {
                            complete = false;
                            break 'pages;
                        }
                        let reply = tokio::time::timeout(
                            Duration::from_secs(10)
                                .min(deadline.saturating_duration_since(Instant::now())),
                            client.send_watchlist_sync(page.clone()),
                        )
                        .await;
                        if matches!(
                            reply,
                            Ok(Ok(quic::ServerResponse::WatchlistAck {
                                accepted: true,
                                committed: true
                            }))
                        ) {
                            acknowledged = true;
                            break;
                        }
                        if matches!(
                            reply,
                            Ok(Ok(quic::ServerResponse::WatchlistAck {
                                accepted: true,
                                committed: false
                            }))
                        ) {
                            // Legacy host admitted its queue, not durable proof.
                            // Do not repeatedly resend successful legacy pages.
                            complete = false;
                            acknowledged = true;
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(120 * (attempt as u64 + 1))).await;
                    }
                    if !acknowledged {
                        complete = false;
                        break;
                    }
                    // A brief bounded yield between large pages keeps video
                    // and call/control streams interactive.
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                if runtime
                    .inner
                    .watchlist_outbox
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending
                    .is_none()
                {
                    runtime.watchlist_notice(
                        &next.owner,
                        if complete { None } else { Some(SYNC_PENDING) },
                    );
                }
            }
        });
    }

    /// A real authenticated host admission. The scoped event callback calls
    /// this independently of the general room-event gate. Recheck the exact
    /// seat after waiting for the transaction lane and immediately before
    /// commit. No durable acknowledgement or peer fanout on failure.
    pub(super) fn apply_host_watchlist(
        &self,
        generation: u64,
        device: &str,
        seat: u64,
        incoming: &[WatchlistEntry],
        result: &std::sync::atomic::AtomicBool,
    ) {
        let _gate = self
            .inner
            .watchlist_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let owns = || {
            let state = self.lock();
            room_lifecycle::owns_generation(&state, generation)
                && Self::is_host_role(&state)
                && state
                    .member_control
                    .as_ref()
                    .is_some_and(|m| m.owns_seat(device, seat))
        };
        if !owns() {
            return;
        }
        let origin = RoomSource::capture(&self.lock());
        let merged = self.watchlist_db().and_then(|db| {
            db.merge_watchlist_entries_owned(incoming, owns)
                .map_err(local_error)
        });
        match merged {
            Ok(entries) => {
                self.commit_watchlist_projection(&entries);
                if !owns() {
                    return;
                }
                // Pull asks for full list. Other pages publish only canonical
                // winners for affected rows, including a stale sender's tombstone.
                let affected: BTreeSet<_> = incoming.iter().map(|e| e.entry_id.as_str()).collect();
                let winners: Vec<_> = if incoming.is_empty() {
                    entries
                } else {
                    entries
                        .into_iter()
                        .filter(|row| affected.contains(row.entry_id.as_str()))
                        .collect()
                };
                self.publish_watchlist_owned(&origin, &winners);
                result.store(true, Ordering::Release);
            }
            Err(_) => self.watchlist_notice(&origin, Some(SYNC_REFUSED)),
        }
    }

    /// Independent bounded receive queue. The network listener returns
    /// immediately; no slow SQLite work can stall playback/call events.
    pub(super) fn enqueue_watchlist_from_host(
        &self,
        owner: RoomSource,
        entries: Vec<WatchlistEntry>,
    ) {
        let start = {
            let mut inbox = self
                .inner
                .watchlist_inbox
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if inbox.pages.len() >= RECEIVE_PAGES {
                inbox.repair = Some(owner.clone());
                drop(inbox);
                self.watchlist_notice(&owner, Some(SYNC_PENDING));
                return;
            }
            inbox.pages.push_back((owner, entries));
            if inbox.running {
                false
            } else {
                inbox.running = true;
                true
            }
        };
        if !start {
            return;
        }
        let runtime = self.clone();
        tauri::async_runtime::spawn_blocking(move || loop {
            let next = {
                let mut inbox = runtime
                    .inner
                    .watchlist_inbox
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                match inbox.pages.pop_front() {
                    Some(page) => Ok(page),
                    None => {
                        inbox.running = false;
                        Err(inbox.repair.take())
                    }
                }
            };
            let (owner, entries) = match next {
                Ok(page) => page,
                Err(repair) => {
                    if let Some(owner) = repair {
                        runtime.push_watchlist_owned(owner);
                    }
                    break;
                }
            };
            let _gate = runtime
                .inner
                .watchlist_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !owner.owns(&runtime.lock()) {
                continue;
            }
            match runtime.watchlist_db().and_then(|db| {
                db.merge_watchlist_entries_owned(&entries, || owner.owns(&runtime.lock()))
                    .map_err(local_error)
            }) {
                Ok(entries) => runtime.commit_watchlist_projection(&entries),
                Err(_) => runtime.watchlist_notice(&owner, Some(SYNC_REFUSED)),
            }
        });
    }
}
