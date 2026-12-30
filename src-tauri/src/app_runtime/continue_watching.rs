//! Continue watching together (M9B).
//!
//! Records an interrupted party locally so the same movie and position can be
//! offered again. Nothing here talks to a server: the record lives in the
//! local SQLite database and never leaves the device unless the UI records a
//! session the user explicitly chose to keep.

use std::sync::Arc;

use super::*;
use crate::continue_watching::{
    self, ContinueCandidate, RecordInput, ResumeView, MAX_RECORDED_SESSIONS,
};
use crate::storage::sqlite::MoviePartyDb;

/// A stable key per movie, so watching the same film twice updates one row
/// instead of piling up entries. Media ids are per-device; titles are not.
fn continue_session_id(input: &RecordInput) -> String {
    if matches!(
        input.source_kind.as_str(),
        "provider" | "companion" | "youtube"
    ) {
        if let Some(identity) = input
            .source_url
            .as_deref()
            .and_then(continue_watching::provider_source)
        {
            return format!("provider:{}", identity.allowed_url);
        }
    }
    if matches!(input.source_kind.as_str(), "website" | "link") {
        if let Some(source) = input
            .source_url
            .as_deref()
            .and_then(continue_watching::website_source)
        {
            return format!("website:{source}");
        }
    }
    match input.media_id.as_deref().map(str::trim) {
        Some(media_id) if !media_id.is_empty() => format!("media:{media_id}"),
        _ => {
            let title: String = input
                .media_title
                .trim()
                .to_lowercase()
                .chars()
                .take(120)
                .collect();
            format!("title:{title}")
        }
    }
}

fn media_file_present(media_id: &str) -> bool {
    !media_id.trim().is_empty() && std::path::Path::new(media_id).is_file()
}

/// A current-room, exact decoder/source observation. This is not the
/// projected room clock and cannot be changed by an uncommitted seek or a
/// ReadyCheck preview. Back preserves the same source instead of dropping
/// real watched progress; replacing the room, movie or decoder cannot claim it.
pub(super) struct NativeWatchObservation {
    room_generation: u64,
    source: String,
    player: std::sync::Weak<Mutex<dyn LocalPlayer + Send + Sync>>,
    position_ms: u64,
    duration_ms: u64,
}
impl NativeWatchObservation {
    fn matches(&self, s: &AppRuntimeState) -> bool {
        self.room_generation == s.session_generation
            && AppRuntime::ballot_source(s).as_deref() == Some(self.source.as_str())
            && s.player
                .as_ref()
                .is_some_and(|p| self.player.ptr_eq(&Arc::downgrade(p)))
    }
}

pub(super) struct ProviderWatchObservation {
    generation: u64,
    source: String,
    position_ms: u64,
    duration_ms: u64,
}
type HistoryPlayer = std::sync::Weak<Mutex<dyn LocalPlayer + Send + Sync>>;
/// Local in-flight history authority. The registry holds weak entries so
/// dismissing one record need not invalidate pending writes for every movie.
#[derive(Default)]
pub(super) struct HistoryPermits {
    records: HashMap<(usize, String), std::sync::Weak<HistoryRecordFence>>,
}

#[derive(Default)]
struct HistoryRecordFence {
    revoked: AtomicBool,
    next_sequence: AtomicU64,
    completed_through: AtomicU64,
}

pub(super) struct HistoryPermit {
    clear_epoch: u64,
    sequence: u64,
    fence: Arc<HistoryRecordFence>,
}

impl HistoryPermits {
    fn issue(
        &mut self,
        db: &Arc<MoviePartyDb>,
        id: &str,
        clear_epoch: u64,
    ) -> Option<HistoryPermit> {
        self.records.retain(|_, weak| weak.strong_count() != 0);
        let key = (Arc::as_ptr(db) as usize, id.to_owned());
        let fence = if let Some(existing) = self.records.get(&key).and_then(|weak| weak.upgrade()) {
            existing
        } else {
            let new = Arc::new(HistoryRecordFence::default());
            self.records.insert(key, Arc::downgrade(&new));
            new
        };
        let sequence = fence
            .next_sequence
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .ok()?
            + 1;
        Some(HistoryPermit {
            clear_epoch,
            sequence,
            fence,
        })
    }

    fn revoke(&mut self, db: &Arc<MoviePartyDb>, id: &str) {
        let key = (Arc::as_ptr(db) as usize, id.to_owned());
        if let Some(fence) = self.records.remove(&key).and_then(|weak| weak.upgrade()) {
            fence.revoked.store(true, Ordering::Release);
        }
        self.records.retain(|_, weak| weak.strong_count() != 0);
    }
}

impl HistoryPermit {
    fn active(&self, clear_epoch: u64) -> bool {
        self.clear_epoch == clear_epoch && !self.fence.revoked.load(Ordering::Acquire)
    }

    fn allows_save(&self, clear_epoch: u64) -> bool {
        self.active(clear_epoch)
            && self.sequence > self.fence.completed_through.load(Ordering::Acquire)
    }

    fn confirm_completion(&self) {
        self.fence
            .completed_through
            .fetch_max(self.sequence, Ordering::AcqRel);
    }
}

/// The exact local row captured before room retirement. Its permit survives
/// the room's lifetime, but not an explicit same-record dismissal or clear.
pub(super) struct RetirementHistoryWrite {
    db: Arc<MoviePartyDb>,
    candidate: ContinueCandidate,
    permit: HistoryPermit,
}

#[derive(Default)]
pub(super) struct HistoryQueue {
    running: bool,
    writes: std::collections::VecDeque<(u64, Option<HistoryPlayer>, WatchCheckpointWrite)>,
}
/// A small crash-recovery checkpoint for the last proven committed native
/// frame. It is never a pending seek, guessed clock, or restored command.
pub(super) struct NativeWatchCheckpoint {
    source: String,
    session_id: String,
    position_ms: u64,
    updated_at_ms: i64,
    at: Instant,
}

pub(super) enum WatchCheckpointWrite {
    Save {
        permit: HistoryPermit,
        source: String,
        db: Arc<MoviePartyDb>,
        candidate: ContinueCandidate,
    },
    Completed {
        permit: HistoryPermit,
        db: Arc<MoviePartyDb>,
        id: String,
        updated_at_ms: i64,
    },
}

/// Reduce the exact observed state of an interrupted party to the record we keep.
fn interrupted_candidate(
    state: &AppRuntimeState,
    now_ms: i64,
    position_ms: u64,
    duration_ms: Option<u64>,
) -> Option<ContinueCandidate> {
    if position_ms == 0 {
        return None;
    }
    let participants: Vec<String> = {
        let mut names = vec![state.local_participant.display_name.clone()];
        names.extend(state.peers.iter().map(|peer| peer.display_name.clone()));
        names
    };
    // A local rendition is disposable; Continue Watching names the actual
    // original selected by the host, never an encoder's temporary output.
    let original = state.quality_owner.original.as_ref();
    let (media_id, media_title, source_kind, source_url) =
        match original.map(|o| &o.manifest).or(state.media.as_ref()) {
            Some(manifest) => (
                Some(manifest.media_id.clone()),
                manifest.filename.clone(),
                "localFile".to_string(),
                original
                    .map(|o| o.path.to_string_lossy().into_owned())
                    .or_else(|| state.local_media_path.clone()),
            ),
            None if state.direct_video.is_some() => {
                let media = state.direct_video.as_ref()?.view(false);
                (
                    Some(media.media_id),
                    media.title.chars().take(120).collect(),
                    "directVideo".into(),
                    None,
                )
            }
            None if state.provider.mode == "PROVIDER_SYNC" => {
                let selection = AppRuntime::selected_provider(state)?;
                (
                    None,
                    selection.title,
                    if selection.provider == "youtube" {
                        "youtube"
                    } else {
                        "provider"
                    }
                    .to_string(),
                    Some(selection.canonical_url),
                )
            }
            None => {
                let url = state.provider.url.clone()?;
                let title = continue_watching::website_source(&url)
                    .and_then(|safe| url::Url::parse(&safe).ok())
                    .and_then(|safe| safe.host_str().map(|host| format!("Website · {host}")))
                    .unwrap_or_else(|| "Website playback".into());
                (None, title, "website".to_string(), Some(url))
            }
        };
    let input = RecordInput {
        media_id,
        media_title,
        source_kind,
        source_url,
        position_ms,
        duration_ms,
        participants,
        room_id: state
            .credentials
            .as_ref()
            .map(|credentials| credentials.room_id.clone()),
    };
    let candidate = continue_watching::new_candidate(
        ContinueCandidate {
            session_id: continue_session_id(&input),
            media_id: input.media_id,
            media_title: input.media_title,
            source_kind: input.source_kind,
            source_label: input.source_url,
            position_ms: input.position_ms,
            duration_ms: input.duration_ms,
            participants: input.participants,
            updated_at_ms: now_ms,
            room_id: input.room_id,
        },
        now_ms,
    )
    .ok()?;
    Some(candidate)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderResume {
    pub session_id: String,
    pub provider_id: String,
    pub url: String,
    pub title: String,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
}

impl AppRuntime {
    pub(super) fn direct_resume_candidate(&self, id: &str) -> Result<(String, u64, u64), String> {
        let entry = self
            .continue_watching_db()?
            .list_continue_watching()
            .map_err(|_| "Could not read the saved video.")?
            .into_iter()
            .find(|entry| entry.session_id == id && entry.source_kind == "directVideo")
            .ok_or("This video is no longer saved.")?;
        if !continue_watching::resume_decision(&entry, |_| false).can_resume {
            return Err("The saved video or its position could not be verified.".into());
        }
        entry
            .media_id
            .zip(entry.duration_ms)
            .map(|(media, duration)| (media, duration, entry.position_ms))
            .ok_or_else(|| "The saved video has no matching timeline.".into())
    }

    pub(super) fn local_resume_candidate(
        &self,
        id: &str,
    ) -> Result<(String, Option<String>, u64), String> {
        let entry = self
            .continue_watching_db()?
            .list_continue_watching()
            .map_err(|_| "Could not read the saved local video.")?
            .into_iter()
            .find(|entry| entry.session_id == id && entry.source_kind == "localFile")
            .ok_or("This local video is no longer saved.")?;
        if !continue_watching::resume_decision(&entry, media_file_present).can_resume {
            return Err("The saved movie file is no longer available on this device.".into());
        }
        let path = continue_watching::local_resume_path(&entry)
            .ok_or("Choose the original video file again.")?
            .to_owned();
        let identity = entry
            .media_id
            .filter(|id| !std::path::Path::new(id).is_absolute());
        Ok((path, identity, entry.position_ms))
    }

    pub fn provider_resume_candidate(&self, session_id: &str) -> Result<ProviderResume, String> {
        let db = self.continue_watching_db()?;
        let entries = db
            .list_continue_watching()
            .map_err(|_| "Could not read the saved session.")?;
        let candidate = entries
            .into_iter()
            .find(|entry| {
                entry.session_id == session_id
                    && matches!(
                        entry.source_kind.as_str(),
                        "provider" | "companion" | "youtube"
                    )
            })
            .ok_or("This streaming session is no longer saved.")?;
        if !continue_watching::resume_decision(&candidate, |_| false).can_resume {
            return Err("The saved streaming title or episode could not be verified.".into());
        }
        let identity = continue_watching::saved_provider_identity(&candidate)
            .ok_or("This session has no recognized provider title.")?;
        Ok(ProviderResume {
            session_id: candidate.session_id,
            provider_id: identity.provider_id,
            url: identity.allowed_url,
            title: candidate.media_title,
            position_ms: candidate.position_ms,
            duration_ms: candidate.duration_ms,
        })
    }

    pub(super) fn require_resume_identity(
        &self,
        tab: &crate::providers::content::ContentTab,
        resume: Option<&ProviderResume>,
    ) -> Result<(), String> {
        let Some(saved) = resume else {
            return Ok(());
        };
        let exactly = tab.identity.as_ref().is_some_and(|actual| {
            continue_watching::provider_source(&saved.url).is_some_and(|expected| {
                actual.provider_id == expected.provider_id
                    && actual.content_id == expected.content_id
                    && actual.episode_id == expected.episode_id
            })
        });
        let seekable = tab.player.as_ref().is_some_and(|player| {
            player.duration_ms > saved.position_ms
                && !player.ended
                && saved.duration_ms.is_none_or(|duration| {
                    duration > 0 && player.duration_ms.abs_diff(duration) <= 1500
                })
        });
        if !exactly {
            return Err(
                "That is not the saved title or episode. Open the exact saved video.".into(),
            );
        }
        if !seekable {
            return Err("The saved position is not available in this version of the video.".into());
        }
        Ok(())
    }

    fn continue_watching_db(&self) -> Result<Arc<MoviePartyDb>, String> {
        let state = self.lock();
        state
            .db
            .clone()
            .ok_or_else(|| "local storage is not available".to_string())
    }

    /// Persist an interrupted party and return the refreshed list.
    ///
    /// The source URL is sanitized by the module: credential-bearing URLs are
    /// stored without a label so they are never offered for automatic reopen.
    pub fn record_continue_watching(&self, input: RecordInput) -> Result<Vec<ResumeView>, String> {
        let _gate = self
            .inner
            .history_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db = self.continue_watching_db()?;
        let now_ms = wall_now_ms();
        let candidate = continue_watching::new_candidate(
            ContinueCandidate {
                session_id: continue_session_id(&input),
                media_id: input.media_id,
                media_title: input.media_title,
                source_kind: input.source_kind,
                source_label: input.source_url,
                position_ms: input.position_ms,
                duration_ms: input.duration_ms,
                participants: input.participants,
                updated_at_ms: now_ms,
                room_id: input.room_id,
            },
            now_ms,
        )
        .map_err(|error| error.to_string())?;
        db.upsert_continue_watching(&candidate)
            .map_err(|error| format!("continue watching could not be saved: {error}"))?;
        db.prune_continue_watching(MAX_RECORDED_SESSIONS)
            .map_err(|error| format!("continue watching could not be pruned: {error}"))?;
        self.refresh_continue_watching_in(&db)
    }

    /// Recompute the list, rechecking that each local file still exists.
    pub fn refresh_continue_watching(&self) -> Result<Vec<ResumeView>, String> {
        let _gate = self
            .inner
            .history_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db = self.continue_watching_db()?;
        self.refresh_continue_watching_in(&db)
    }

    fn refresh_continue_watching_in(&self, db: &MoviePartyDb) -> Result<Vec<ResumeView>, String> {
        let entries = db
            .list_continue_watching()
            .map_err(|error| format!("continue watching could not be read: {error}"))?;
        let views: Vec<ResumeView> = entries
            .into_iter()
            .map(|mut candidate| {
                let decision = continue_watching::resume_decision(&candidate, media_file_present);
                if candidate.source_kind == "localFile" {
                    // Native resume resolves this private path through its
                    // record id. No filesystem path is needed in the shelf.
                    candidate.source_label = None;
                    if candidate
                        .media_id
                        .as_ref()
                        .is_some_and(|id| std::path::Path::new(id).is_absolute())
                    {
                        candidate.media_id = None;
                    }
                } else if matches!(candidate.source_kind.as_str(), "provider" | "companion")
                    && continue_watching::saved_provider_identity(&candidate)
                        .is_some_and(|value| value.provider_id == "youtube")
                {
                    candidate.source_kind = "youtube".into();
                } else if candidate.source_kind == "link" {
                    candidate.source_kind = "website".into();
                }
                ResumeView {
                    candidate,
                    can_resume: decision.can_resume,
                    blocked: decision.blocked,
                }
            })
            .collect();
        self.lock().continue_watching = views.clone();
        Ok(views)
    }

    // Issued while state is held by the capture path. Dismissal takes the
    // history gate, then state, then the permit registry; persistence never
    // takes the registry before state or the history gate.
    fn history_write_permit(&self, db: &Arc<MoviePartyDb>, id: &str) -> Option<HistoryPermit> {
        let clear_epoch = self.inner.history_epoch.load(Ordering::Acquire);
        self.inner
            .history_permits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .issue(db, id, clear_epoch)
    }

    /// Forget one recorded session (the user removed it from the list).
    pub fn dismiss_continue_watching(&self, session_id: &str) -> Result<Vec<ResumeView>, String> {
        let _gate = self
            .inner
            .history_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db = self.continue_watching_db()?;
        db.delete_continue_watching(session_id)
            .map_err(|error| format!("continue watching could not be removed: {error}"))?;
        {
            let mut state = self.lock();
            // The DB captured by the dismiss action may outlive its former
            // runtime slot. Do not alter a newly attached store's checkpoint.
            if state
                .db
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &db))
            {
                let matching_checkpoint = state
                    .native_watch_checkpoint
                    .as_ref()
                    .is_some_and(|checkpoint| checkpoint.session_id == session_id);
                if matching_checkpoint
                    || self
                        .interrupted_session_record(&state)
                        .is_some_and(|(_, c)| c.session_id == session_id)
                {
                    state.dismissed_watch_scope =
                        Some((state.session_generation, session_id.to_owned()));
                }
                if matching_checkpoint {
                    state.native_watch_checkpoint = None;
                }
            }
            self.inner
                .history_permits
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .revoke(&db, session_id);
        }
        self.refresh_continue_watching_in(&db)
    }

    /// Delete every recorded session (the history-deletion control).
    pub fn clear_continue_watching(&self) -> Result<Vec<ResumeView>, String> {
        let _gate = self
            .inner
            .history_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db = self.continue_watching_db()?;
        db.clear_continue_watching()
            .map_err(|error| format!("continue watching could not be cleared: {error}"))?;
        let mut state = self.lock();
        if let Some((_, candidate)) = self.interrupted_session_record(&state) {
            state.dismissed_watch_scope = Some((state.session_generation, candidate.session_id));
        }
        self.inner.history_epoch.fetch_add(1, Ordering::AcqRel);
        state.native_watch_checkpoint = None;
        state.continue_watching.clear();
        Ok(Vec::new())
    }

    /// Called by the already owner- and commit-checked native decoder poll,
    /// not by an IPC position, tentative seek, or scheduled wall-clock event.
    pub(super) fn observe_native_watch(
        s: &mut AppRuntimeState,
        player: &Arc<Mutex<dyn LocalPlayer + Send + Sync>>,
        actual: &crate::media::player::PlayerSnapshot,
        frame_proven: bool,
    ) {
        if !s.native_preflight_required
            || Self::provider_browser_is_media(s)
            || s.committed_playback.is_none()
            || s.pending_operation_id.is_some()
            || !frame_proven
            || actual.error_message.is_some()
            || !s.player.as_ref().is_some_and(|p| Arc::ptr_eq(p, player))
        {
            return;
        }
        let Some(duration_ms) = actual.duration_ms.filter(|d| *d > 0) else {
            return;
        };
        if actual.position_ms == 0 || actual.position_ms >= duration_ms {
            return;
        }
        let playing = s.room_state == RoomState::Playing && actual.state == PlayerState::Playing;
        let confirmed_pause = s.room_state == RoomState::Paused
            && actual.state == PlayerState::Paused
            && s.native_watch_observation
                .as_ref()
                .is_some_and(|old| old.matches(s));
        if !playing && !confirmed_pause {
            return;
        }
        let Some(source) = Self::ballot_source(s) else {
            return;
        };
        s.native_watch_observation = Some(NativeWatchObservation {
            room_generation: s.session_generation,
            source,
            player: Arc::downgrade(player),
            position_ms: actual.position_ms,
            duration_ms,
        });
    }

    pub(super) fn watch_checkpoint(
        &self,
        s: &mut AppRuntimeState,
        ended: bool,
    ) -> Option<WatchCheckpointWrite> {
        let source = Self::ballot_source(s)?;
        if ended {
            let previous = s
                .native_watch_checkpoint
                .take()
                .filter(|p| p.source == source)?;
            let db = s.db.clone()?;
            let permit = self.history_write_permit(&db, &previous.session_id)?;
            permit.confirm_completion();
            return Some(WatchCheckpointWrite::Completed {
                permit,
                db,
                id: previous.session_id,
                updated_at_ms: previous.updated_at_ms,
            });
        }
        let position_ms = if Self::selected_provider(s).is_some() {
            s.provider_watch_observation
                .as_ref()
                .filter(|o| o.generation == s.session_generation && o.source == source)?
                .position_ms
        } else {
            s.native_watch_observation
                .as_ref()
                .filter(|o| o.matches(s))?
                .position_ms
        };
        if !matches!(s.room_state, RoomState::Playing | RoomState::Paused)
            || s.pending_operation_id.is_some()
            || s.shutting_down
        {
            return None;
        }
        let now = Instant::now();
        if s.native_watch_checkpoint.as_ref().is_some_and(|p| {
            p.source == source
                && (p.position_ms == position_ms
                    || now.saturating_duration_since(p.at) < Duration::from_secs(5))
        }) {
            return None;
        }
        let (db, candidate) = self.interrupted_session_record(s)?;
        let permit = self.history_write_permit(&db, &candidate.session_id)?;
        s.native_watch_checkpoint = Some(NativeWatchCheckpoint {
            source: source.clone(),
            session_id: candidate.session_id.clone(),
            position_ms,
            updated_at_ms: candidate.updated_at_ms,
            at: now,
        });
        Some(WatchCheckpointWrite::Save {
            permit,
            source,
            db,
            candidate,
        })
    }

    /// One bounded history writer independent of the playback and room event locks.
    pub(super) fn queue_history_write(
        &self,
        generation: u64,
        player: Option<HistoryPlayer>,
        write: WatchCheckpointWrite,
    ) {
        let start = {
            let mut queue = self
                .inner
                .history_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if matches!(&write, WatchCheckpointWrite::Save { .. }) {
                queue.writes.retain(|(g, _, w)| {
                    *g != generation || !matches!(w, WatchCheckpointWrite::Save { .. })
                });
            }
            if queue.writes.len() >= 8 {
                if let Some(index) = queue
                    .writes
                    .iter()
                    .position(|(_, _, w)| matches!(w, WatchCheckpointWrite::Save { .. }))
                {
                    queue.writes.remove(index);
                } else {
                    return;
                }
            }
            queue.writes.push_back((generation, player, write));
            if queue.running {
                false
            } else {
                queue.running = true;
                true
            }
        };
        if !start {
            return;
        }
        let runtime = self.clone();
        tauri::async_runtime::spawn_blocking(move || loop {
            let next = {
                let mut queue = runtime
                    .inner
                    .history_queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                match queue.writes.pop_front() {
                    Some(write) => write,
                    None => {
                        queue.running = false;
                        break;
                    }
                }
            };
            runtime.persist_watch_checkpoint(next.0, next.1, next.2);
        });
    }

    fn persist_watch_checkpoint(
        &self,
        generation: u64,
        player: Option<HistoryPlayer>,
        write: WatchCheckpointWrite,
    ) {
        let _gate = self
            .inner
            .history_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let clear_epoch = self.inner.history_epoch.load(Ordering::Acquire);
        let permitted = match &write {
            WatchCheckpointWrite::Save { permit, .. } => permit.allows_save(clear_epoch),
            WatchCheckpointWrite::Completed { permit, .. } => permit.active(clear_epoch),
        };
        if !permitted {
            return;
        }
        match write {
            WatchCheckpointWrite::Save {
                source,
                db,
                candidate,
                ..
            } => {
                {
                    let state = self.lock();
                    if state.session_generation != generation
                        || state.room_state == RoomState::Ended
                        || Self::ballot_source(&state).as_deref() != Some(source.as_str())
                        || player.as_ref().is_some_and(|p| {
                            state
                                .player
                                .as_ref()
                                .is_none_or(|owned| !p.ptr_eq(&Arc::downgrade(owned)))
                        })
                        || state
                            .dismissed_watch_scope
                            .as_ref()
                            .is_some_and(|(g, key)| {
                                *g == generation && key == &candidate.session_id
                            })
                    {
                        return;
                    }
                }
                if db.upsert_continue_watching(&candidate).is_ok() {
                    let _ = db.prune_continue_watching(MAX_RECORDED_SESSIONS);
                } else {
                    let mut state = self.lock();
                    if state.session_generation == generation
                        && state.native_watch_checkpoint.as_ref().is_some_and(|c| {
                            c.source == source && c.updated_at_ms == candidate.updated_at_ms
                        })
                    {
                        state.native_watch_checkpoint = None;
                    }
                }
            }
            WatchCheckpointWrite::Completed {
                db,
                id,
                updated_at_ms,
                ..
            } => {
                // Exact last checkpoint only, even if the next episode opened.
                let _ = db.delete_continue_watching_through(&id, updated_at_ms);
            }
        }
    }

    pub(super) fn observe_provider_watch(
        &self,
        state: &mut AppRuntimeState,
        actual: &crate::providers::playback::Observation,
    ) -> Option<WatchCheckpointWrite> {
        let source = Self::ballot_source(state)?;
        let previous = state
            .provider_watch_observation
            .as_ref()
            .is_some_and(|o| o.generation == state.session_generation && o.source == source);
        if actual.ended {
            state.provider_watch_observation = None;
            return self.watch_checkpoint(state, true);
        }
        if state.provider.manual_sync
            || state.provider_verifying.is_some()
            || state.pending_operation_id.is_some()
            || !actual.ready()
            || actual.position_ms == 0
            || actual.position_ms >= actual.duration_ms
            || (state.room_state == RoomState::Playing && state.sync.strict_sync_paused)
            || !((state.room_state == RoomState::Playing && !actual.paused)
                || (previous && state.room_state == RoomState::Paused && actual.paused))
        {
            return None;
        }
        state.provider_watch_observation = Some(ProviderWatchObservation {
            generation: state.session_generation,
            source,
            position_ms: actual.position_ms,
            duration_ms: actual.duration_ms,
        });
        self.watch_checkpoint(state, false)
    }

    /// Record the room being torn down, if a movie was actually underway.
    ///
    /// Called from `leave_party` before playback state is reset. Failures are
    /// swallowed on purpose: leaving a party must never fail because the
    /// resume record could not be written.
    pub(super) fn interrupted_session_record(
        &self,
        state: &AppRuntimeState,
    ) -> Option<(Arc<MoviePartyDb>, ContinueCandidate)> {
        let (position_ms, duration_ms) = if Self::selected_provider(state).is_some() {
            let source = Self::ballot_source(state)?;
            if state.room_state == RoomState::Ended {
                return None;
            }
            let observed = state
                .provider_watch_observation
                .as_ref()
                .filter(|o| o.generation == state.session_generation && o.source == source)?;
            (observed.position_ms, Some(observed.duration_ms))
        } else if state.native_preflight_required
            && !Self::provider_browser_is_media(state)
            && (state.media.is_some() || state.direct_video.is_some())
        {
            // Native: only retain an actually observed, previously committed
            // movie, even when the owner retreated to the lobby or a seek was
            // cancelled. Never substitute a proposed target or stale source.
            if state.room_state == RoomState::Ended {
                return None;
            }
            let observed = state
                .native_watch_observation
                .as_ref()
                .filter(|o| o.matches(state))?;
            (observed.position_ms, Some(observed.duration_ms))
        } else {
            // Manual/external playback has no verified position. Only the
            // deterministic test player compatibility seam has this snapshot.
            if !cfg!(test) || state.provider.manual_sync {
                return None;
            }
            if state.sync.room_state != "PLAYING" && state.sync.room_state != "PAUSED" {
                return None;
            }
            (
                state
                    .sync
                    .position_ms
                    .max(state.player_snapshot.position_ms),
                state.player_snapshot.duration_ms.filter(|d| *d > 0),
            )
        };
        let candidate = interrupted_candidate(state, wall_now_ms(), position_ms, duration_ms)?;
        if state
            .dismissed_watch_scope
            .as_ref()
            .is_some_and(|(generation, id)| {
                *generation == state.session_generation && id == &candidate.session_id
            })
        {
            return None;
        }
        Some((state.db.clone()?, candidate))
    }

    /// Sample the current owned native decoder immediately before retirement.
    /// The projection poll may lag a committed Pause; never persist that lag
    /// when a fresh, genuinely observed frame is immediately available.
    /// Busy or ineligible owners keep their last proven observation. There is
    /// no wait, player command, projected-clock fallback or new source.
    fn refresh_native_watch_for_retirement(s: &mut AppRuntimeState) {
        if !s.native_preflight_required
            || Self::provider_browser_is_media(s)
            || s.committed_playback.is_none()
            || s.pending_operation_id.is_some()
            || (s.media.is_none() && s.direct_video.is_none())
            || !matches!(s.room_state, RoomState::Playing | RoomState::Paused)
            || (s.room_state == RoomState::Paused
                && !s
                    .native_watch_observation
                    .as_ref()
                    .is_some_and(|old| old.matches(s)))
        {
            return;
        }
        let Some(player) = s.player.clone() else {
            return;
        };
        if let Ok(p) = player.try_lock() {
            if p.native_frame_proven() {
                let actual = p.snapshot();
                Self::observe_native_watch(s, &player, &actual, p.native_frame_proven());
            }
        };
    }

    /// Shared ordinary leave, remote close, app shutdown and test retirement
    /// record: update only from the same currently owned genuine native frame.
    pub(super) fn retirement_watch_record(
        &self,
        state: &mut AppRuntimeState,
    ) -> Option<(Arc<MoviePartyDb>, ContinueCandidate)> {
        Self::refresh_native_watch_for_retirement(state);
        self.interrupted_session_record(state)
    }

    pub(super) fn capture_retirement_history(
        &self,
        state: &mut AppRuntimeState,
    ) -> Option<RetirementHistoryWrite> {
        let (db, candidate) = self.retirement_watch_record(state)?;
        let permit = self.history_write_permit(&db, &candidate.session_id)?;
        Some(RetirementHistoryWrite {
            db,
            candidate,
            permit,
        })
    }

    pub(super) fn persist_retirement_history(&self, write: RetirementHistoryWrite) {
        let _gate = self
            .inner
            .history_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if write
            .permit
            .allows_save(self.inner.history_epoch.load(Ordering::Acquire))
        {
            let _ = write.db.upsert_continue_watching(&write.candidate);
            let _ = write.db.prune_continue_watching(MAX_RECORDED_SESSIONS);
        }
    }

    #[cfg(test)]
    pub(super) fn capture_interrupted_session(&self, state: &mut AppRuntimeState) {
        if let Some((db, candidate)) = self.retirement_watch_record(state) {
            let _ = db.upsert_continue_watching(&candidate);
            let _ = db.prune_continue_watching(MAX_RECORDED_SESSIONS);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::continue_watching::BlockReason;
    use crate::media::manifest::QuickFingerprint;

    fn runtime_with_db() -> AppRuntime {
        let runtime = AppRuntime::new();
        runtime.lock().db = Some(Arc::new(MoviePartyDb::open_in_memory().expect("db")));
        runtime
    }

    fn record(media_id: Option<&str>, title: &str, position_ms: u64) -> RecordInput {
        RecordInput {
            media_id: media_id.map(str::to_string),
            media_title: title.to_string(),
            source_kind: if media_id.is_some() {
                "localFile".to_string()
            } else {
                "link".to_string()
            },
            source_url: if media_id.is_some() {
                None
            } else {
                Some(format!(
                    "https://example.com/watch/{}",
                    title.to_lowercase().replace(' ', "-")
                ))
            },
            position_ms,
            duration_ms: Some(7_200_000),
            participants: vec!["Host".to_string(), "Guest".to_string()],
            room_id: Some("room-1".to_string()),
        }
    }

    #[test]
    fn a_recorded_movie_persists_and_resumes_at_its_position() {
        let dir = std::env::temp_dir().join(format!("mp_resume_{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("dune.mkv");
        std::fs::write(&file, b"movie").expect("write");
        let path = file.to_string_lossy().to_string();

        let runtime = runtime_with_db();
        let views = runtime
            .record_continue_watching(record(Some(&path), "dune.mkv", 640_000))
            .expect("record");
        assert_eq!(views.len(), 1);
        assert!(views[0].can_resume);
        assert_eq!(views[0].candidate.position_ms, 640_000);
        assert_eq!(views[0].candidate.participants.len(), 2);
        assert_eq!(runtime.snapshot().continue_watching.len(), 1);

        let db = runtime.lock().db.clone().expect("db");
        let stored = db.list_continue_watching().expect("rows");
        assert_eq!(stored.len(), 1);

        std::fs::remove_file(&file).expect("remove");
        let views = runtime.refresh_continue_watching().expect("refresh");
        assert!(!views[0].can_resume);
        assert_eq!(views[0].blocked, Some(BlockReason::MediaMissing));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_same_movie_updates_one_row_instead_of_piling_up() {
        let runtime = runtime_with_db();
        runtime
            .record_continue_watching(record(None, "Big Buck Bunny", 100_000))
            .expect("first");
        let views = runtime
            .record_continue_watching(record(None, "Big Buck Bunny", 400_000))
            .expect("second");
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].candidate.position_ms, 400_000);
        let db = runtime.lock().db.clone().expect("db");
        assert_eq!(db.list_continue_watching().expect("rows").len(), 1);
    }

    #[test]
    fn b1_discovery_title_form_does_not_offer_a_locally_disabled_action() {
        use crate::providers::link_capability::{LinkAction, LinkIntent, LinkReason};
        let runtime = runtime_with_db();
        let root = std::env::temp_dir().join(format!("mp-b1-local-form-{}", uuid::Uuid::now_v7()));
        runtime.load_browser_preferences(root.join("settings.json"));
        let classify = |url| {
            runtime.resolve_link_capability(
                url,
                LinkIntent::OfficialExternal,
                None,
                Some("netflix"),
            )
        };
        let url = "https://www.netflix.com/title/12345678";
        let off = classify(url);
        assert!(
            !off.permits(LinkAction::OpenExternal),
            "default-off form must not invite a refused action"
        );
        assert_eq!(
            classify("https://www.primevideo.com/detail/fixture").reason,
            LinkReason::ProviderTitleRequired
        );
        let mut pref = runtime.browser_preferences();
        pref.allow_official_window = true;
        runtime.save_browser_preferences(pref).unwrap();
        assert!(classify(url).permits(LinkAction::OpenExternal));
        runtime.set_privacy_mode(true);
        assert!(!classify(url).permits(LinkAction::OpenExternal));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    async fn b1_saved_and_discovery_windows_require_exact_current_local_consent() {
        use crate::app_runtime::youtube::OfficialRequest;
        let runtime = runtime_with_db();
        let root = std::env::temp_dir().join(format!("mp-b1-consent-{}", uuid::Uuid::now_v7()));
        runtime.load_browser_preferences(root.join("settings.json"));
        let mut item = record(None, "Offline fixture", 5_000);
        item.source_kind = "provider".into();
        item.source_url = Some("https://www.netflix.com/title/12345678?v=89012345".into());
        // A five-second history row is correctly ineligible under the existing
        // native resume threshold. Do not dilute it to make this fixture pass.
        let short = runtime.record_continue_watching(item.clone()).unwrap();
        assert!(!short[0].can_resume);
        assert!(runtime
            .provider_resume_candidate(&short[0].candidate.session_id)
            .is_err());
        item.position_ms = 70_000;
        let stored = runtime.record_continue_watching(item).unwrap();
        assert!(stored[0].can_resume);
        let saved = OfficialRequest::Saved(&stored[0].candidate.session_id);
        let title = OfficialRequest::Discovery {
            provider: "netflix",
            title: Some("https://www.netflix.com/title/12345678?v=89012345"),
        };
        let home = OfficialRequest::Discovery {
            provider: "netflix",
            title: None,
        };
        let unexpected_prompt = |_| async { panic!("unexpected native confirmation") };
        let unexpected_open =
            |_: &str| -> Result<(), String> { panic!("unexpected external effect") };
        for request in [home, title, saved] {
            assert!(runtime
                .open_confirmed_official(request, unexpected_prompt, unexpected_open)
                .await
                .is_err());
        }
        assert!(runtime.with_official_browsing(false, || Ok(())).is_ok());
        let mut settings = runtime.browser_preferences();
        settings.allow_official_window = true;
        runtime.save_browser_preferences(settings).unwrap();
        // No browser, account, remote request or operating-system dialog.
        for (request, expected) in [
            (home, "https://www.netflix.com/browse"),
            (title, "https://www.netflix.com/watch/12345678?ep=89012345"),
            (saved, "https://www.netflix.com/watch/12345678?ep=89012345"),
        ] {
            let calls = std::cell::Cell::new(0);
            runtime
                .open_confirmed_official(
                    request,
                    |url| async move {
                        assert_eq!(url, expected);
                        true
                    },
                    |url| {
                        assert_eq!(url, expected);
                        calls.set(calls.get() + 1);
                        Ok(())
                    },
                )
                .await
                .unwrap();
            assert_eq!(calls.get(), 1);
        }
        assert!(runtime
            .open_confirmed_official(title, |_| async { false }, unexpected_open)
            .await
            .is_ok());
        runtime
            .open_confirmed_official(
                home,
                |_| async {
                    assert!(runtime
                        .open_confirmed_official(saved, unexpected_prompt, unexpected_open)
                        .await
                        .is_err());
                    false
                },
                unexpected_open,
            )
            .await
            .unwrap();
        assert!(runtime
            .open_confirmed_official(
                title,
                |_| async {
                    runtime.set_privacy_mode(true);
                    runtime.set_privacy_mode(false);
                    true
                },
                unexpected_open
            )
            .await
            .is_err());
        let saved_ticket = runtime
            .open_official_with_return(saved, true, |_| async { true }, |_| Ok(()))
            .await
            .unwrap()
            .unwrap();
        assert!(runtime.finish_manual_provider_return(&saved_ticket).is_ok());
        let saved_ticket = runtime
            .open_official_with_return(saved, true, |_| async { true }, |_| Ok(()))
            .await
            .unwrap()
            .unwrap();
        // Delete after the OS fake opener returns, not just while confirming.
        runtime.clear_continue_watching().unwrap();
        assert!(runtime
            .finish_manual_provider_return(&saved_ticket)
            .is_err());
        let mut restored = record(None, "Offline fixture", 70_000);
        restored.source_kind = "provider".into();
        restored.source_url = Some("https://www.netflix.com/title/12345678?v=89012345".into());
        let rows = runtime.record_continue_watching(restored).unwrap();
        let saved = OfficialRequest::Saved(&rows[0].candidate.session_id);
        assert!(runtime
            .open_confirmed_official(
                saved,
                |_| async {
                    runtime.clear_continue_watching().unwrap();
                    true
                },
                unexpected_open
            )
            .await
            .is_err());
        assert!(runtime
            .open_confirmed_official(saved, unexpected_prompt, unexpected_open)
            .await
            .is_err());
        assert!(runtime
            .open_confirmed_official(
                OfficialRequest::Discovery {
                    provider: "netflix",
                    title: Some("https://example.invalid/not-a-catalogue-title")
                },
                unexpected_prompt,
                unexpected_open
            )
            .await
            .is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn provider_history_keeps_public_episode_identity_and_refuses_unverified_links() {
        let runtime = runtime_with_db();
        let mut input = record(None, "Show", 70_000);
        input.source_kind = "provider".into();
        input.source_url =
            Some("https://www.netflix.com/title/12345678?v=89012345&tracking=example".into());
        let items = runtime.record_continue_watching(input.clone()).unwrap();
        assert!(items[0].can_resume);
        let saved = runtime
            .provider_resume_candidate(&items[0].candidate.session_id)
            .unwrap();
        assert_eq!(saved.provider_id, "netflix");
        assert_eq!(
            saved.url,
            "https://www.netflix.com/watch/12345678?ep=89012345"
        );
        assert_eq!(saved.position_ms, 70_000);

        input.source_url =
            Some("https://www.netflix.com/watch/12345678?token=synthetic-fixture".into());
        let items = runtime.record_continue_watching(input).unwrap();
        let blocked = items.iter().find(|view| !view.can_resume).unwrap();
        assert!(blocked.candidate.source_label.is_none());
        assert!(runtime
            .provider_resume_candidate(&blocked.candidate.session_id)
            .is_err());
    }

    #[test]
    fn a_private_link_is_stored_without_the_credential_and_never_auto_reopened() {
        let runtime = runtime_with_db();
        let mut input = record(None, "Private Stream", 60_000);
        input.source_url = Some("https://cdn.example.com/stream.m3u8?token=secret123".to_string());
        let views = runtime.record_continue_watching(input).expect("record");
        assert!(!views[0].can_resume);
        assert_eq!(views[0].blocked, Some(BlockReason::PrivateLink));
        // The credential-bearing URL is dropped entirely, not just stripped.
        assert_eq!(views[0].candidate.source_label, None);
    }

    #[test]
    fn dismissing_one_row_leaves_the_others_and_clearing_empties_history() {
        let runtime = runtime_with_db();
        runtime
            .record_continue_watching(record(None, "First Film", 60_000))
            .expect("first");
        runtime
            .record_continue_watching(record(None, "Second Film", 90_000))
            .expect("second");
        let db = runtime.lock().db.clone().expect("db");

        let after = runtime
            .dismiss_continue_watching("website:https://example.com/watch/first-film")
            .expect("dismiss");
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].candidate.media_title, "Second Film");
        assert_eq!(db.list_continue_watching().expect("rows").len(), 1);

        let after = runtime.clear_continue_watching().expect("clear");
        assert!(after.is_empty());
        assert!(db.list_continue_watching().expect("rows").is_empty());
        assert!(runtime.snapshot().continue_watching.is_empty());
    }

    #[test]
    fn leaving_a_playing_party_records_the_movie_and_position() {
        let runtime = runtime_with_db();
        {
            let mut state = runtime.lock();
            state.sync.room_state = "PLAYING".to_string();
            state.player_snapshot.position_ms = 900_000;
            state.player_snapshot.duration_ms = Some(7_200_000);
            state.media = Some(MediaManifest {
                media_id: "media-abc".to_string(),
                filename: "the-film.mkv".to_string(),
                file_size: 12,
                container: Some("matroska".to_string()),
                full_hash: "hash".to_string(),
                quick_fingerprint: QuickFingerprint {
                    file_size: 12,
                    first_hash: "first".to_string(),
                    last_hash: "last".to_string(),
                },
                chunk_size: 4,
                chunk_count: 3,
            });
            runtime.capture_interrupted_session(&mut state);
        }
        let db = runtime.lock().db.clone().expect("db");
        let stored = db.list_continue_watching().expect("rows");
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].media_title, "the-film.mkv");
        assert_eq!(stored[0].position_ms, 900_000);
        assert_eq!(stored[0].source_kind, "localFile");
    }

    #[test]
    fn native_history_survives_retreat_only_for_the_exact_observed_played_source() {
        let runtime = runtime_with_db();
        let player: Arc<Mutex<dyn LocalPlayer + Send + Sync>> =
            Arc::new(Mutex::new(crate::media::player::LibMpvPlayer::new()));
        let media = MediaManifest {
            media_id: "observed-source".into(),
            filename: "observed.mp4".into(),
            file_size: 12,
            container: Some("mp4".into()),
            full_hash: "source".into(),
            quick_fingerprint: QuickFingerprint {
                file_size: 12,
                first_hash: "a".into(),
                last_hash: "b".into(),
            },
            chunk_size: 12,
            chunk_count: 1,
        };
        let mut s = runtime.lock();
        s.native_preflight_required = true;
        s.media = Some(media);
        s.player = Some(player.clone());
        let real_position = 727_000;
        let observed = crate::media::player::PlayerSnapshot {
            state: PlayerState::Playing,
            position_ms: real_position,
            duration_ms: Some(4_500_000),
            ..Default::default()
        };
        // An actual preview and nonzero initial position alone give no history.
        s.room_state = RoomState::ReadyCheck;
        AppRuntime::observe_native_watch(&mut s, &player, &observed, true);
        assert!(runtime.interrupted_session_record(&s).is_none());
        s.committed_playback = Some(ScheduledPlayback {
            operation_id: Uuid::now_v7(),
            target_position_ms: 0,
            execute_at_host_mono_us: 0,
        });
        s.room_state = RoomState::Playing;
        AppRuntime::observe_native_watch(&mut s, &player, &observed, true);
        assert_eq!(
            runtime
                .interrupted_session_record(&s)
                .unwrap()
                .1
                .position_ms,
            real_position
        );
        // A different uncommitted target is not the movie frame actually seen.
        s.room_state = RoomState::Seeking;
        s.sync.position_ms = 960_000;
        s.pending_operation_id = Some("tentative".into());
        let mut proposed = observed;
        proposed.state = PlayerState::Paused;
        proposed.position_ms = 960_000;
        AppRuntime::observe_native_watch(&mut s, &player, &proposed, true);
        s.pending_operation_id = None;
        s.room_state = RoomState::Lobby;
        s.sync.room_state = "LOBBY".into();
        let saved = runtime.interrupted_session_record(&s).unwrap().1;
        assert_eq!(saved.position_ms, real_position);
        assert_eq!(saved.media_id.as_deref(), Some("observed-source"));
        // The exact record is not reusable by another decoder/source or room.
        s.session_generation = s.session_generation.wrapping_add(1);
        assert!(runtime.interrupted_session_record(&s).is_none());
        s.session_generation = s.session_generation.wrapping_sub(1);
        s.media.as_mut().unwrap().media_id = "replacement".into();
        assert!(runtime.interrupted_session_record(&s).is_none());
        s.media.as_mut().unwrap().media_id = "observed-source".into();
        s.player = Some(Arc::new(Mutex::new(
            crate::media::player::LibMpvPlayer::new(),
        )));
        assert!(runtime.interrupted_session_record(&s).is_none());
    }

    type RetirementProbeOwner = Arc<Mutex<dyn LocalPlayer + Send + Sync>>;

    struct RetirementProbe {
        actual: crate::media::player::PlayerSnapshot,
        proven: bool,
        reads: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl LocalPlayer for RetirementProbe {
        fn open(&mut self, _: &std::path::Path) -> Result<(), PlayerError> {
            panic!("retirement must not open a player")
        }
        fn play(&mut self) -> Result<(), PlayerError> {
            panic!("retirement must not play")
        }
        fn pause(&mut self) -> Result<(), PlayerError> {
            panic!("retirement observation must not pause")
        }
        fn seek(&mut self, _: u64) -> Result<(), PlayerError> {
            panic!("retirement must not seek")
        }
        fn set_volume(&mut self, _: f32) -> Result<(), PlayerError> {
            panic!("retirement must not change volume")
        }
        fn set_playback_rate(&mut self, _: f32) -> Result<(), PlayerError> {
            panic!("retirement must not change rate")
        }
        fn snapshot(&self) -> crate::media::player::PlayerSnapshot {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.actual.clone()
        }
        fn native_frame_proven(&self) -> bool {
            self.proven
        }
        fn duration(&self) -> Option<u64> {
            self.actual.duration_ms
        }
        fn buffered_ahead_ms(&self) -> Option<u64> {
            None
        }
        fn error_message(&self) -> Option<String> {
            self.actual.error_message.clone()
        }
        fn close(&mut self) {}
    }

    fn retirement_probe(
        actual: crate::media::player::PlayerSnapshot,
        proven: bool,
    ) -> (RetirementProbeOwner, Arc<std::sync::atomic::AtomicUsize>) {
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let owner: RetirementProbeOwner = Arc::new(Mutex::new(RetirementProbe {
            actual,
            proven,
            reads: reads.clone(),
        }));
        (owner, reads)
    }

    fn paused_retirement_snapshot() -> crate::media::player::PlayerSnapshot {
        crate::media::player::PlayerSnapshot {
            state: PlayerState::Paused,
            position_ms: 8200,
            duration_ms: Some(90000),
            ..Default::default()
        }
    }

    fn retirement_fixture(
        actual: crate::media::player::PlayerSnapshot,
        proven: bool,
    ) -> (
        AppRuntime,
        RetirementProbeOwner,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let runtime = runtime_with_db();
        let (owner, reads) = retirement_probe(actual, proven);
        {
            let mut s = runtime.lock();
            s.native_preflight_required = true;
            s.media = Some(MediaManifest {
                media_id: "retirement-owned-history".into(),
                filename: "retirement-owned.mp4".into(),
                file_size: 12,
                container: Some("mp4".into()),
                full_hash: "source".into(),
                quick_fingerprint: QuickFingerprint {
                    file_size: 12,
                    first_hash: "a".into(),
                    last_hash: "b".into(),
                },
                chunk_size: 12,
                chunk_count: 1,
            });
            s.player = Some(owner.clone());
            s.room_state = RoomState::Playing;
            s.committed_playback = Some(ScheduledPlayback {
                operation_id: Uuid::now_v7(),
                target_position_ms: 0,
                execute_at_host_mono_us: 0,
            });
            // Previous observation is independently accepted by the exact
            // existing guard, not seeded through the retirement sampler.
            AppRuntime::observe_native_watch(
                &mut s,
                &owner,
                &crate::media::player::PlayerSnapshot {
                    state: PlayerState::Playing,
                    position_ms: 7000,
                    duration_ms: Some(90000),
                    ..Default::default()
                },
                true,
            );
            s.room_state = RoomState::Paused;
        }
        (runtime, owner, reads)
    }

    #[test]
    fn w2_retirement_history_samples_same_current_real_frame_and_no_clock_fallback() {
        let (runtime, owner, reads) = retirement_fixture(paused_retirement_snapshot(), true);
        let mut s = runtime.lock();
        // A misleading projected value is never the sampled history clock.
        s.player_snapshot.position_ms = 44000;
        s.sync.position_ms = 55555;
        assert_eq!(
            runtime
                .interrupted_session_record(&s)
                .unwrap()
                .1
                .position_ms,
            7000
        );
        let (_, saved) = runtime.retirement_watch_record(&mut s).unwrap();
        assert_eq!(saved.position_ms, 8200);
        assert_eq!(saved.media_id.as_deref(), Some("retirement-owned-history"));
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert!(Arc::ptr_eq(s.player.as_ref().unwrap(), &owner));

        // A first genuine *committed* Playing frame remains valid even if
        // the background poll has not yet created a previous observation.
        let mut playing = paused_retirement_snapshot();
        playing.state = PlayerState::Playing;
        let (runtime, _, reads) = retirement_fixture(playing, true);
        let mut s = runtime.lock();
        s.room_state = RoomState::Playing;
        s.native_watch_observation = None;
        assert_eq!(
            runtime
                .retirement_watch_record(&mut s)
                .unwrap()
                .1
                .position_ms,
            8200
        );
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn w2_retirement_history_pending_never_played_and_provider_do_not_sample() {
        let (runtime, _, reads) = retirement_fixture(paused_retirement_snapshot(), true);
        let mut s = runtime.lock();
        s.pending_operation_id = Some("pending-uncommitted".into());
        assert_eq!(
            runtime
                .retirement_watch_record(&mut s)
                .unwrap()
                .1
                .position_ms,
            7000
        );
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        s.pending_operation_id = None;
        let prior = s.native_watch_observation.take();
        let committed_play = s.committed_playback.take();
        assert!(runtime.retirement_watch_record(&mut s).is_none());
        s.committed_playback = committed_play;
        assert!(
            runtime.retirement_watch_record(&mut s).is_none(),
            "paused preview is not played history"
        );
        s.native_watch_observation = prior;
        s.room_state = RoomState::ReadyCheck;
        assert_eq!(
            runtime
                .retirement_watch_record(&mut s)
                .unwrap()
                .1
                .position_ms,
            7000
        );
        s.room_state = RoomState::Paused;
        s.provider.mode = "GENERIC_LINK".into();
        s.provider.manual_sync = true;
        assert!(runtime.retirement_watch_record(&mut s).is_none());
        assert_eq!(
            s.native_watch_observation.as_ref().unwrap().position_ms,
            7000
        );
        assert_eq!(reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn w2_retirement_history_unproven_error_and_invalid_clock_keep_only_prior() {
        let (runtime, _, reads) = retirement_fixture(paused_retirement_snapshot(), false);
        assert_eq!(
            runtime
                .retirement_watch_record(&mut runtime.lock())
                .unwrap()
                .1
                .position_ms,
            7000
        );
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        let mut errored = paused_retirement_snapshot();
        errored.error_message = Some("owned diagnostic".into());
        let mut bad_duration = paused_retirement_snapshot();
        bad_duration.duration_ms = None;
        let mut bad_position = paused_retirement_snapshot();
        bad_position.position_ms = 90000;
        for actual in [errored, bad_duration, bad_position] {
            let (runtime, _, reads) = retirement_fixture(actual, true);
            assert_eq!(
                runtime
                    .retirement_watch_record(&mut runtime.lock())
                    .unwrap()
                    .1
                    .position_ms,
                7000
            );
            assert_eq!(reads.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn w2_retirement_history_replacement_source_generation_and_owner_cannot_claim_old() {
        let (runtime, _, reads) = retirement_fixture(paused_retirement_snapshot(), true);
        let mut s = runtime.lock();
        let generation = s.session_generation;
        s.session_generation = generation.wrapping_add(1);
        assert!(runtime.retirement_watch_record(&mut s).is_none());
        s.session_generation = generation;
        s.media.as_mut().unwrap().media_id = "replacement".into();
        assert!(runtime.retirement_watch_record(&mut s).is_none());
        s.media.as_mut().unwrap().media_id = "retirement-owned-history".into();
        let (replacement, replacement_reads) = retirement_probe(paused_retirement_snapshot(), true);
        s.player = Some(replacement);
        assert!(runtime.retirement_watch_record(&mut s).is_none());
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        assert_eq!(replacement_reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn w2_retirement_history_busy_current_owner_is_nonblocking_and_prior_only() {
        let (runtime, owner, reads) = retirement_fixture(paused_retirement_snapshot(), true);
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let busy = std::thread::spawn(move || {
            let _held = owner.lock().unwrap();
            locked_tx.send(()).unwrap();
            let _ = release_rx.recv_timeout(Duration::from_millis(450));
        });
        locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let started = Instant::now();
        let saved = runtime
            .retirement_watch_record(&mut runtime.lock())
            .unwrap()
            .1;
        let elapsed = started.elapsed();
        let _ = release_tx.send(());
        busy.join().unwrap();
        assert!(
            elapsed < Duration::from_millis(150),
            "busy retirement must not wait for native ownership"
        );
        assert_eq!(saved.position_ms, 7000);
        assert_eq!(reads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn m32b_local_resume_reopens_only_its_exact_file_identity() {
        let runtime = runtime_with_db();
        let dir = std::env::temp_dir().join(format!("mp-m32b-resume-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("owned-media.mp4");
        std::fs::write(&path, b"short synthetic file for stable local identity").unwrap();
        let manifest = build_manifest(&path).unwrap();
        {
            let mut state = runtime.lock();
            state.sync.room_state = "PLAYING".into();
            state.player_snapshot.position_ms = 40_000;
            state.player_snapshot.duration_ms = Some(90_000);
            state.local_media_path = Some(path.to_string_lossy().into());
            state.media = Some(manifest.clone());
            runtime.capture_interrupted_session(&mut state);
        }
        let views = runtime.refresh_continue_watching().unwrap();
        let row = views.first().unwrap();
        assert!(row.can_resume);
        assert!(
            row.candidate.source_label.is_none(),
            "not sent to the frontend"
        );
        assert_ne!(row.candidate.session_id, path.to_string_lossy());
        assert_eq!(
            runtime
                .local_resume_candidate(&row.candidate.session_id)
                .unwrap(),
            (
                path.to_string_lossy().to_string(),
                Some(manifest.media_id),
                40_000
            )
        );

        std::fs::write(&path, b"replacement with its own content identity").unwrap();
        let attempt = runtime
            .begin_owned_creation("ab123456ab123456ab123456ab123456")
            .unwrap();
        let error = runtime
            .create_owned_local_resume(&attempt, &row.candidate.session_id)
            .await
            .unwrap_err();
        assert!(error.contains("no longer matches"), "{error}");
        assert!(
            runtime.snapshot().room.room_id.is_none(),
            "must not start another film or publish an invite"
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!runtime.refresh_continue_watching().unwrap()[0].can_resume);
    }

    #[test]
    fn m32b_preserves_exact_youtube_provider_episode_and_website_identities() {
        let runtime = runtime_with_db();
        let mut input = record(None, "Same display title", 42_000);
        input.duration_ms = Some(90_000);
        input.source_kind = "provider".into();
        input.source_url = Some("https://youtu.be/abcdefghijk".into());
        let youtube = runtime
            .record_continue_watching(input.clone())
            .unwrap()
            .remove(0);
        assert_eq!(youtube.candidate.source_kind, "youtube");
        assert!(
            youtube.can_resume,
            "short videos can still have useful history"
        );
        assert_eq!(
            runtime
                .provider_resume_candidate(&youtube.candidate.session_id)
                .unwrap()
                .url,
            "https://www.youtube.com/watch?v=abcdefghijk"
        );

        for id in ["89012345", "89012346"] {
            input.source_url = Some(format!("https://www.netflix.com/title/12345678?v={id}"));
            let views = runtime.record_continue_watching(input.clone()).unwrap();
            let entry = views
                .iter()
                .find(|view| view.candidate.session_id.ends_with(id))
                .unwrap();
            assert_eq!(entry.candidate.source_kind, "provider");
            assert_eq!(
                runtime
                    .provider_resume_candidate(&entry.candidate.session_id)
                    .unwrap()
                    .url,
                format!("https://www.netflix.com/watch/12345678?ep={id}")
            );
        }

        input.source_kind = "website".into();
        input.source_url = Some("https://cinema.example.com/films/open-film".into());
        let rows = runtime.record_continue_watching(input).unwrap();
        let website = rows
            .iter()
            .find(|row| row.candidate.source_kind == "website")
            .unwrap();
        assert_eq!(
            rows.len(),
            4,
            "same display title must not deduplicate a different source"
        );
        assert!(website.can_resume);
        assert!(runtime
            .provider_resume_candidate(&website.candidate.session_id)
            .is_err());
        assert!(runtime
            .direct_resume_candidate(&website.candidate.session_id)
            .is_err());
    }

    #[test]
    fn m41g_clear_prevents_queued_checkpoint_and_retired_room_resurrection() {
        let runtime = runtime_with_db();
        let player: Arc<Mutex<dyn LocalPlayer + Send + Sync>> =
            Arc::new(Mutex::new(crate::media::player::LibMpvPlayer::new()));
        let media = MediaManifest {
            media_id: "played-source".into(),
            filename: "owned.mp4".into(),
            file_size: 12,
            container: Some("mp4".into()),
            full_hash: "source".into(),
            quick_fingerprint: QuickFingerprint {
                file_size: 12,
                first_hash: "a".into(),
                last_hash: "b".into(),
            },
            chunk_size: 12,
            chunk_count: 1,
        };
        let (write, generation, db) = {
            let mut s = runtime.lock();
            s.native_preflight_required = true;
            s.media = Some(media);
            s.player = Some(player.clone());
            s.room_state = RoomState::Playing;
            s.committed_playback = Some(ScheduledPlayback {
                operation_id: Uuid::now_v7(),
                target_position_ms: 0,
                execute_at_host_mono_us: 0,
            });
            AppRuntime::observe_native_watch(
                &mut s,
                &player,
                &crate::media::player::PlayerSnapshot {
                    state: PlayerState::Playing,
                    position_ms: 7000,
                    duration_ms: Some(90000),
                    ..Default::default()
                },
                true,
            );
            let write = runtime.watch_checkpoint(&mut s, false).unwrap();
            (write, s.session_generation, s.db.clone().unwrap())
        };
        assert!(runtime.clear_continue_watching().unwrap().is_empty());
        runtime.persist_watch_checkpoint(generation, Some(Arc::downgrade(&player)), write);
        assert!(db.list_continue_watching().unwrap().is_empty());
        let s = runtime.lock();
        assert!(runtime.interrupted_session_record(&s).is_none());
    }

    #[test]
    fn m41g_history_read_and_delete_storage_refusal_is_not_empty_success() {
        let dir = std::env::temp_dir().join(format!("m41g-history-{}", Uuid::now_v7()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("owned.sqlite");
        let runtime = AppRuntime::new();
        runtime.lock().db = Some(Arc::new(MoviePartyDb::open(&path).unwrap()));
        let views = runtime
            .record_continue_watching(record(None, "Owned fixture", 120000))
            .unwrap();
        let id = views[0].candidate.session_id.clone();
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TRIGGER m41g_deny_history BEFORE DELETE ON continue_watching BEGIN SELECT RAISE(ABORT,'synthetic history storage refusal'); END;").unwrap();
        assert!(runtime.dismiss_continue_watching(&id).is_err());
        assert!(runtime.clear_continue_watching().is_err());
        assert_eq!(runtime.refresh_continue_watching().unwrap().len(), 1);
        conn.execute(
            "UPDATE continue_watching SET payload='corrupt' WHERE session_id=?1",
            [&id],
        )
        .unwrap();
        assert!(
            runtime.refresh_continue_watching().is_err(),
            "an unreadable retained record is not an empty successful history"
        );
        drop(conn);
        drop(runtime);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_party_that_never_started_is_not_recorded() {
        let runtime = runtime_with_db();
        {
            let mut state = runtime.lock();
            state.sync.room_state = "PLAYING".to_string();
            state.player_snapshot.position_ms = 0;
            runtime.capture_interrupted_session(&mut state);
        }
        let db = runtime.lock().db.clone().expect("db");
        assert!(db.list_continue_watching().expect("rows").is_empty());
    }

    // M41 S8 ordinary local Continue Watching ownership regression fixtures.
    fn m41_s8_local_checkpoint(
        runtime: &AppRuntime,
    ) -> (WatchCheckpointWrite, u64, Arc<MoviePartyDb>, String, i64) {
        let mut state = runtime.lock();
        let generation = state.session_generation;
        let db = state.db.clone().expect("owned DB");
        let write = runtime
            .watch_checkpoint(&mut state, false)
            .expect("actual proved local B checkpoint");
        let (id, stamp) = match &write {
            WatchCheckpointWrite::Save { candidate, .. } => {
                (candidate.session_id.clone(), candidate.updated_at_ms)
            }
            _ => panic!("expected save"),
        };
        (write, generation, db, id, stamp)
    }

    fn m41_s8_local_eof(runtime: &AppRuntime) -> Option<WatchCheckpointWrite> {
        // This exercises the exact history handoff after the already-confirmed
        // native EOF observation; no actual decoder, quality, sharing or network action.
        let mut state = runtime.lock();
        state.room_state = RoomState::Ended;
        runtime.watch_checkpoint(&mut state, true)
    }

    fn m41_s8_other_row(runtime: &AppRuntime, media: &str) -> (String, i64) {
        let views = runtime
            .record_continue_watching(record(Some(media), "Owned separate local movie", 7000))
            .expect("synthetic local row");
        let wanted = format!("media:{media}");
        let view = views
            .iter()
            .find(|v| v.candidate.session_id == wanted)
            .expect("exact separate row");
        (wanted, view.candidate.updated_at_ms)
    }

    fn m41_s8_has(db: &MoviePartyDb, id: &str) -> bool {
        db.list_continue_watching()
            .expect("owned local rows")
            .iter()
            .any(|c| c.session_id == id)
    }

    #[test]
    fn m41_s8_unrelated_dismiss_during_b_playback_keeps_eof_work() {
        let (runtime, owner, _) = retirement_fixture(paused_retirement_snapshot(), true);
        let (a, _) = m41_s8_other_row(&runtime, "m41-s8-synthetic-a");
        let (save, generation, db, b, _) = m41_s8_local_checkpoint(&runtime);
        runtime.persist_watch_checkpoint(generation, Some(Arc::downgrade(&owner)), save);
        assert_ne!(a, b);
        assert!(m41_s8_has(&db, &a) && m41_s8_has(&db, &b));
        let views = runtime
            .dismiss_continue_watching(&a)
            .expect("dismiss only A");
        assert_eq!(views.len(), 1);
        assert!(m41_s8_has(&db, &b) && !m41_s8_has(&db, &a));
        let complete = m41_s8_local_eof(&runtime);
        let emitted = complete.is_some();
        if let Some(write) = complete {
            runtime.persist_watch_checkpoint(generation, Some(Arc::downgrade(&owner)), write);
        }
        let b_left = m41_s8_has(&db, &b);
        println!(
            "S8_A_DISMISS_BEFORE_B_EOF a_removed={} b_terminal_emitted={} b_row_retained={}",
            !m41_s8_has(&db, &a),
            emitted,
            b_left
        );
        assert!(
            !b_left,
            "unrelated A dismissal must not leave the completed B row resumable"
        );
    }

    #[test]
    fn m41_s8_unrelated_dismiss_preserves_already_emitted_b_completion() {
        let (runtime, owner, _) = retirement_fixture(paused_retirement_snapshot(), true);
        let (a, _) = m41_s8_other_row(&runtime, "m41-s8-earlier-a");
        let (save, generation, db, b, _) = m41_s8_local_checkpoint(&runtime);
        runtime.persist_watch_checkpoint(generation, Some(Arc::downgrade(&owner)), save);
        let completed = m41_s8_local_eof(&runtime).expect("confirmed B EOF before A dismissal");
        runtime
            .dismiss_continue_watching(&a)
            .expect("dismiss only A with B complete pending");
        runtime.persist_watch_checkpoint(generation, Some(Arc::downgrade(&owner)), completed);
        let b_left = m41_s8_has(&db, &b);
        println!(
            "S8_A_DISMISS_AFTER_B_EOF a_removed={} b_row_retained={}",
            !m41_s8_has(&db, &a),
            b_left
        );
        assert!(
            !b_left,
            "unrelated A deletion must not invalidate previously emitted B completion"
        );
    }

    #[test]
    fn m41_s8_control_dismissing_current_b_prevents_pending_save_resurrection() {
        let (runtime, owner, _) = retirement_fixture(paused_retirement_snapshot(), true);
        let (save, generation, db, b, _) = m41_s8_local_checkpoint(&runtime);
        // Seed this exact checkpoint as previously durable; the queued Save
        // represents the delayed duplicate allowed by the existing producer.
        if let WatchCheckpointWrite::Save { candidate, .. } = &save {
            db.upsert_continue_watching(candidate).unwrap();
        } else {
            panic!("expect save");
        }
        assert!(m41_s8_has(&db, &b));
        runtime
            .dismiss_continue_watching(&b)
            .expect("explicit current movie dismissal");
        runtime.persist_watch_checkpoint(generation, Some(Arc::downgrade(&owner)), save);
        assert!(!m41_s8_has(&db, &b));
        assert!(runtime
            .interrupted_session_record(&runtime.lock())
            .is_none());
        println!("S8_CURRENT_DISMISS_CONTROL pending save not resurrected");
    }

    #[test]
    fn m41_s8_delayed_same_b_save_cannot_revive_confirmed_eof() {
        let (runtime, owner, _) = retirement_fixture(paused_retirement_snapshot(), true);
        let (old, generation, db, b, _) = m41_s8_local_checkpoint(&runtime);
        if let WatchCheckpointWrite::Save { candidate, .. } = &old {
            db.upsert_continue_watching(candidate).unwrap();
        } else {
            panic!("expected old checkpoint");
        }
        assert!(m41_s8_has(&db, &b));
        let complete = m41_s8_local_eof(&runtime).expect("genuine B terminal");
        runtime.persist_watch_checkpoint(generation, Some(Arc::downgrade(&owner)), complete);
        assert!(!m41_s8_has(&db, &b), "positive completed deletion");
        runtime.persist_watch_checkpoint(generation, Some(Arc::downgrade(&owner)), old);
        let revived = m41_s8_has(&db, &b);
        println!(
            "S8_OLD_SAVE_AFTER_EOF removed_before_late_save=true b_revived={}",
            revived
        );
        assert!(
            !revived,
            "late same-generation B save cannot revive its completed history row"
        );
    }

    #[test]
    fn m41_s8_unrelated_dismiss_preserves_pending_b_save() {
        let (runtime, owner, _) = retirement_fixture(paused_retirement_snapshot(), true);
        let (a, _) = m41_s8_other_row(&runtime, "m41-s8-unrelated-a-before-save");
        let (save, generation, db, b, _) = m41_s8_local_checkpoint(&runtime);
        runtime.dismiss_continue_watching(&a).unwrap();
        runtime.persist_watch_checkpoint(generation, Some(Arc::downgrade(&owner)), save);
        assert!(m41_s8_has(&db, &b));
        assert!(!m41_s8_has(&db, &a));
    }

    #[test]
    fn m41_s8_retirement_persistence_checks_exact_item_and_global_clear() {
        let (runtime, _owner, _) = retirement_fixture(paused_retirement_snapshot(), true);
        let (a, _) = m41_s8_other_row(&runtime, "m41-s8-unrelated-retirement");
        let retired = {
            let mut state = runtime.lock();
            runtime.capture_retirement_history(&mut state).unwrap()
        };
        let db = retired.db.clone();
        let b = retired.candidate.session_id.clone();
        assert_ne!(a, b);
        runtime.dismiss_continue_watching(&a).unwrap();
        runtime.persist_retirement_history(retired);
        assert!(m41_s8_has(&db, &b));
        assert!(!m41_s8_has(&db, &a));
        let late = {
            let mut state = runtime.lock();
            runtime.capture_retirement_history(&mut state).unwrap()
        };
        runtime.dismiss_continue_watching(&b).unwrap();
        runtime.persist_retirement_history(late);
        assert!(!m41_s8_has(&db, &b));

        let (runtime, _owner, _) = retirement_fixture(paused_retirement_snapshot(), true);
        let prior = {
            let mut state = runtime.lock();
            runtime.capture_retirement_history(&mut state).unwrap()
        };
        let db = prior.db.clone();
        let b = prior.candidate.session_id.clone();
        runtime.clear_continue_watching().unwrap();
        runtime.persist_retirement_history(prior);
        assert!(!m41_s8_has(&db, &b));
    }

    #[test]
    fn m41_s8_record_permit_is_database_scoped_and_weak_registry_reclaims() {
        let runtime = runtime_with_db();
        let a = Arc::new(MoviePartyDb::open_in_memory().unwrap());
        let b = Arc::new(MoviePartyDb::open_in_memory().unwrap());
        let one = runtime
            .history_write_permit(&a, "exact-synthetic-record")
            .unwrap();
        let two = runtime
            .history_write_permit(&b, "exact-synthetic-record")
            .unwrap();
        {
            let mut leases = runtime.inner.history_permits.lock().unwrap();
            leases.revoke(&a, "exact-synthetic-record");
        }
        let epoch = runtime.inner.history_epoch.load(Ordering::Acquire);
        assert!(!one.active(epoch));
        assert!(two.active(epoch));
        let replacement = runtime
            .history_write_permit(&a, "exact-synthetic-record")
            .unwrap();
        assert!(replacement.active(epoch));
        drop(one);
        drop(two);
        drop(replacement);
        for i in 0..100 {
            let permit = runtime
                .history_write_permit(&a, &format!("owned-completed-{i}"))
                .unwrap();
            drop(permit);
        }
        assert!(runtime.inner.history_permits.lock().unwrap().records.len() <= 1);
    }

    #[test]
    fn m41_s8_new_genuine_same_item_view_survives_old_completed_scope() {
        let (runtime, owner, _) = retirement_fixture(paused_retirement_snapshot(), true);
        let (old, generation, db, b, _) = m41_s8_local_checkpoint(&runtime);
        if let WatchCheckpointWrite::Save { candidate, .. } = &old {
            db.upsert_continue_watching(candidate).unwrap();
        } else {
            panic!("expected save");
        }
        let finish = m41_s8_local_eof(&runtime).unwrap();
        runtime.persist_watch_checkpoint(generation, Some(Arc::downgrade(&owner)), finish);
        assert!(!m41_s8_has(&db, &b));
        let fresh = {
            let mut state = runtime.lock();
            state.room_state = RoomState::Playing;
            AppRuntime::observe_native_watch(
                &mut state,
                &owner,
                &crate::media::player::PlayerSnapshot {
                    state: PlayerState::Playing,
                    position_ms: 14000,
                    duration_ms: Some(90000),
                    ..Default::default()
                },
                true,
            );
            runtime.watch_checkpoint(&mut state, false).unwrap()
        };
        runtime.persist_watch_checkpoint(generation, Some(Arc::downgrade(&owner)), fresh);
        let current = db
            .list_continue_watching()
            .unwrap()
            .into_iter()
            .find(|c| c.session_id == b)
            .unwrap();
        assert_eq!(current.position_ms, 14000);
        runtime.persist_watch_checkpoint(generation, Some(Arc::downgrade(&owner)), old);
        let current = db
            .list_continue_watching()
            .unwrap()
            .into_iter()
            .find(|c| c.session_id == b)
            .unwrap();
        assert_eq!(current.position_ms, 14000);
    }
}
