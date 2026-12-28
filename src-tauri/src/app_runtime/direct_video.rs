use super::*;
#[cfg(feature = "mpv")]
use crate::media::direct::DirectMedia;
use crate::media::direct::{Destination, DirectError, DirectIdentity, ExactProgress};
type ProgressReporter = Box<dyn Fn(ExactProgress) + Send + Sync>;
#[cfg(feature = "mpv")]
static DIRECT_PROBES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, serde::Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectVideoView {
    pub media_id: String,
    pub title: String,
    pub duration_ms: u64,
    pub ready: bool,
    pub checking: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<ExactProgress>,
}
pub(super) struct DirectRoom {
    pub(super) expected: DirectIdentity,
    actual: Option<DirectIdentity>,
    probe_cancel: Option<Arc<AtomicBool>>,
    check_id: Option<String>,
    progress: Option<ExactProgress>,
    ticket: u64,
    checking: bool,
    pub(super) complete_local: bool,
}

impl DirectRoom {
    pub(super) fn awaiting_link(expected: DirectIdentity) -> Self {
        Self {
            expected,
            actual: None,
            probe_cancel: None,
            check_id: None,
            progress: None,
            ticket: 0,
            checking: false,
            complete_local: false,
        }
    }

    pub(super) fn vote(&self) -> Option<DirectIdentity> {
        self.actual
            .clone()
            .filter(|actual| self.expected.matches(actual))
    }

    pub(super) fn view(&self, error: bool) -> DirectVideoView {
        DirectVideoView {
            media_id: self.expected.media_id(),
            title: "Video link".to_string(),
            duration_ms: self.expected.duration_ms,
            ready: !error && self.vote().is_some(),
            checking: self.checking,
            check_id: self.check_id.clone(),
            progress: self.progress.clone(),
        }
    }
}

impl Drop for DirectRoom {
    fn drop(&mut self) {
        if let Some(cancel) = self.probe_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

pub(super) struct PreparedDirect {
    pub(super) identity: DirectIdentity,
    complete_local: bool,
    player: Arc<Mutex<dyn LocalPlayer + Send + Sync>>,
}

impl PreparedDirect {
    pub(super) fn install(self, state: &mut AppRuntimeState) {
        state.local_media_path = None;
        state.media = None;
        state.transfer = None;
        state.player_snapshot = {
            let mut guard = self.player.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(surface) = state.native_surface_handle {
                // The prepared mpv context only adopts the already-owned
                // surface identifier. It does not open an origin here.
                let _ = guard.attach_native_surface(surface);
            }
            PlayerSnapshot::from_player(&*guard)
        };
        state.sync.position_ms = state.player_snapshot.position_ms;
        state.player_tracks = None;
        state.player = Some(self.player.clone());
        state.playback.install_native(self.player);
        state
            .playback
            .set_media(playback::MediaId::new(self.identity.media_id()));
        let room = state
            .direct_video
            .as_mut()
            .expect("caller installs the direct room first");
        room.actual = Some(self.identity);
        room.complete_local = self.complete_local;
        room.probe_cancel = None;
        room.check_id = None;
        room.progress = None;
        room.checking = false;
        state.local_participant.media_ready = true;
        state.error = None;
        state.guest_source_recovery_required = false;
    }
}

async fn prepare(
    _url: String,
    _destination: Destination,
    _resume: Option<(String, u64, u64)>,
    _cancel: Arc<AtomicBool>,
    _progress: ProgressReporter,
) -> Result<PreparedDirect, String> {
    #[cfg(not(feature = "mpv"))]
    return Err(DirectError::Unsupported.to_string());
    #[cfg(feature = "mpv")]
    {
        // At most two user-requested probes across the process. Blocking DNS,
        // HTTP and libmpv preparation do not hold the room's shared lock.
        let permit = DIRECT_PROBES
            .try_acquire()
            .map_err(|_| DirectError::Superseded.to_string())?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let expected = _resume
                .as_ref()
                .and_then(|(id, _, _)| DirectIdentity::exact_digest_from_media_id(id));
            let media =
                DirectMedia::probe_reporting(&_url, _destination, expected, &_cancel, _progress)
                    .inspect_err(|error| {
                        tracing::debug!(%error, "direct source metadata refused");
                        #[cfg(test)]
                        eprintln!("P1 inspect: {error}");
                    })?;
            // v7's independent actual audio proof must fit the existing
            // initial 12s native preparation budget, conservatively counted
            // from before preparation. Legacy direct paths are unchanged.
            let master_deadline = media
                .hls_master_audio_rate()
                .map(|_| Instant::now() + Duration::from_secs(12));
            let prepared = if master_deadline.is_some() {
                MpvPlayer::prepare_direct_cancellable_until(
                    media.clone(),
                    &_cancel,
                    master_deadline,
                )
            } else {
                MpvPlayer::prepare_direct_cancellable(media.clone(), &_cancel)
            };
            let mut player = prepared.inspect_err(|error| {
                tracing::debug!(%error, "direct source preroll refused");
                #[cfg(test)]
                eprintln!("P1 decode: {error}");
            })?;
            if let Some(deadline) = master_deadline {
                // Real current paused video proof and independently decoded
                // actual AAC bytes are both required. Audio driver activation
                // is not a paused readiness oracle (C41/C42 actual negative).
                // The same private prepared source remains owned here, no
                // room/peer state or replacement player exists yet.
                if _cancel.load(Ordering::Relaxed) {
                    return Err(DirectError::Superseded);
                }
                if !player.proves_current_direct_source(&media)
                    || player.property_text("pause").as_deref() != Some("yes")
                    || player.property_text("seeking").as_deref() != Some("no")
                {
                    return Err(DirectError::Unsupported);
                }
                let epoch = player.native_frame_epoch();
                let position = player.snapshot().position_ms;
                let clock = player
                    .property_text("time-pos")
                    .ok_or(DirectError::Unsupported)?;
                if !clock
                    .parse::<f64>()
                    .is_ok_and(|v| v.is_finite() && v >= 0.0)
                {
                    return Err(DirectError::Unsupported);
                }
                media.prove_hls_master_audio_cached(&_cancel, deadline)?;
                if _cancel.load(Ordering::Relaxed) {
                    return Err(DirectError::Superseded);
                }
                if let Some(error) = media.failure() {
                    return Err(error);
                }
                if Instant::now() >= deadline
                    || !player.proves_current_direct_source(&media)
                    || player.native_frame_epoch() != epoch
                    || player.snapshot().position_ms != position
                    || player.property_text("pause").as_deref() != Some("yes")
                    || player.property_text("seeking").as_deref() != Some("no")
                    || player.property_text("time-pos").as_deref() != Some(clock.as_str())
                {
                    return Err(DirectError::Unsupported);
                }
            }
            let identity = media.identity(player.duration().ok_or(DirectError::NotSeekable)?);
            if !identity.valid() || !media.timeline_matches(identity.duration_ms) {
                return Err(DirectError::NotSeekable);
            }
            if let Some((media_id, duration, position)) = _resume {
                if identity.media_id() != media_id
                    || identity.duration_ms.abs_diff(duration) > 150
                    || position >= identity.duration_ms
                {
                    return Err(DirectError::Mismatch);
                }
                if position > 0 {
                    player.verify_direct_seek(position)?;
                }
            }
            if _cancel.load(Ordering::Relaxed) {
                return Err(DirectError::Superseded);
            }
            Ok(PreparedDirect {
                complete_local: media.completely_cached(),
                identity,
                player: Arc::new(Mutex::new(player)),
            })
        })
        .await
        .map_err(|_| DirectError::Connection.to_string())?
        .map_err(|error: DirectError| error.to_string())
    }
}

impl AppRuntime {
    pub(crate) fn resolve_link_capability(
        &self,
        url: &str,
        intent: crate::providers::link_capability::LinkIntent,
        scope: Option<&crate::providers::link_capability::RoomLinkScope>,
        context: Option<&str>,
    ) -> crate::providers::link_capability::LinkDecision {
        use crate::providers::link_capability::{
            decide, decide_official_title, unavailable_context, LinkIntent,
        };
        if intent == LinkIntent::OfficialExternal {
            let decision = decide_official_title(url, context);
            if !decision.permits(crate::providers::link_capability::LinkAction::OpenExternal) {
                return decision;
            }
            return self
                .with_official_browsing(true, || Ok(self.visible_handoff(decision)))
                .unwrap_or_else(|_| unavailable_context());
        }
        let expected = {
            let state = self.lock();
            match intent {
                LinkIntent::DirectResume => {
                    let Some(media_id) = state
                        .continue_watching
                        .iter()
                        .find(|r| {
                            r.can_resume
                                && r.candidate.source_kind == "directVideo"
                                && context == Some(r.candidate.session_id.as_str())
                        })
                        .and_then(|r| r.candidate.media_id.as_deref())
                    else {
                        return unavailable_context();
                    };
                    let Some(version) = DirectIdentity::version_for_media_id(media_id) else {
                        return unavailable_context();
                    };
                    Some(version)
                }
                LinkIntent::DirectRoom => {
                    if !Self::has_live_room(&state) {
                        return unavailable_context();
                    }
                    let Some(room) = state.direct_video.as_ref() else {
                        return unavailable_context();
                    };
                    if !scope.is_some_and(|s| {
                        s.session_generation == state.session_generation
                            && s.media_id.as_deref() == Some(&room.expected.media_id())
                    }) {
                        return unavailable_context();
                    }
                    Some(room.expected.version)
                }
                LinkIntent::ManualRoom
                    if !Self::has_live_room(&state)
                        || state.provider.mode != MANUAL_WEBSITE
                        || state.privacy_mode
                        || !scope.is_some_and(|s| {
                            s.session_generation == state.session_generation && s.media_id.is_none()
                        }) =>
                {
                    return unavailable_context()
                }
                _ => None,
            }
        };
        let decision = decide(url, intent, expected);
        if intent == LinkIntent::ManualRoom {
            self.visible_handoff(decision)
        } else {
            decision
        }
    }

    pub(crate) async fn create_owned_direct(
        &self,
        attempt: &creation_tx::OwnedPartyCreation,
        url: String,
        resume_id: Option<String>,
    ) -> Result<AppSnapshot, String> {
        let resume = resume_id
            .as_deref()
            .map(|id| self.direct_resume_candidate(id))
            .transpose()?;
        use crate::providers::link_capability::{decide, LinkAction, LinkIntent};
        let intent = if resume.is_some() {
            LinkIntent::DirectResume
        } else {
            LinkIntent::HostPaste
        };
        let expected = resume
            .as_ref()
            .and_then(|(id, _, _)| DirectIdentity::version_for_media_id(id));
        decide(&url, intent, expected).require(LinkAction::CheckDirect)?;
        self.create_direct_with_destination(attempt, url, Destination::default(), resume)
            .await
    }

    pub(super) async fn create_direct_with_destination(
        &self,
        attempt: &creation_tx::OwnedPartyCreation,
        url: String,
        destination: Destination,
        resume: Option<(String, u64, u64)>,
    ) -> Result<AppSnapshot, String> {
        let runtime = self.clone();
        let owner = attempt.clone();
        let direct = prepare(
            url,
            destination,
            resume,
            attempt.cancellation(),
            Box::new(move |progress| {
                runtime.record_creation_verification(&owner, Some(progress));
            }),
        )
        .await;
        self.record_creation_verification(attempt, None);
        let direct = direct?;
        self.create_local_party_checked(
            None,
            false,
            None,
            None,
            Some(attempt),
            None,
            SupplementalRoomSource::Direct(direct),
        )
        .await
    }

    fn record_creation_verification(
        &self,
        owner: &creation_tx::OwnedPartyCreation,
        progress: Option<ExactProgress>,
    ) {
        let snap = {
            let mut state = self.lock();
            let generation = state.session_generation;
            if !state
                .room_creation
                .record_direct_progress(owner, generation, progress)
            {
                return;
            }
            snapshot_from_state(&state)
        };
        self.inner.emit(snap);
    }

    pub(crate) fn cancel_direct_check(&self, check_id: &str) -> Result<AppSnapshot, String> {
        let snap = {
            let mut state = self.lock();
            let direct = state
                .direct_video
                .as_mut()
                .filter(|room| room.checking && room.check_id.as_deref() == Some(check_id))
                .ok_or_else(|| DirectError::Superseded.to_string())?;
            // Retire only this candidate; a previously verified decoder/vote
            // continues to belong to the same room.
            if let Some(cancel) = direct.probe_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
            }
            direct.ticket = direct.ticket.wrapping_add(1);
            direct.checking = false;
            direct.check_id = None;
            direct.progress = None;
            snapshot_from_state(&state)
        };
        self.inner.emit_ref(&snap);
        Ok(snap)
    }

    pub(crate) async fn supply_direct_video(
        &self,
        url: String,
        scope: &crate::providers::link_capability::RoomLinkScope,
    ) -> Result<AppSnapshot, String> {
        use crate::providers::link_capability::{LinkAction, LinkIntent};
        self.resolve_link_capability(&url, LinkIntent::DirectRoom, Some(scope), None)
            .require(LinkAction::CheckDirect)?;
        self.supply_direct_prepared_scoped(url, Destination::default(), Some(scope), prepare)
            .await
    }

    #[cfg(test)]
    pub(super) async fn supply_direct_with_destination(
        &self,
        url: String,
        destination: Destination,
    ) -> Result<AppSnapshot, String> {
        self.supply_direct_prepared(url, destination, prepare).await
    }
    #[cfg(test)]
    async fn supply_direct_prepared<F, Fut>(
        &self,
        url: String,
        destination: Destination,
        prepare: F,
    ) -> Result<AppSnapshot, String>
    where
        F: FnOnce(
            String,
            Destination,
            Option<(String, u64, u64)>,
            Arc<AtomicBool>,
            ProgressReporter,
        ) -> Fut,
        Fut: std::future::Future<Output = Result<PreparedDirect, String>>,
    {
        self.supply_direct_prepared_scoped(url, destination, None, prepare)
            .await
    }
    async fn supply_direct_prepared_scoped<F, Fut>(
        &self,
        url: String,
        destination: Destination,
        scope: Option<&crate::providers::link_capability::RoomLinkScope>,
        prepare: F,
    ) -> Result<AppSnapshot, String>
    where
        F: FnOnce(
            String,
            Destination,
            Option<(String, u64, u64)>,
            Arc<AtomicBool>,
            ProgressReporter,
        ) -> Fut,
        Fut: std::future::Future<Output = Result<PreparedDirect, String>>,
    {
        let (room_gen, ticket, expected, position, intent, committed, cancel) = {
            let mut state = self.lock();
            if !Self::has_live_room(&state)
                || state.pending_operation_id.is_some()
                || state.commit_scheduled_for.is_some()
                || matches!(
                    state.room_state,
                    RoomState::Playing | RoomState::Pausing | RoomState::Seeking
                )
            {
                return Err(DirectError::Superseded.to_string());
            }
            let position = state.sync.position_ms;
            let generation = state.session_generation;
            if let Some(scope) = scope {
                if scope.session_generation != generation
                    || !state
                        .direct_video
                        .as_ref()
                        .is_some_and(|d| scope.media_id.as_deref() == Some(&d.expected.media_id()))
                {
                    return Err(DirectError::Superseded.to_string());
                }
            }
            let direct = state
                .direct_video
                .as_mut()
                .ok_or_else(|| DirectError::Superseded.to_string())?;
            if direct.checking {
                return Err(DirectError::Superseded.to_string());
            }
            direct.ticket = direct.ticket.wrapping_add(1);
            direct.checking = true;
            direct.check_id = Some(uuid::Uuid::now_v7().to_string());
            direct.progress = None;
            let ticket = direct.ticket;
            let expected = direct.expected.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            direct.probe_cancel = Some(cancel.clone());
            self.inner.emit(snapshot_from_state(&state));
            (
                generation,
                ticket,
                expected,
                position,
                PlaybackIntentScope::capture(&state),
                state.last_committed_operation_id.clone(),
                cancel,
            )
        };
        let runtime = self.clone();
        let reporter = Box::new(move |progress| {
            let snap = {
                let mut state = runtime.lock();
                if state.session_generation != room_gen {
                    return;
                }
                let Some(room) = state
                    .direct_video
                    .as_mut()
                    .filter(|room| room.checking && room.ticket == ticket)
                else {
                    return;
                };
                room.progress = Some(progress);
                snapshot_from_state(&state)
            };
            runtime.inner.emit(snap);
        });
        let prepared = prepare(
            url,
            destination,
            Some((
                expected.media_id(),
                expected.duration_ms,
                position.min(expected.duration_ms.saturating_sub(1)),
            )),
            cancel,
            reporter,
        )
        .await;
        let (old, replacement, recovered, snap) = {
            let mut state = self.lock();
            if room_gen != state.session_generation
                || state
                    .direct_video
                    .as_ref()
                    .is_none_or(|direct| direct.ticket != ticket)
            {
                return Err(DirectError::Superseded.to_string());
            }
            let superseded = !intent.owns(&state)
                || state.pending_operation_id.is_some()
                || state.commit_scheduled_for.is_some()
                || state.last_committed_operation_id != committed
                || state.sync.position_ms != position;
            let playing = matches!(
                state.room_state,
                RoomState::Playing | RoomState::Pausing | RoomState::Seeking
            );
            let direct = state.direct_video.as_mut().expect("current direct room");
            direct.checking = false;
            direct.probe_cancel = None;
            direct.check_id = None;
            direct.progress = None;
            if superseded || playing {
                self.inner.emit(snapshot_from_state(&state));
                return Err(DirectError::Superseded.to_string());
            }
            let prepared = match prepared {
                Ok(value) if expected.matches(&value.identity) => value,
                result => {
                    // Keep a healthy existing source. A refused replacement
                    // does not change the room, the compatibility vote or call.
                    let message = result
                        .err()
                        .unwrap_or_else(|| DirectError::Mismatch.to_string());
                    self.inner.emit(snapshot_from_state(&state));
                    return Err(message);
                }
            };
            let recovered = state.player_snapshot.error_message.is_some();
            let old = state.player.take();
            let replacement = prepared.player.clone();
            // Retire only commands for the old decoder, not room/call/chat.
            state.playback_intent_epoch = state.playback_intent_epoch.wrapping_add(1);
            state.last_committed_operation_id = None;
            state.pending_operation_id = None;
            state.pending_operation_kind = None;
            state.commit_scheduled_for = None;
            state.committed_playback = None;
            prepared.install(&mut state);
            let snap = snapshot_from_state(&state);
            (old, replacement, recovered, snap)
        };
        if let Some(old) = old {
            // This can tear down a currently buffering decoder. Never do it
            // within the room lock or on the UI thread.
            tokio::task::spawn_blocking(move || {
                old.lock().unwrap_or_else(|p| p.into_inner()).close();
            });
        }
        self.spawn_player_event_loop();
        self.spawn_player_render_loop();
        self.inner.emit_ref(&snap);
        if recovered {
            return Ok(self.report_player_buffer_status(
                Some((room_gen, &replacement)),
                snap.player.position_ms,
                snap.buffer.guest_buffer_ahead_ms,
                false,
            ));
        }
        Ok(snap)
    }
}

#[cfg(all(test, feature = "mpv", target_os = "macos"))]
mod tests {
    use super::*;
    use crate::media::direct::fixtures::Origin;
    use crate::network::quic::ServerResponse;

    struct FixtureDirectory(PathBuf, Option<std::ffi::OsString>);
    impl FixtureDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("movie-party-p1-{}", Uuid::now_v7()));
            std::fs::create_dir_all(&path).unwrap();
            let previous = std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK");
            std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
            Self(path, previous)
        }

        fn runtime(&self, name: &str) -> AppRuntime {
            self.runtime_with_store(name, Arc::new(crate::secure::FakeKeyStore::new()))
        }

        fn runtime_with_store(
            &self,
            name: &str,
            store: Arc<crate::secure::FakeKeyStore>,
        ) -> AppRuntime {
            let app = AppRuntime::new_with_key_store_for_test(store);
            app.init_db_at(Some(self.0.join(format!("{name}.sqlite"))))
                .expect("fixture must have a verified local profile");
            app.init_cache_root_for_test(self.0.join(format!("{name}-cache")));
            app
        }
    }
    impl Drop for FixtureDirectory {
        fn drop(&mut self) {
            match &self.1 {
                Some(previous) => std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", previous),
                None => std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK"),
            }
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn m41e_registered_retention_never_removes_replacement_or_unregistered_storage() {
        use crate::media::cache::SparseCache;
        let f = FixtureDirectory::new();
        // Relaunch the same simulated OS account; distinct test peers still get distinct stores.
        let store = Arc::new(crate::secure::FakeKeyStore::new());
        let runtime = f.runtime_with_store("retention", store.clone());
        let source = f.0.join("owned.bin");
        std::fs::write(&source, b"verified owned bytes").unwrap();
        let manifest = crate::media::manifest::build_manifest(&source).unwrap();
        let root = runtime.cache_root().unwrap();
        let mut cache = SparseCache::open(&root, manifest.clone()).unwrap();
        cache.write_chunk(0, b"verified owned bytes").unwrap();
        runtime
            .register_cached_media(
                &manifest.media_id,
                &manifest.filename,
                manifest.file_size,
                &manifest.full_hash,
            )
            .unwrap();
        drop(cache);
        runtime.retention_keep(&manifest.media_id).unwrap();
        drop(runtime);
        let runtime = f.runtime_with_store("retention", store);
        assert_eq!(runtime.list_cached_media().unwrap().len(), 1);
        let dir = root.join(&manifest.media_id);
        let displaced = root.join("displaced-fixture");
        std::fs::rename(&dir, &displaced).unwrap();
        std::fs::create_dir(&dir).unwrap();
        let sentinel = dir.join("unrelated.bin");
        std::fs::write(&sentinel, b"unrelated replacement volume").unwrap();
        assert!(
            runtime.retention_remove(&manifest.media_id).is_err(),
            "replacement directory must not be deleted"
        );
        assert_eq!(
            std::fs::read(&sentinel).unwrap(),
            b"unrelated replacement volume"
        );
        assert_eq!(runtime.list_cached_media().unwrap().len(), 1);
        assert!(
            !dir.join(".cache-writer.lock").exists(),
            "must not write lease to unknown storage"
        );
        std::fs::remove_file(&sentinel).unwrap();
        std::fs::remove_dir(&dir).unwrap();
        std::fs::rename(&displaced, &dir).unwrap();
        // Missing mount must preserve registry/bytes; after reconnect a real
        // registered Save As works, and refuses to replace its destination.
        let parked = f.0.join("parked-cache-volume");
        let exported = f.0.join("saved-owner-copy.bin");
        std::fs::rename(&root, &parked).unwrap();
        assert!(runtime.retention_remove(&manifest.media_id).is_err());
        assert!(runtime
            .retention_save_as(&manifest.media_id, &exported)
            .is_err());
        assert!(!exported.exists());
        assert_eq!(runtime.list_cached_media().unwrap().len(), 1);
        std::fs::rename(parked, &root).unwrap();
        runtime
            .retention_save_as(&manifest.media_id, &exported)
            .unwrap();
        assert_eq!(std::fs::read(&exported).unwrap(), b"verified owned bytes");
        assert!(runtime
            .retention_save_as(&manifest.media_id, &exported)
            .is_err());
        let unknown = dir.join("unrelated.bin");
        std::fs::write(&unknown, b"not part of this cache").unwrap();
        assert!(runtime.retention_remove(&manifest.media_id).is_err());
        assert_eq!(std::fs::read(&unknown).unwrap(), b"not part of this cache");
        assert_eq!(runtime.list_cached_media().unwrap().len(), 1);
        std::fs::remove_file(unknown).unwrap();
        runtime.retention_remove(&manifest.media_id).unwrap();
        assert!(!dir.exists());
        assert!(runtime.list_cached_media().unwrap().is_empty());
        assert_eq!(std::fs::read(&source).unwrap(), b"verified owned bytes");
    }
    #[test]
    fn f09_owned_retention_save_remove_leaves_other_registrations_during_reads() {
        use crate::media::cache::SparseCache;
        let f = FixtureDirectory::new();
        let runtime = f.runtime("f09-retention");
        let bytes = b"owned, independently verified Movie Party cache";
        let source = f.0.join("f09-owned.bin");
        let saved = f.0.join("f09-exported.bin");
        std::fs::write(&source, bytes).unwrap();
        let manifest = crate::media::manifest::build_manifest(&source).unwrap();
        let root = runtime.cache_root().unwrap();
        let dir = root.join(&manifest.media_id);
        let mut cache = SparseCache::open(&root, manifest.clone()).unwrap();
        cache.write_chunk(0, bytes).unwrap();
        drop(cache);
        runtime
            .register_cached_media(
                &manifest.media_id,
                &manifest.filename,
                manifest.file_size,
                &manifest.full_hash,
            )
            .unwrap();
        let db = runtime.lock().db.clone().unwrap();
        for n in 0..256 {
            db.upsert_cache_entry(&crate::storage::sqlite::StoredCacheEntry {
                media_id: format!("f09-known-unrelated-{n:03}"),
                filename: format!("unrelated-{n:03}.mp4"),
                file_size: n,
                full_hash: "owned-unrelated".into(),
                cache_root: root.to_string_lossy().into_owned(),
                bytes_available: n,
                created_at_ms: 0,
            })
            .unwrap();
        }
        let before = db.cache_entry("f09-known-unrelated-253").unwrap().unwrap();
        let rendezvous = std::sync::Barrier::new(2);
        let finished = std::sync::atomic::AtomicBool::new(false);
        let overlaps = std::thread::scope(|s| {
            let reader = s.spawn(|| {
                rendezvous.wait();
                let mut checks = 0;
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
                while !finished.load(std::sync::atomic::Ordering::Acquire)
                    && std::time::Instant::now() < deadline
                {
                    let row = db.cache_entry("f09-known-unrelated-253").unwrap().unwrap();
                    assert_eq!(row.filename, before.filename);
                    assert_eq!(row.full_hash, before.full_hash);
                    assert_eq!(row.file_size, before.file_size);
                    checks += 1;
                    std::thread::yield_now();
                }
                checks
            });
            rendezvous.wait();
            let result = runtime.retention_save_as(&manifest.media_id, &saved);
            let removal = runtime.retention_remove(&manifest.media_id);
            finished.store(true, std::sync::atomic::Ordering::Release);
            assert_eq!(result.unwrap(), saved);
            removal.unwrap();
            reader.join().unwrap()
        });
        assert!(overlaps > 0, "owned reads must overlap cache actions");
        println!("F09_OWNED_RETENTION concurrent_reads={overlaps}");
        assert_eq!(std::fs::read(&saved).unwrap(), bytes);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert!(!dir.exists());
        assert!(db.cache_entry(&manifest.media_id).unwrap().is_none());
        assert_eq!(db.list_cache_entries().unwrap().len(), 256);
        let untouched = db.cache_entry(&before.media_id).unwrap().unwrap();
        assert_eq!(untouched.filename, before.filename);
        assert_eq!(untouched.full_hash, before.full_hash);
    }

    async fn check(label: &str, predicate: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(8), async {
            while !predicate() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("did not observe {label}"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn m41e_rapid_owned_creation_cancel_twenty_and_guest_stale_check_retires_exactly() {
        let _guard = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let f = FixtureDirectory::new();
        let host = f.runtime("rapid-host");
        let guest = f.runtime("rapid-guest");
        let bytes = crate::media::direct::performance::padded_clip();
        use sha2::{Digest, Sha256};
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let origin = Origin::start(bytes.clone(), r#""rapid""#, false);
        let url = format!("{}#sha256={digest}", origin.url("/content"));
        use crate::providers::link_capability::{LinkAction, LinkIntent, RoomLinkScope};
        let blocked_id = "ffff0000000000000000000000000001";
        let blocked = host.begin_owned_creation(blocked_id).unwrap();
        let before_calls = origin.calls();
        assert!(host
            .create_owned_direct(&blocked, "https://cinejoy.pk/synthetic.mp4".into(), None)
            .await
            .unwrap_err()
            .contains("not an approved source"));
        host.cancel_owned_creation(blocked_id);
        assert_eq!(origin.calls(), before_calls);
        assert!(host.player_handle_for_test().is_none());
        assert_eq!(DIRECT_PROBES.available_permits(), 2);
        let begun = Instant::now();
        let mut pending = Vec::new();
        let mut peak = 0;
        for i in 0..20u32 {
            let id = format!("{i:032x}");
            let attempt = host.begin_owned_creation(&id).unwrap();
            let runtime = host.clone();
            let owned_url = url.clone();
            let route = origin.route();
            pending.push(tokio::spawn(async move {
                runtime
                    .create_direct_with_destination(&attempt, owned_url, route, None)
                    .await
            }));
            tokio::time::sleep(Duration::from_millis(8)).await;
            peak = peak.max(2 - DIRECT_PROBES.available_permits());
            host.cancel_owned_creation(&id);
        }
        for task in pending {
            assert!(tokio::time::timeout(Duration::from_secs(8), task)
                .await
                .unwrap()
                .unwrap()
                .is_err());
        }
        assert!(peak <= 2 && peak > 0);
        assert_eq!(DIRECT_PROBES.available_permits(), 2);
        assert!(host.snapshot().direct_verification.is_none());
        assert!(host.player_handle_for_test().is_none());
        let clean = host.debug_session_owned();
        assert!(
            !clean.player_owned
                && !clean.player_event_worker_owned
                && !clean.transfer_worker_owned
                && !clean.range_server_owned
        );
        let id = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
        let attempt = host.begin_owned_creation(id).unwrap();
        let created = host
            .create_direct_with_destination(&attempt, url, origin.route(), None)
            .await
            .unwrap();
        assert!(created.direct_video.as_ref().unwrap().ready);
        let actual_host = host.player_handle_for_test().unwrap();
        guest
            .join_party(created.room.invite_code.unwrap())
            .await
            .unwrap();

        let current = guest.snapshot();
        let owned = RoomLinkScope {
            session_generation: current.session_generation,
            media_id: current.direct_video.as_ref().map(|d| d.media_id.clone()),
        };
        let stale_room = RoomLinkScope {
            session_generation: current.session_generation.wrapping_add(1),
            media_id: owned.media_id.clone(),
        };
        let stale_source = RoomLinkScope {
            session_generation: current.session_generation,
            media_id: Some("direct-v3:other".into()),
        };
        let synthetic = "https://owned.example/fixture.mp4";
        assert!(guest
            .resolve_link_capability(synthetic, LinkIntent::DirectRoom, Some(&owned), None)
            .permits(LinkAction::CheckDirect));
        for stale in [&stale_room, &stale_source] {
            assert!(!guest
                .resolve_link_capability(synthetic, LinkIntent::DirectRoom, Some(stale), None)
                .permits(LinkAction::CheckDirect));
            assert!(guest
                .supply_direct_video(synthetic.into(), stale)
                .await
                .is_err());
            let refused = guest
                .supply_direct_prepared_scoped(
                    synthetic.into(),
                    Destination::default(),
                    Some(stale),
                    |_, _, _, _, _| async { panic!("stale first arrival reached prepare") },
                )
                .await;
            assert!(refused.is_err());
        }
        assert!(guest
            .supply_direct_video("https://cinejoy.pk/synthetic.mp4".into(), &owned)
            .await
            .unwrap_err()
            .contains("not an approved source"));
        assert!(!guest.snapshot().direct_video.unwrap().checking);
        assert!(guest.player_handle_for_test().is_none());

        // Keep an old candidate's last progress callback pending across its
        // exact opaque cancellation and a genuinely verified new candidate.
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        let g = guest.clone();
        let old = tokio::spawn(async move {
            g.supply_direct_prepared(
                "unused://synthetic-check".into(),
                Destination::default(),
                move |_, _, _, cancel, report| async move {
                    let progress = ExactProgress {
                        total_bytes: 10,
                        verified_bytes: 1,
                        elapsed_ms: 1,
                        estimated_seconds: 1,
                        measured_bytes_per_second: 1000,
                        playlist_index: None,
                    };
                    report(progress.clone());
                    let _ = started.send(());
                    let _ = wait.await;
                    assert!(cancel.load(Ordering::Relaxed));
                    report(progress);
                    Err(DirectError::Superseded.to_string())
                },
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(3), ready)
            .await
            .unwrap()
            .unwrap();
        let view = guest.snapshot().direct_video.unwrap();
        assert_eq!(view.progress.as_ref().unwrap().verified_bytes, 1);
        assert!(guest.cancel_direct_check("not-this-id").is_err());
        let old_id = view.check_id.unwrap();
        guest.cancel_direct_check(&old_id).unwrap();
        let fresh = Origin::start(bytes, r#""authorized-other-origin""#, false);
        let verified = guest
            .supply_direct_with_destination(fresh.url("/content"), fresh.route())
            .await
            .unwrap();
        assert!(verified.direct_video.as_ref().unwrap().ready);
        let actual_guest = guest.player_handle_for_test().unwrap();
        assert!(guest.cancel_direct_check(&old_id).is_err());
        release.send(()).unwrap();
        assert!(old.await.unwrap().is_err());
        assert_eq!(guest.player_handle_for_test(), Some(actual_guest));
        assert!(guest.snapshot().direct_video.unwrap().progress.is_none());
        assert_eq!(host.player_handle_for_test(), Some(actual_host));
        assert_eq!(DIRECT_PROBES.available_permits(), 2);
        guest.leave_party();
        host.leave_party();
        for app in [&host, &guest] {
            let stopped = app.debug_session_owned();
            assert!(
                !stopped.player_owned
                    && !stopped.player_event_worker_owned
                    && !stopped.transfer_worker_owned
                    && !stopped.range_server_owned
            );
        }
        eprintln!("M41E 20 rapid actual creation probes, peak permits {peak}/2, total {}ms; exact guest cancellation/replacement retained one decoder and teardown returned zero owned workers",begun.elapsed().as_millis());
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn p1_real_party_independent_origins_ready_play_pause_seek_chat_call_and_rejoin() {
        let input = std::env::var_os("MP_RENDITION_SOURCE")
            .and_then(|path| std::fs::read(path).ok())
            .unwrap_or_else(|| Origin::CLIP.to_vec());
        verify_direct_room(input).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn direct_webm_party_independent_origins_ready_play_pause_seek_chat_call_and_rejoin() {
        verify_direct_room(Origin::WEBM.to_vec()).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn m41c_authenticated_readiness_round_rejects_old_ballots_and_pending_receipts() {
        let f = FixtureDirectory::new();
        let host = f.runtime("host-round");
        let guest = f.runtime("guest-round");
        host.set_party_uplink_bps(Some(200_000_000));
        let path = f.0.join("scope.mp4");
        std::fs::write(&path, Origin::CLIP).unwrap();
        let invite = host
            .create_local_party_at(Some(path.to_string_lossy().into_owned()), false, None)
            .await
            .unwrap()
            .room
            .invite_code
            .unwrap();
        guest.join_party(invite.clone()).await.unwrap();
        let (client, source, room) = {
            let s = host.lock();
            (
                guest.lock().client.clone().unwrap(),
                AppRuntime::ballot_source(&s).unwrap(),
                s.credentials.as_ref().unwrap().room_id.clone(),
            )
        };
        assert_eq!(guest.lock().guest_ready_round, Some(0));
        check("guest owns selected scoped media", || {
            AppRuntime::ballot_source(&guest.lock()).as_ref() == Some(&source)
        })
        .await;
        {
            let mut s = guest.lock();
            s.screen = "READY_CHECK".into();
            s.ready_phase = "waitingForMedia";
        }
        let seq = {
            let mut s = host.lock();
            AppRuntime::send_host_event(
                &mut s,
                QuicServerEvent::CoordinatorStateUpdate {
                    host_ready: false,
                    guest_ready: false,
                    coordinator_play_state: "LOBBY".into(),
                    buffer_ahead_ms: 0,
                    readiness_round: Some(quic::ReadinessRound::default()),
                },
            );
            let seq = s.sync_coordinator.lock().unwrap().coordinator_event_seq;
            seq
        };
        check("ordinary initial Lobby delivered", || {
            guest
                .lock()
                .sync_coordinator
                .lock()
                .unwrap()
                .last_peer_seq_received()
                >= seq
        })
        .await;
        assert_eq!(guest.snapshot().screen, "READY_CHECK");
        let old = quic::ReadinessBallot {
            revision: client.reserve_ready_revision(),
            round: None,
            room: room.clone(),
            source: source.clone(),
            ready: true,
            adapter_ready: true,
            buffer_ms: Some(6500),
            complete_tail: false,
            direct: None,
        };
        assert!(
            client.send_scoped_ready(&old).await.unwrap(),
            "old initial wire peer remains compatible"
        );
        host.back_to_lobby(); // actual authenticated retreat even while initially Lobby
        check("exact explicit retreat delivered", || {
            guest.lock().guest_ready_round == Some(1)
        })
        .await;
        assert_eq!(guest.snapshot().screen, "LOBBY");
        assert_eq!(guest.snapshot().ready_vote, "retracted");
        assert!(!host.lock().peers.iter().next().unwrap().media_ready);
        assert!(
            !client.send_scoped_ready(&old).await.unwrap(),
            "old admitted ballot receipt must not revive after retraction"
        );
        let unbound_late = quic::ReadinessBallot {
            revision: client.reserve_ready_revision(),
            ..old.clone()
        };
        assert!(!client.send_scoped_ready(&unbound_late).await.unwrap());
        let prior_round_late = quic::ReadinessBallot {
            round: Some(0),
            revision: client.reserve_ready_revision(),
            ..old.clone()
        };
        assert!(!client.send_scoped_ready(&prior_round_late).await.unwrap());
        let fresh = quic::ReadinessBallot {
            round: Some(1),
            revision: client.reserve_ready_revision(),
            ..old
        };
        assert!(client.send_scoped_ready(&fresh).await.unwrap());
        assert!(
            client.send_scoped_ready(&fresh).await.unwrap(),
            "same current idempotent ballot"
        );
        assert!(host.lock().peers.iter().next().unwrap().media_ready);
        // A late round for another source is not permission to close the
        // actual current source's preparation. New correct round is recorded.
        {
            let mut s = guest.lock();
            s.screen = "READY_CHECK".into();
            s.ready_phase = "waitingForMedia";
            assert!(!AppRuntime::observe_readiness_round(
                &mut s,
                &quic::ReadinessRound {
                    number: 0,
                    source: Some(source.clone())
                }
            ));
            assert!(AppRuntime::observe_readiness_round(
                &mut s,
                &quic::ReadinessRound {
                    number: 2,
                    source: Some("retired-source".into())
                }
            ));
            assert_eq!(s.screen, "READY_CHECK");
            // Restore the current authenticated round through an actual new
            // seat, not an arbitrary host grant in this fixture.
        }
        guest.leave_party();
        guest.join_party(invite).await.unwrap();
        assert_eq!(guest.lock().guest_ready_round, Some(1));
        let new_client = guest.lock().client.clone().unwrap();
        let prior_seat = quic::ReadinessBallot {
            revision: client.reserve_ready_revision(),
            ..fresh.clone()
        };
        assert!(!matches!(
            client.send_scoped_ready(&prior_seat).await,
            Ok(true)
        ));
        assert!(new_client
            .send_scoped_ready(&quic::ReadinessBallot {
                revision: new_client.reserve_ready_revision(),
                ..fresh
            })
            .await
            .unwrap());
        // Lost first response while the real scoped Ready request was admitted:
        // a later host retreat must fence the asynchronous retry/receipt.
        check("replacement owns media", || {
            AppRuntime::ballot_source(&guest.lock()).as_ref() == Some(&source)
                && guest.player_handle_for_test().is_some()
        })
        .await;
        {
            let mut state = guest.lock();
            state.ready_delivery_test = (true, 0);
        }
        guest.set_ready();
        check("first genuine scoped Ready response withheld", || {
            guest.lock().ready_delivery_test.1 > 0
        })
        .await;
        host.back_to_lobby();
        check("fresh authenticated retreat", || {
            guest.lock().guest_ready_round == Some(2)
        })
        .await;
        tokio::time::sleep(Duration::from_millis(550)).await;
        assert_eq!(guest.snapshot().ready_vote, "retracted");
        assert!(!host.lock().peers.iter().next().unwrap().media_ready);
        host.leave_party();
        guest.leave_party();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn m41g_current_recovery_clock_controls_the_actual_ready_projection() {
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let f = FixtureDirectory::new();
        let host = f.runtime("clock-host");
        let guest = f.runtime("clock-guest");
        assert!(!host.snapshot().participants[0].connected);
        assert!(!guest.snapshot().participants[0].connected);
        host.set_display_name("Fixture Host");
        guest.set_display_name("Fixture Guest");
        let path = f.0.join("clock-scope.mp4");
        std::fs::write(&path, Origin::CLIP).unwrap();
        let invite = host
            .create_local_party_at(Some(path.to_string_lossy().into_owned()), false, None)
            .await
            .unwrap()
            .room
            .invite_code
            .unwrap();
        assert!(host.snapshot().participants[0].connected);
        guest.join_party(invite).await.unwrap();
        assert!(guest.snapshot().participants[0].connected);
        // Only this synthetic guest's calibration worker is retired, so the
        // real authenticated Ready can arrive before any new clock receipt.
        let task = guest.lock().calibration_task.take().unwrap();
        task.abort();
        let _ = task.await;
        let client = guest.lock().client.clone().unwrap();
        let device = guest.snapshot().participants[0].id.clone();
        let (room, source, seat) = {
            let mut state = host.lock();
            state.recovery_clock_required = true;
            state.recovery_clock_seats.remove(&device);
            (
                state.credentials.as_ref().unwrap().room_id.clone(),
                AppRuntime::ballot_source(&state).unwrap(),
                state
                    .member_control
                    .as_ref()
                    .unwrap()
                    .current_seat(&device)
                    .unwrap(),
            )
        };
        host.set_ready();
        let ballot = quic::ReadinessBallot {
            revision: client.reserve_ready_revision(),
            round: Some(0),
            room,
            source,
            ready: true,
            adapter_ready: true,
            buffer_ms: Some(6500),
            complete_tail: false,
            direct: None,
        };
        assert!(client.send_scoped_ready(&ballot).await.unwrap());
        assert_eq!(
            AppRuntime::roster_evidence(&host.lock()).0,
            vec!["Fixture Guest"]
        );
        let blocked = host.snapshot();
        assert_eq!(blocked.ready_vote, "accepted");
        assert_eq!(
            blocked.participants.iter().filter(|p| p.connected).count(),
            2
        );
        assert!(blocked.participants[0].media_ready);
        assert!(
            !blocked
                .participants
                .iter()
                .find(|p| p.id == device)
                .unwrap()
                .media_ready,
            "an accepted ballot without the exact recovery clock must not enable Start"
        );
        assert_eq!(
            host.host_play().error.as_deref(),
            Some("MP-SYNC-004 waiting for Fixture Guest to be ready")
        );
        assert!(matches!(
            client
                .send_clock_result(0, 100, 3, "insufficient")
                .await
                .unwrap(),
            ServerResponse::ClockResultAck { accepted: false }
        ));
        assert!(!host.lock().recovery_clock_seats.contains_key(&device));
        assert!(
            !host
                .snapshot()
                .participants
                .iter()
                .find(|p| p.id == device)
                .unwrap()
                .media_ready
        );
        let mut samples = Vec::new();
        for probe_id in 0..8 {
            samples.push(client.clock_probe(probe_id, monotonic_us()).await.unwrap());
        }
        let estimate = clock::estimate_offset(&samples).unwrap();
        assert!(matches!(
            client
                .send_clock_result(
                    estimate.offset_to_host_us,
                    clock::p95_rtt_us(&samples).unwrap(),
                    samples.len() as u64,
                    &format!("{:?}", estimate.quality)
                )
                .await
                .unwrap(),
            ServerResponse::ClockResultAck { accepted: true }
        ));
        assert_eq!(
            host.lock().recovery_clock_seats.get(&device).copied(),
            Some(seat)
        );
        assert!(AppRuntime::roster_evidence(&host.lock()).0.is_empty());
        let current = host.snapshot();
        assert_eq!(
            current.participants.iter().filter(|p| p.connected).count(),
            2
        );
        assert!(current.participants.iter().all(|p| p.media_ready));
        assert!(
            current
                .participants
                .iter()
                .find(|p| p.id == device)
                .unwrap()
                .media_ready
        );
        // Verify the production guest worker too: an accepted local Ready
        // remains pending while its transport lacks its own acknowledged
        // clock, then turns current on the actual existing clock exchange.
        check("guest selected playable owned source", || {
            AppRuntime::local_media_genuinely_ready(&guest.lock())
        })
        .await;
        let clock_owner = {
            let mut s = guest.lock();
            s.recovery_clock_required = true;
            s.clock_calibrated = false;
            super::super::guest_media_tx::RoomSource::capture(&s)
        };
        guest.set_ready();
        check("guest ballot admitted before clock", || {
            guest.lock().ready_phase == "accepted"
        })
        .await;
        assert_eq!(guest.snapshot().ready_vote, "pending");
        assert!(!guest.snapshot().participants[0].media_ready);
        guest.start_guest_workers(&clock_owner);
        check("actual current guest clock ACK", || {
            guest.snapshot().sync.clock_calibrated && guest.snapshot().ready_vote == "accepted"
        })
        .await;
        // Export only the exact synthetic projection used by ReadyCheck,
        // never the room credentials, local paths, or raw auth material.
        if let Some(path) = std::env::var_os("MP_G_READY_PROJECTION_CAPTURE") {
            let project = |snapshot: &AppSnapshot| {
                serde_json::json!({
                    "readyVote": snapshot.ready_vote,
                    "participants": snapshot.participants.iter().map(|p| serde_json::json!({
                        "connected": p.connected, "mediaReady": p.media_ready,
                        "role": p.role, "displayName": p.display_name
                    })).collect::<Vec<_>>()
                })
            };
            std::fs::write(
                path,
                serde_json::to_vec_pretty(&serde_json::json!({
                    "blocked": project(&blocked), "current": project(&current)
                }))
                .unwrap(),
            )
            .unwrap();
        }
        host.leave_party();
        guest.leave_party();
        assert!(!host.snapshot().participants[0].connected);
        assert!(!guest.snapshot().participants[0].connected);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn m36_quic_current_roster_two_three_four() {
        let f = FixtureDirectory::new();
        let host = f.runtime("host");
        host.set_party_uplink_bps(Some(200_000_000));
        let file = f.0.join("local.mp4");
        std::fs::write(&file, Origin::CLIP).unwrap();
        let room = host
            .create_local_party_at(Some(file.to_string_lossy().into_owned()), false, None)
            .await
            .unwrap();
        let invite = room.room.invite_code.unwrap();
        let mut guests = vec![];
        for n in 1..=3 {
            let g = f.runtime(&format!("g{n}"));
            g.join_party(invite.clone()).await.unwrap();
            let c = g.lock().client.clone().unwrap();
            let b = {
                let s = host.lock();
                quic::ReadinessBallot {
                    round: None,
                    revision: c.reserve_ready_revision(),
                    room: s.credentials.as_ref().unwrap().room_id.clone(),
                    source: AppRuntime::ballot_source(&s).unwrap(),
                    ready: true,
                    adapter_ready: true,
                    buffer_ms: Some(200),
                    complete_tail: false,
                    direct: None,
                }
            };
            assert!(c.send_scoped_ready(&b).await.unwrap());
            assert_eq!(AppRuntime::roster_evidence(&host.lock()).0.len(), 1);
            let yes = quic::ReadinessBallot {
                round: None,
                revision: c.reserve_ready_revision(),
                buffer_ms: Some(6350),
                ..b.clone()
            };
            assert!(c.send_scoped_ready(&yes).await.unwrap());
            assert!(AppRuntime::roster_evidence(&host.lock()).0.is_empty());
            assert_eq!(host.lock().peers.connected_count(), n);
            eprintln!(
                "M36A authenticated roster: host + {n}; slow=200ms ready=6350ms; canonical={}ms",
                host.snapshot().sync.position_ms
            );
            guests.push(g);
        }
        let last = guests.last().unwrap();
        let removed_id = last.lock().local_participant.id.clone();
        let removed_client = last.lock().client.clone().unwrap();
        let expired_ballot = host.lock().ballots.get(&removed_id).unwrap().1.clone();
        host.remove_party_member(removed_id.clone()).unwrap();
        assert_eq!(host.lock().peers.connected_count(), 2);
        let delivered = tokio::time::timeout(
            Duration::from_secs(2),
            removed_client.send_scoped_ready(&expired_ballot),
        )
        .await;
        assert!(!matches!(delivered, Ok(Ok(true))));
        assert!(!host.lock().ballots.contains_key(&removed_id));
        assert!(AppRuntime::roster_evidence(&host.lock()).0.is_empty());
        for g in &guests {
            g.leave_party();
        }
        host.leave_party();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn m36_scoped_ready_and_retreat_across_route_adapters() {
        use crate::providers::generic::MediaCapabilities;
        use crate::providers::generic_source::{GenericSourceDescriptor, SourceFacts};
        use crate::providers::selection::{ContentEvidence, ContentLoadingState};
        use crate::providers::sync::ProviderReadiness;
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let f = FixtureDirectory::new();
        let host = f.runtime("route-host");
        let guest = f.runtime("route-guest");
        let file = f.0.join("route.mp4");
        std::fs::write(&file, Origin::CLIP).unwrap();
        let created = host
            .create_local_party_at(Some(file.to_string_lossy().into_owned()), false, None)
            .await
            .unwrap();
        let room = created.room.room_id.unwrap();
        guest
            .join_party(created.room.invite_code.unwrap())
            .await
            .unwrap();
        let client = guest.lock().client.clone().unwrap();
        // Give the guest its own legitimate local copy. No remote service or
        // origin is contacted by the non-native adapter observations below.
        {
            let mut g = guest.lock();
            let h = host.lock();
            g.media = h.media.clone();
            g.local_media_path = Some(file.to_string_lossy().into_owned());
            AppRuntime::open_host_source(&mut g, &file, 0).unwrap();
        }
        async fn cycle(host: &AppRuntime, guest: &AppRuntime, tag: &str) {
            assert_eq!(guest.set_ready().ready_vote, "pending", "{tag}");
            check(tag, || {
                guest.snapshot().ready_vote == "accepted"
                    && host.lock().peers.iter().next().unwrap().media_ready
            })
            .await;
            let accepted_scope = guest.lock().ready_source.clone().unwrap();
            assert_eq!(guest.back_to_lobby().ready_vote, "retracting", "{tag}");
            check(tag, || {
                guest.snapshot().ready_vote == "retracted"
                    && !host.lock().peers.iter().next().unwrap().media_ready
            })
            .await;
            eprintln!(
                "M36A {tag}: scoped pending→accepted, retracting→retracted; scope={accepted_scope}"
            );
        }
        cycle(&host, &guest, "local").await;
        let facts = SourceFacts {
            url: "https://cinema.example/media/42".into(),
            title: Some("Synthetic feature".into()),
            canonical: Some("https://cinema.example/media/42".into()),
            media_path: Some("/media/42.mp4".into()),
            duration_ms: Some(90000),
            live: false,
            generation: 1,
        };
        let generic = GenericSourceDescriptor::new(
            &room,
            &facts,
            MediaCapabilities {
                position: true,
                duration_finite: true,
                seekable: true,
                play_pause: true,
                set_rate: true,
                buffered: true,
                ended: true,
                errors: true,
            },
            false,
        )
        .unwrap();
        for app in [&host, &guest] {
            let mut s = app.lock();
            s.generic_media.source = Some(generic.clone());
            s.provider.url = Some(facts.url.clone());
            s.provider.mode = "GENERIC_LINK".into();
            s.provider.readiness = ProviderReadiness::PlaybackReady;
        }
        cycle(&host, &guest, "negotiated generic").await;
        // Changing only the negotiated generation invalidates yesterday's
        // accepted intent even when both pages point to the same URL.
        assert_eq!(guest.set_ready().ready_vote, "pending");
        check("generic current vote", || {
            guest.snapshot().ready_vote == "accepted"
        })
        .await;
        let old_scope = guest.lock().ready_source.clone().unwrap();
        for app in [&host, &guest] {
            app.lock().generic_media.source.as_mut().unwrap().generation += 1;
        }
        assert_eq!(guest.snapshot().ready_vote, "invalidated");
        assert!(!AppRuntime::roster_evidence(&host.lock()).0.is_empty());
        let old = quic::ReadinessBallot {
            round: None,
            room: room.clone(),
            source: old_scope,
            revision: client.reserve_ready_revision(),
            ready: true,
            adapter_ready: true,
            buffer_ms: None,
            complete_tail: false,
            direct: None,
        };
        assert!(!client.send_scoped_ready(&old).await.unwrap());
        cycle(&host, &guest, "new generic generation").await;
        let evidence = ContentEvidence {
            title: "Fixture".into(),
            duration_ms: 90000,
            player_content_id: Some("abcdefghijk".into()),
        };
        let new_descriptor = {
            let s = host.lock();
            let mut authority = s.provider_room.lock().unwrap();
            authority
                .publish(
                    &room,
                    &crate::providers::content::parse_content(
                        "youtube",
                        "https://www.youtube.com/watch?v=abcdefghijk",
                    )
                    .unwrap(),
                    evidence.clone(),
                )
                .unwrap();
            authority.descriptor.clone()
        };
        let ack = {
            let mut s = guest.lock();
            s.guest_provider.apply(new_descriptor, &room).unwrap();
            s.provider.mode = "PROVIDER_SYNC".into();
            s.provider.provider_id = Some("youtube".into());
            s.provider.readiness = ProviderReadiness::PlaybackReady;
            s.guest_provider
                .observe(ContentLoadingState::PlaybackReady, Some(evidence))
                .unwrap()
        };
        // Observer is ready locally, but server has not seen the content ACK.
        assert_eq!(guest.set_ready().ready_vote, "pending");
        check("explicit host rejection in the same route", || {
            guest.snapshot().ready_vote == "rejected"
        })
        .await;
        assert!(client.acknowledge_provider(ack).await.unwrap());
        cycle(&host, &guest, "official selected provider / YouTube").await;
        guest.leave_party();
        host.leave_party();
    }

    // Hold only preparation's delivery, without allocating extra libmpv contexts
    // on the owner's laptop. A wrong acceptance returns a distinct sentinel;
    // the separate seek/leave barriers below use fully prerolled real decoders.
    async fn hold_guard(
        app: &AppRuntime,
    ) -> (
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<Result<AppSnapshot, String>>,
    ) {
        let app = app.clone();
        let (started, wait_start) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            app.supply_direct_prepared(
                "unused://fixture".into(),
                Destination::default(),
                move |_, _, _, _, _| async move {
                    let _ = started.send(());
                    let _ = held.await;
                    Err("candidate delivery reached without supersession".into())
                },
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(3), wait_start)
            .await
            .unwrap()
            .unwrap();
        (release, task)
    }

    async fn assert_superseded(
        held: (
            tokio::sync::oneshot::Sender<()>,
            tokio::task::JoinHandle<Result<AppSnapshot, String>>,
        ),
    ) {
        held.0.send(()).unwrap();
        assert_eq!(
            held.1.await.unwrap().unwrap_err(),
            DirectError::Superseded.to_string()
        );
    }

    #[tokio::test]
    async fn m37a_exact_room_verifies_independent_origin_without_retyping_hash() {
        use sha2::{Digest, Sha256};
        let _loopback_guard = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let fixture = FixtureDirectory::new();
        let host = fixture.runtime("host");
        let guest = fixture.runtime("guest");
        let bytes = crate::media::direct::performance::padded_clip();
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let host_origin = Origin::start(bytes.clone(), "\"canonical-a\"", false);
        let guest_origin = Origin::start(bytes.clone(), "\"canonical-b\"", false);
        let mut other = bytes;
        other[320 * 1024] ^= 1;
        let wrong = Origin::start(other, "\"canonical-c\"", false);
        let attempt = host
            .begin_owned_creation("abcdabcdabcdabcdabcdabcdabcdabcd")
            .unwrap();
        let created = host
            .create_direct_with_destination(
                &attempt,
                format!("{}#sha256={hash}", host_origin.url("/private-host-asset")),
                host_origin.route(),
                None,
            )
            .await
            .unwrap();
        assert!(created
            .direct_video
            .as_ref()
            .unwrap()
            .media_id
            .starts_with("direct-v3:"));
        let invite = created.room.invite_code.clone().unwrap();
        let joined = guest.join_party(invite).await.unwrap();
        assert!(!joined.direct_video.as_ref().unwrap().ready);
        assert!(!serde_json::to_string(&created)
            .unwrap()
            .contains("private-host-asset"));
        let bad = guest
            .supply_direct_with_destination(wrong.url("/different"), wrong.route())
            .await
            .unwrap_err();
        assert_eq!(bad, DirectError::DigestMismatch.to_string());
        assert!(guest.lock().player.is_none());
        let ready = guest
            .supply_direct_with_destination(
                guest_origin.url("/different-independent-link"),
                guest_origin.route(),
            )
            .await
            .unwrap();
        assert!(ready.direct_video.as_ref().unwrap().ready);
        assert!(ready.media.is_none() && ready.transfer.is_none());
        host.leave_party();
        guest.leave_party();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hls_room_requires_independent_native_sources_and_real_ready_ack() {
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let fixture = FixtureDirectory::new();
        let host = fixture.runtime("hls-host");
        let guest = fixture.runtime("hls-guest");
        let a = Origin::with_reuse(Vec::new(), "\"host-origin\"", false, true);
        let b = Origin::with_reuse(Vec::new(), "\"guest-origin\"", false, true);
        let attempt = host
            .begin_owned_creation("abcdabcdabcdabcdabcdabcdabcdabcd")
            .unwrap();
        let h = host
            .create_direct_with_destination(&attempt, a.url("/clip.m3u8"), a.route(), None)
            .await
            .unwrap();
        let hview = h.direct_video.as_ref().unwrap();
        assert!(hview.ready && hview.media_id.starts_with("direct-v5:"));
        assert!(!serde_json::to_string(&h).unwrap().contains("clip.m3u8"));
        let joined = guest.join_party(h.room.invite_code.unwrap()).await.unwrap();
        assert!(!joined.direct_video.unwrap().ready);
        assert_eq!(b.calls(), 0);
        assert!(guest
            .supply_direct_with_destination(b.url("/hls"), b.route())
            .await
            .is_err());
        assert!(guest.lock().player.is_none());
        let ready = guest
            .supply_direct_with_destination(b.url("/clip.m3u8"), b.route())
            .await
            .unwrap();
        assert!(ready.direct_video.unwrap().ready);
        assert!(ready.media.is_none() && ready.transfer.is_none());
        host.set_ready();
        guest.set_ready();
        check(
            "HLS independent source and host accepted current guest vote",
            || {
                guest.snapshot().ready_vote == "accepted"
                    && host.snapshot().participants.iter().all(|p| p.media_ready)
            },
        )
        .await;
        host.host_play();
        check("HLS synchronized host and guest PLAYING", || {
            host.snapshot().sync.room_state == "PLAYING"
                && guest.snapshot().sync.room_state == "PLAYING"
        })
        .await;
        guest.leave_party();
        host.leave_party();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn w2_owned_master_real_two_peers_negotiation_and_current_ready() {
        use crate::media::direct::W2OwnedOrigin;
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let fixture = FixtureDirectory::new();
        let host = fixture.runtime("owned-master-host");
        let guest = fixture.runtime("owned-master-guest");
        host.require_native_preflight_for_test();
        guest.require_native_preflight_for_test();
        let a = W2OwnedOrigin::new(1, false, 0, None, None);
        let b = W2OwnedOrigin::new(1, false, 0, None, None);
        let wrong_descriptor = W2OwnedOrigin::new(1, false, 0, None, None);
        wrong_descriptor.set_multivariant_fault(21);
        let wrong_edition = W2OwnedOrigin::alternate(1);
        let attempt = host
            .begin_owned_creation("bcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbc")
            .unwrap();
        let created = host
            .create_direct_with_destination(
                &attempt,
                a.multivariant_master_url(false),
                a.route(),
                None,
            )
            .await
            .unwrap();
        let host_direct = created.direct_video.as_ref().unwrap();
        assert!(host_direct.ready && host_direct.media_id.starts_with("direct-v7:"));
        assert_eq!(host_direct.duration_ms, 6000);
        let media_id = host_direct.media_id.clone();
        assert!(!serde_json::to_string(&created)
            .unwrap()
            .contains("master-owned.m3u8"));
        let joined = guest
            .join_party(created.room.invite_code.unwrap())
            .await
            .unwrap();
        assert!(!joined.direct_video.unwrap().ready);
        assert_eq!(b.multivariant_counts(), (0, 0, 0));
        for wrong in [&wrong_descriptor, &wrong_edition] {
            assert_eq!(
                guest
                    .supply_direct_with_destination(
                        wrong.multivariant_master_url(true),
                        wrong.route()
                    )
                    .await
                    .unwrap_err(),
                DirectError::Mismatch.to_string()
            );
            assert!(guest.lock().player.is_none());
            assert!(!guest.snapshot().direct_video.unwrap().ready);
            let counts = wrong.multivariant_counts();
            assert_eq!(counts.0, 2);
            assert_eq!(counts.2, 0);
        }
        // Cancellation is owned by the guest's exact current check, not the
        // old result or the host. A replacement may subsequently be checked.
        let blocked = W2OwnedOrigin::new(1, false, 0, None, None);
        blocked.set_multivariant_fault(19);
        let blocked_url = blocked.multivariant_master_url(false);
        let blocked_destination = blocked.route();
        let g = guest.clone();
        let pending = tokio::spawn(async move {
            g.supply_direct_with_destination(blocked_url, blocked_destination)
                .await
        });
        check(
            "owned multivariant guest current selected child pending",
            || blocked.multivariant_counts() == (1, 1, 0),
        )
        .await;
        let check_id = guest.snapshot().direct_video.unwrap().check_id.unwrap();
        assert!(guest.cancel_direct_check("retired-check").is_err());
        guest.cancel_direct_check(&check_id).unwrap();
        assert_eq!(
            pending.await.unwrap().unwrap_err(),
            DirectError::Superseded.to_string()
        );
        assert!(guest.lock().player.is_none());
        assert!(!guest.snapshot().direct_video.unwrap().ready);
        let g = guest
            .supply_direct_with_destination(b.multivariant_master_url(true), b.route())
            .await
            .unwrap();
        assert!(g.direct_video.as_ref().unwrap().ready);
        assert_eq!(g.direct_video.unwrap().media_id, media_id);
        assert!(g.media.is_none() && g.transfer.is_none());
        assert!(guest.cancel_direct_check(&check_id).is_err());
        for app in [&host, &guest] {
            let owner = app.lock().player.clone().unwrap();
            let mut p = owner.lock().unwrap();
            p.set_volume(0.0).unwrap();
            p.set_properties(&[("ao".into(), "null".into())]).unwrap();
        }
        host.set_ready();
        guest.set_ready();
        check(
            "actual v7 current native frame and authenticated host/guest ready quorum",
            || {
                let h = host.snapshot();
                let g = guest.snapshot();
                h.ready_vote == "accepted"
                    && g.ready_vote == "accepted"
                    && h.participants.len() == 2
                    && h.participants.iter().all(|p| p.connected && p.media_ready)
                    && w2_owned_paused_frame(&host).is_some()
                    && w2_owned_paused_frame(&guest).is_some()
            },
        )
        .await;
        // Ordinary synchronized Play only after the existing actual frame gate.
        host.host_play();
        check("v7 synchronized host and guest play", || {
            host.snapshot().sync.room_state == "PLAYING"
                && guest.snapshot().sync.room_state == "PLAYING"
        })
        .await;
        for counts in [a.multivariant_counts(), b.multivariant_counts()] {
            assert_eq!(counts.0, 2);
            assert_eq!(counts.2, 0);
        }
        assert_eq!(blocked.multivariant_counts(), (1, 1, 0));
        guest.leave_party();
        host.leave_party();
        assert!(
            !guest.debug_session_owned().player_owned && !host.debug_session_owned().player_owned
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn w2_master_actual_url_free_played_history_and_same_edition_resume() {
        use crate::media::direct::W2OwnedOrigin;
        use crate::providers::link_capability::{LinkAction, LinkIntent, LinkReason};
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let fixture = FixtureDirectory::new();
        let host = fixture.runtime("master-history-host");
        let guest = fixture.runtime("master-history-guest");
        host.require_native_preflight_for_test();
        guest.require_native_preflight_for_test();
        let a = W2OwnedOrigin::new(3, false, 0, None, None);
        let b = W2OwnedOrigin::new(3, false, 0, None, None);
        let attempt = host
            .begin_owned_creation("abbcabcdabcdabcdabcdabcdabcdabcd")
            .unwrap();
        let opened = host
            .create_direct_with_destination(
                &attempt,
                a.multivariant_master_url(false),
                a.route(),
                None,
            )
            .await
            .unwrap();
        let initial = opened.direct_video.as_ref().unwrap();
        assert!(initial.ready && initial.media_id.starts_with("direct-v7:"));
        assert_eq!(initial.duration_ms, 18_000);
        let expected = initial.media_id.clone();
        guest
            .join_party(opened.room.invite_code.unwrap())
            .await
            .unwrap();
        assert!(!guest.snapshot().direct_video.unwrap().ready);
        let joined = guest
            .supply_direct_with_destination(b.multivariant_master_url(true), b.route())
            .await
            .unwrap();
        assert_eq!(joined.direct_video.as_ref().unwrap().media_id, expected);
        assert!(joined.direct_video.unwrap().ready);
        for app in [&host, &guest] {
            let owner = app.lock().player.clone().unwrap();
            let mut p = owner.lock().unwrap();
            p.set_volume(0.0).unwrap();
            p.set_properties(&[("ao".into(), "null".into())]).unwrap();
        }
        host.set_ready();
        guest.set_ready();
        check(
            "v7 history actual independent current paused frames and authenticated quorum",
            || {
                let h = host.snapshot();
                let g = guest.snapshot();
                h.ready_vote == "accepted"
                    && g.ready_vote == "accepted"
                    && h.participants.len() == 2
                    && h.participants.iter().all(|p| p.connected && p.media_ready)
                    && w2_owned_paused_frame(&host).is_some()
                    && w2_owned_paused_frame(&guest).is_some()
            },
        )
        .await;
        // An actual committed Play and advancing native video clocks, not a
        // synthetic history record or a merely commanded paused seek.
        host.host_play();
        check(
            "v7 history both actually playing beyond save eligibility",
            || {
                [&host, &guest].iter().all(|app| {
                    let s = app.snapshot();
                    let Some(owner) = app.lock().player.clone() else {
                        return false;
                    };
                    let Ok(p) = owner.try_lock() else {
                        return false;
                    };
                    let actual = p.snapshot();
                    s.sync.room_state == "PLAYING"
                        && actual.state == crate::media::player::PlayerState::Playing
                        && p.native_frame_proven()
                        && (2_100..15_000).contains(&actual.position_ms)
                })
            },
        )
        .await;
        host.host_pause();
        check(
            "v7 history current actual paused frames after committed playback",
            || {
                [&host, &guest].iter().all(|app| {
                    app.snapshot().sync.room_state == "PAUSED"
                        && w2_owned_paused_frame(app).is_some_and(|p| (2_100..16_000).contains(&p))
                })
            },
        )
        .await;
        let observed = w2_owned_paused_frame(&host).unwrap();
        {
            let mut state = host.lock();
            host.capture_interrupted_session(&mut state);
        }
        let resume_id = format!("media:{expected}");
        let history = host.refresh_continue_watching().unwrap();
        let saved = history
            .iter()
            .find(|r| r.candidate.session_id == resume_id)
            .expect("actual v7 saved after real playback");
        assert!(saved.can_resume);
        assert_eq!(saved.candidate.source_kind, "directVideo");
        assert_eq!(saved.candidate.media_id.as_deref(), Some(expected.as_str()));
        assert!(saved.candidate.source_label.is_none());
        let serialized = serde_json::to_string(saved).unwrap();
        assert!(
            !serialized.contains("master-owned.m3u8")
                && !serialized.contains("127.0.0.1")
                && !serialized.contains("http://")
                && !serialized.contains("https://")
        );
        let resume = host.direct_resume_candidate(&resume_id).unwrap();
        assert_eq!(resume.0, expected);
        assert_eq!(resume.1, 18_000);
        assert!(resume.2 >= 1_800 && resume.2 <= observed.saturating_add(150));
        // This is only a no-I/O local re-supply offer, not a Ready decision.
        assert!(host
            .resolve_link_capability(
                "https://owned.example/video.m3u8",
                LinkIntent::DirectResume,
                None,
                Some(&resume_id)
            )
            .permits(LinkAction::CheckDirect));
        assert_eq!(
            host.resolve_link_capability(
                "https://owned.example/video.m3u8",
                LinkIntent::DirectResume,
                None,
                Some("retired")
            )
            .reason,
            LinkReason::ContextChanged
        );
        guest.leave_party();
        host.leave_party();
        assert!(
            !guest.debug_session_owned().player_owned && !host.debug_session_owned().player_owned
        );
        // Prove the independently owned wrong master really decodes the
        // same duration and has a different sampled edition before using it
        // as the negative resupply. Nothing is published in this preparation.
        let alternate = W2OwnedOrigin::alternate(3);
        let wrong = prepare(
            alternate.multivariant_master_url(true),
            alternate.route(),
            None,
            Arc::new(AtomicBool::new(false)),
            Box::new(|_| {}),
        )
        .await
        .unwrap();
        assert_eq!(wrong.identity.duration_ms, resume.1);
        assert_ne!(wrong.identity.media_id(), expected);
        assert!(wrong.player.lock().unwrap().native_frame_proven());
        drop(wrong);
        let wrong_origin = W2OwnedOrigin::alternate(3);
        let wrong_id = "acbcabcdabcdabcdabcdabcdabcdabcd";
        let wrong_attempt = host.begin_owned_creation(wrong_id).unwrap();
        assert_eq!(
            host.create_direct_with_destination(
                &wrong_attempt,
                wrong_origin.multivariant_master_url(true),
                wrong_origin.route(),
                Some(resume.clone())
            )
            .await
            .unwrap_err(),
            DirectError::Mismatch.to_string()
        );
        assert!(!host.debug_session_owned().player_owned);
        host.cancel_owned_creation(wrong_id);
        let correct = W2OwnedOrigin::new(3, false, 0, None, None);
        let right = host
            .begin_owned_creation("adbcabcdabcdabcdabcdabcdabcdabcd")
            .unwrap();
        let resumed = host
            .create_direct_with_destination(
                &right,
                correct.multivariant_master_url(true),
                correct.route(),
                Some(resume.clone()),
            )
            .await
            .unwrap();
        let view = resumed.direct_video.unwrap();
        assert!(view.ready && view.media_id == expected && view.duration_ms == resume.1);
        check(
            "v7 history independently re-supplied actual saved native frame",
            || w2_owned_paused_frame(&host).is_some_and(|p| p.abs_diff(resume.2) <= 150),
        )
        .await;
        let restored = w2_owned_paused_frame(&host).unwrap();
        for counts in [
            a.multivariant_counts(),
            b.multivariant_counts(),
            alternate.multivariant_counts(),
            wrong_origin.multivariant_counts(),
            correct.multivariant_counts(),
        ] {
            assert_eq!(counts.0, 2);
            assert_eq!(counts.2, 0);
        }
        host.leave_party();
        assert!(!host.debug_session_owned().player_owned);
        eprintln!("W2 actual URL-free v7 durable history: committed observed={observed}ms saved={}ms restored={restored}ms same-duration alternate denied, independent reversed-order exact master current frame, no unchosen requests", resume.2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn w2_master_actual_audio_proof_late_cancel_cannot_publish() {
        use crate::media::direct::W2OwnedOrigin;
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let fixture = FixtureDirectory::new();
        let host = fixture.runtime("master-audio-late-host");
        let guest = fixture.runtime("master-audio-late-guest");
        let corrupt = W2OwnedOrigin::new(1, false, 0, None, None);
        corrupt.set_multivariant_fault(22);
        let rejected = host
            .begin_owned_creation("bdcdabcdabcdabcdabcdabcdabcdabcd")
            .unwrap();
        assert_eq!(
            host.create_direct_with_destination(
                &rejected,
                corrupt.multivariant_master_url(false),
                corrupt.route(),
                None
            )
            .await
            .unwrap_err(),
            DirectError::Unsupported.to_string()
        );
        assert!(host.player_handle_for_test().is_none());
        assert_eq!(corrupt.multivariant_counts().2, 0);
        host.cancel_owned_creation("bdcdabcdabcdabcdabcdabcdabcdabcd");
        let origin = W2OwnedOrigin::new(1, false, 0, None, None);
        let attempt = host
            .begin_owned_creation("cdcdabcdabcdabcdabcdabcdabcdabcd")
            .unwrap();
        let created = host
            .create_direct_with_destination(
                &attempt,
                origin.multivariant_master_url(false),
                origin.route(),
                None,
            )
            .await
            .unwrap();
        assert!(created.direct_video.as_ref().unwrap().ready);
        guest
            .join_party(created.room.invite_code.unwrap())
            .await
            .unwrap();
        let old = W2OwnedOrigin::new(1, false, 0, None, None);
        let old_url = old.multivariant_master_url(true);
        let old_route = old.route();
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        let g = guest.clone();
        let pending = tokio::spawn(async move {
            g.supply_direct_prepared(
                old_url,
                old_route,
                move |url, destination, resume, cancel, report| async move {
                    // The actual production preparation has already obtained the
                    // real current paused video AND exact cached native AAC proof.
                    // Hold only delivery, not decoder or authority checks.
                    let prepared =
                        prepare(url, destination, resume, cancel.clone(), report).await?;
                    assert!(prepared.player.lock().unwrap().native_frame_proven());
                    assert_eq!(
                        prepared.identity.version,
                        crate::media::direct::DIRECT_HLS_MASTER_VERSION
                    );
                    started.send(()).unwrap();
                    wait.await.unwrap();
                    assert!(cancel.load(Ordering::Relaxed));
                    Ok(prepared)
                },
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(12), ready)
            .await
            .unwrap()
            .unwrap();
        let old_id = guest
            .snapshot()
            .direct_video
            .as_ref()
            .unwrap()
            .check_id
            .clone()
            .unwrap();
        guest.cancel_direct_check(&old_id).unwrap();
        assert!(guest.player_handle_for_test().is_none());
        let fresh = W2OwnedOrigin::new(1, false, 0, None, None);
        let accepted = guest
            .supply_direct_with_destination(fresh.multivariant_master_url(false), fresh.route())
            .await
            .unwrap();
        assert!(accepted.direct_video.unwrap().ready);
        let current = guest.player_handle_for_test().unwrap();
        release.send(()).unwrap();
        assert_eq!(
            pending.await.unwrap().unwrap_err(),
            DirectError::Superseded.to_string()
        );
        assert_eq!(guest.player_handle_for_test(), Some(current));
        assert!(guest.snapshot().direct_video.unwrap().ready);
        assert!(guest.cancel_direct_check(&old_id).is_err());
        for count in [
            old.multivariant_counts(),
            fresh.multivariant_counts(),
            origin.multivariant_counts(),
        ] {
            assert_eq!(count.0, 2);
            assert_eq!(count.2, 0);
        }
        assert_eq!(DIRECT_PROBES.available_permits(), 2);
        guest.leave_party();
        host.leave_party();
        assert!(
            !guest.debug_session_owned().player_owned && !host.debug_session_owned().player_owned
        );
        eprintln!("W2 actual v7 corrupt selected source denied and late completed native video/AAC proof retired; fresh exact owner preserved");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn w2_owned_product_direct_caption_formats_and_guard() {
        use crate::media::direct::W2OwnedOrigin;
        use crate::media::player::tracks::validate_external_subtitle;
        use crate::media::player::{PlayerError, TrackKind};
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let fixture = FixtureDirectory::new();
        // Actual harmless generated local subtitle, direct synthetic clear
        // AVC/AAC HLS and local loopback MP4/WebM only. The earlier causal
        // test's forced-MOV red and isolated restore receipt are archived.
        let srt = b"1\n00:00:00,000 --> 00:00:02,900\nOwned diagnostic caption\n";
        let ass = b"[Script Info]\nScriptType: v4.00+\nPlayResX: 320\nPlayResY: 240\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Arial,20,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:02.90,Default,,0,0,0,,Owned diagnostic caption\n";
        let vtt = b"WEBVTT\n\n00:00:00.000 --> 00:00:02.900\nOwned diagnostic caption\n";
        let files: Vec<_> = [
            ("srt", srt.as_slice()),
            ("ass", ass.as_slice()),
            ("ssa", ass.as_slice()),
            ("vtt", vtt.as_slice()),
        ]
        .into_iter()
        .map(|(extension, data)| {
            let p = fixture.0.join(format!("owned-check.{extension}"));
            std::fs::write(&p, data).unwrap();
            let p = p.canonicalize().unwrap();
            validate_external_subtitle(&p).unwrap();
            p
        })
        .collect();
        let local_clip = fixture.0.join("owned-check.mp4");
        std::fs::write(&local_clip, Origin::CLIP).unwrap();
        let observe = |p: &mut MpvPlayer, selected: i64| {
            let began = Instant::now();
            while began.elapsed() < std::time::Duration::from_secs(3) {
                p.render_next_frame();
                if p.snapshot().position_ms.abs_diff(1000) <= 150
                    && p.tracks().unwrap().selected_subtitle == Some(selected)
                    && p.property_text("sub-text")
                        .is_some_and(|v| v.contains("Owned diagnostic caption"))
                {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!(
                "actual selected native caption at 1000ms not observed: track={selected} text={:?}",
                p.property_text("sub-text")
            );
        };
        {
            let mut p = MpvPlayer::new();
            p.open(&local_clip).unwrap();
            p.prepare_native_decoder(&AtomicBool::new(false)).unwrap();
            p.set_volume(0.0).unwrap();
            p.set_properties(&[("ao".into(), "null".into())]).unwrap();
            p.add_subtitle_file(&files[0], true).unwrap();
            let sid = p
                .tracks()
                .unwrap()
                .selected_subtitle
                .expect("ordinary native SRT selected");
            p.seek(1000).unwrap();
            observe(&mut p, sid);
            p.close();
            eprintln!("W2 actual ordinary local SRT unchanged");
        }
        let hls = W2OwnedOrigin::new(6, false, 0, None, None);
        let mp4 = Origin::start(Origin::CLIP.to_vec(), "\"w2-caption-mp4\"", false);
        let webm = Origin::start(Origin::WEBM.to_vec(), "\"w2-caption-webm\"", false);
        for (label, source, format, guard) in [
            (
                "HLS",
                DirectMedia::probe(&hls.url(), hls.route()).unwrap(),
                "mov",
                "enable_drefs=0,use_absolute_path=0,protocol_whitelist=moviepartydirect",
            ),
            (
                "MP4",
                DirectMedia::probe(&mp4.url("/clip.mp4"), mp4.route()).unwrap(),
                "mov",
                "enable_drefs=0,use_absolute_path=0,protocol_whitelist=moviepartydirect",
            ),
            (
                "WebM",
                DirectMedia::probe(&webm.url("/clip.webm"), webm.route()).unwrap(),
                "matroska",
                "protocol_whitelist=moviepartydirect",
            ),
        ] {
            let owner = std::sync::Mutex::new(MpvPlayer::prepare_direct(source.clone()).unwrap());
            let mut p = owner.lock().unwrap();
            p.set_volume(0.0).unwrap();
            p.set_properties(&[("ao".into(), "null".into())]).unwrap();
            p.verify_direct_seek(1000).unwrap();
            let entry = p.w2_playlist_entry_for_test().expect("real entry");
            let callbacks = p.w2_callback_counts_for_test().unwrap();
            let exact = |p: &MpvPlayer| {
                assert_eq!(
                    p.property_text("options/demuxer-lavf-format").as_deref(),
                    Some(format)
                );
                assert_eq!(
                    p.property_text("options/demuxer-lavf-o").as_deref(),
                    Some(guard)
                );
                assert_eq!(
                    p.property_text("options/autoload-files").as_deref(),
                    Some("no")
                );
                assert_eq!(
                    p.property_text("options/load-unsafe-playlists").as_deref(),
                    Some("no")
                );
                assert_eq!(
                    p.property_text("options/ordered-chapters").as_deref(),
                    Some("no")
                );
                assert_eq!(
                    p.property_text("path").as_deref(),
                    Some("moviepartydirect://movie")
                );
                assert_eq!(p.w2_playlist_entry_for_test(), Some(entry));
                assert_eq!(callbacks.snapshot(), (1, 0, 1, 1));
                assert_eq!(p.native_presentation_epoch(), 0);
            };
            exact(&p);
            for (n, path) in files.iter().enumerate() {
                let previous = p.tracks().unwrap();
                p.add_subtitle_file(path, n == 0).unwrap();
                exact(&p);
                let tracks = p.tracks().unwrap();
                assert_eq!(tracks.subtitles.len(), previous.subtitles.len() + 1);
                let id = crate::app_runtime::local_presentation::external_id(&*p, path).unwrap();
                if n > 0 {
                    assert_eq!(tracks.selected_subtitle, previous.selected_subtitle);
                }
                p.set_properties(&crate::media::player::tracks::selection_properties(
                    TrackKind::Subtitle,
                    Some(id),
                ))
                .unwrap();
                p.verify_direct_seek(1000).unwrap();
                observe(&mut p, id);
                exact(&p);
                eprintln!("W2 PRODUCT {label} selected .{} actual local subtitle text, precise clock, exact restored native format/guard/source/one callback",path.extension().unwrap().to_str().unwrap());
            }
            let before = p.tracks().unwrap();
            // Valid explicit regular local path, but actual OS read denial
            // inside the isolated fixture. Native sub-add must refuse and
            // restore the original guard/format before any new command.
            use std::os::unix::fs::PermissionsExt;
            let denied = fixture.0.join("read-denied.srt");
            std::fs::write(&denied, srt).unwrap();
            std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000)).unwrap();
            let denied_before = std::fs::read(&denied).unwrap_err().kind();
            assert_eq!(denied_before, std::io::ErrorKind::PermissionDenied);
            validate_external_subtitle(&denied).unwrap();
            let denied_result = p.add_subtitle_file(&denied, true);
            std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(matches!(
                denied_result,
                Err(PlayerError::ExternalSubtitle { .. })
            ));
            exact(&p);
            assert_eq!(p.tracks().unwrap(), before);
            eprintln!("W2 PRODUCT {label} genuine local file permission denial restored exact original main demux, unchanged selected tracks");
            let ambiguous = fixture.0.join("ambiguous.sub");
            std::fs::write(&ambiguous, b"{0}{100}unverified caption").unwrap();
            for refused in [
                ambiguous,
                fixture.0.join("missing.srt"),
                PathBuf::from("http://127.0.0.1:9/never-open.srt"),
            ] {
                assert!(matches!(
                    p.add_subtitle_file(&refused, true),
                    Err(PlayerError::ExternalSubtitle { .. })
                ));
                exact(&p);
                assert_eq!(p.tracks().unwrap(), before);
            }
            assert!(source.timeline_matches(p.duration().unwrap()));
            p.close();
            assert_eq!(callbacks.snapshot(), (1, 1, 0, 1));
            assert!(
                p.add_subtitle_file(&files[0], true).is_err(),
                "retired core cannot load any caption"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn w2_long_hls_two_real_owned_runtimes_quorum_seek_and_rejoin() {
        // Original selected external-caption proof remains a distinct gate.
        w2_two_real_runtime_presentation(true).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn w2_long_hls_two_real_owned_runtimes_local_properties_without_external_caption() {
        // Independent actual presentation/ownership/rejoin evidence, NOT
        // external-caption acceptance. Original caption test is retained.
        w2_two_real_runtime_presentation(false).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn w2_v6_retirement_current_frame_with_quiesced_projection_poll() {
        use crate::media::direct::W2OwnedOrigin;
        use crate::media::player::PlayerState;
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let fixture = FixtureDirectory::new();
        let host = fixture.runtime("w2-retirement-history-host");
        let guest = fixture.runtime("w2-retirement-history-guest");
        host.require_native_preflight_for_test();
        guest.require_native_preflight_for_test();
        let a = W2OwnedOrigin::new(1200, false, 0, None, None);
        let b = W2OwnedOrigin::new(1200, false, 0, None, None);
        let attempt = host
            .begin_owned_creation("cbbcabcdbcddabcdabcdabcdabcdabcd")
            .unwrap();
        let opened = host
            .create_direct_with_destination(&attempt, a.url(), a.route(), None)
            .await
            .unwrap();
        let direct = opened.direct_video.as_ref().unwrap();
        assert!(direct.ready && direct.media_id.starts_with("direct-v6:"));
        assert_eq!(direct.duration_ms, 7_200_000);
        let expected = direct.media_id.clone();
        let resume_id = format!("media:{expected}");
        guest
            .join_party(opened.room.invite_code.unwrap())
            .await
            .unwrap();
        assert!(!guest.snapshot().direct_video.unwrap().ready);
        let joined = guest
            .supply_direct_with_destination(b.url(), b.route())
            .await
            .unwrap();
        assert_eq!(joined.direct_video.unwrap().media_id, expected);
        for app in [&host, &guest] {
            let owner = app.lock().player.clone().unwrap();
            let mut p = owner.lock().unwrap();
            p.set_volume(0.0).unwrap();
            p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
                .unwrap();
        }
        let host_owner = host.lock().player.clone().unwrap();
        let guest_owner = guest.lock().player.clone().unwrap();
        let generation = host.snapshot().session_generation;
        let guest_generation = guest.snapshot().session_generation;
        let ready = || {
            let h = host.snapshot();
            let g = guest.snapshot();
            [&h, &g].iter().all(|s| {
                s.direct_video
                    .as_ref()
                    .is_some_and(|d| d.ready && d.media_id == expected)
                    && s.ready_vote == "accepted"
                    && s.sync.clock_calibrated
                    && s.sync.pending_operation.is_none()
            }) && h.participants.len() == 2
                && h.participants.iter().all(|p| p.connected && p.media_ready)
                && w2_owned_paused_frame(&host).is_some()
                && w2_owned_paused_frame(&guest).is_some()
        };
        host.set_ready();
        guest.set_ready();
        check("retirement actual initial native readiness", ready).await;
        let actual_playing_beyond = |lower: u64| {
            [&host, &guest].iter().all(|app| {
                let s = app.snapshot();
                let Some(owner) = app.lock().player.clone() else {
                    return false;
                };
                let Ok(p) = owner.try_lock() else {
                    return false;
                };
                let actual = p.snapshot();
                s.sync.room_state == "PLAYING"
                    && actual.state == PlayerState::Playing
                    && p.native_frame_proven()
                    && actual.error_message.is_none()
                    && actual.position_ms > lower
            })
        };
        host.host_play();
        check(
            "retirement prior actual committed watch observation",
            || {
                actual_playing_beyond(250)
                    && host
                        .interrupted_session_record(&host.lock())
                        .is_some_and(|(_, row)| row.position_ms > 0)
            },
        )
        .await;
        host.host_pause();
        check("retirement initial actual paused frames", || {
            [&host, &guest].iter().all(|app| {
                app.snapshot().sync.room_state == "PAUSED" && w2_owned_paused_frame(app).is_some()
            })
        })
        .await;
        let target = 3_598_000u64;
        host.host_seek(target, false);
        check(
            "retirement actual committed mid-title seek and prior observation",
            || {
                [&host, &guest].iter().all(|app| {
                    app.snapshot().sync.room_state == "PAUSED"
                        && w2_owned_paused_frame(app).is_some_and(|ms| ms.abs_diff(target) <= 150)
                }) && host
                    .interrupted_session_record(&host.lock())
                    .is_some_and(|(_, row)| row.position_ms.abs_diff(target) <= 150)
            },
        )
        .await;
        guest.lock().client.clone().unwrap().close_room_transport();
        check("retirement host observes transport loss", || {
            !host.snapshot().network.connected
        })
        .await;
        check("retirement actual independently rejoined transport", || {
            guest.snapshot().network.connected && host.snapshot().network.connected
        })
        .await;
        assert_eq!(guest.snapshot().session_generation, guest_generation);
        assert_eq!(host.snapshot().session_generation, generation);
        assert!(Arc::ptr_eq(
            &host_owner,
            host.lock().player.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            &guest_owner,
            guest.lock().player.as_ref().unwrap()
        ));
        host.set_ready();
        guest.set_ready();
        check("retirement fresh exact readiness after rejoin", ready).await;
        // Deterministically model a delayed projection worker on ONLY this
        // synthetic host. The native decoder/render worker, transport, guest
        // projection, and all actual Play/Pause command/oracle paths remain
        // live. Retire this task before another Play can refresh its history.
        let poll = host.lock().player_event_task.take().unwrap();
        assert!(!poll.is_finished());
        poll.abort();
        assert!(poll.await.unwrap_err().is_cancelled());
        let (observed_before, db) = {
            let s = host.lock();
            assert_eq!(s.session_generation, generation);
            assert!(Arc::ptr_eq(&host_owner, s.player.as_ref().unwrap()));
            assert!(s.player_event_task.is_none());
            let (db, row) = host.interrupted_session_record(&s).unwrap();
            assert_eq!(row.media_id.as_deref(), Some(expected.as_str()));
            assert!(row.position_ms.abs_diff(target) <= 150);
            (row.position_ms, db)
        };
        // No new native/room commands except ONE normal committed Play and
        // matching Pause. This is still a real two-device native HLS run.
        host.host_play();
        check("retirement actual both advancing after rejoin", || {
            actual_playing_beyond(target.max(observed_before) + 500)
        })
        .await;
        host.host_pause();
        check(
            "retirement actual both paused after committed rejoin playback",
            || {
                [&host, &guest].iter().all(|app| {
                    app.snapshot().sync.room_state == "PAUSED"
                        && w2_owned_paused_frame(app)
                            .is_some_and(|ms| ms > target.max(observed_before) + 500)
                })
            },
        )
        .await;
        let result = std::cell::Cell::new(None);
        check(
            "retirement coherent current owner/native history preleave sample",
            || {
                let s = host.lock();
                let Some(current) = s.player.as_ref() else {
                    return false;
                };
                let Ok(p) = current.try_lock() else {
                    return false;
                };
                let actual = p.snapshot();
                if !Arc::ptr_eq(current, &host_owner)
                    || s.session_generation != generation
                    || s.player_event_task.is_some()
                    || s.room_state != RoomState::Paused
                    || s.pending_operation_id.is_some()
                    || s.committed_playback.is_none()
                    || actual.state != PlayerState::Paused
                    || actual.error_message.is_some()
                    || actual.duration_ms != Some(7_200_000)
                    || actual.position_ms <= target.max(observed_before) + 500
                    || !p.native_frame_proven()
                    || p.property_text("seeking").as_deref() != Some("no")
                    || p.property_text("pause").as_deref() != Some("yes")
                {
                    return false;
                }
                let Some((_, row)) = host.interrupted_session_record(&s) else {
                    return false;
                };
                assert_eq!(row.media_id.as_deref(), Some(expected.as_str()));
                let before_db = db
                    .list_continue_watching()
                    .unwrap()
                    .into_iter()
                    .find(|row| row.session_id == resume_id)
                    .map(|row| row.position_ms);
                result.set(Some((actual.position_ms, row.position_ms, before_db)));
                true
            },
        )
        .await;
        let (actual_paused, stale_candidate, before_db) = result.get().unwrap();
        // Use the actual public leave path and its production history gate,
        // not the test helper and not a manual upsert.
        host.leave_party();
        let saved = host.direct_resume_candidate(&resume_id).unwrap();
        assert_eq!(saved.0, expected);
        assert_eq!(saved.1, 7_200_000);
        guest.leave_party();
        assert!(!host.debug_session_owned().player_owned);
        assert!(!guest.debug_session_owned().player_owned);
        eprintln!("W2 retirement actual causal history: target={target} previous_observed={observed_before} actual_paused={actual_paused} before_candidate={stale_candidate} before_db={before_db:?} after_leave={} same_owner=true committed=true current_frame=true pending=false projection_quiesced=true ordinary_leave=true",saved.2);
        assert!(saved.2 > target && saved.2 <= actual_paused.saturating_add(150),
            "saved clock {} must be an actually committed observation near paused clock {actual_paused}",saved.2);
        assert!(
            saved.2 > observed_before + 250 && saved.2.abs_diff(actual_paused) <= 150,
            "retirement must retain the newer actual paused observation within 150ms"
        );
    }

    // Controlled actual readiness tests. The synthetic runtimes own their
    // independent loopback origins, files, decoder locks and worker tasks.
    // Never alter the real production gate or pretend a replay was the cause
    // of an earlier intermittent observation.
    fn w2_owned_paused_frame(app: &AppRuntime) -> Option<u64> {
        let owner = app.lock().player.clone()?;
        let p = owner.try_lock().ok()?;
        let actual = p.snapshot();
        (p.native_frame_proven()
            && p.property_text("pause").as_deref() == Some("yes")
            && p.property_text("seeking").as_deref() == Some("no")
            && actual.state == crate::media::player::PlayerState::Paused
            && actual.error_message.is_none())
        .then_some(actual.position_ms)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn w2_real_initial_play_busy_owned_decoder_returns_no_commit() {
        use crate::media::direct::W2OwnedOrigin;
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let fixture = FixtureDirectory::new();
        let host = fixture.runtime("w2-controlled-busy-host");
        let guest = fixture.runtime("w2-controlled-busy-guest");
        host.require_native_preflight_for_test();
        guest.require_native_preflight_for_test();
        let a = W2OwnedOrigin::new(1200, false, 0, None, None);
        let b = W2OwnedOrigin::new(1200, false, 0, None, None);
        let attempt = host
            .begin_owned_creation("bcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbc")
            .unwrap();
        let created = host
            .create_direct_with_destination(&attempt, a.url(), a.route(), None)
            .await
            .unwrap();
        let id = created.direct_video.as_ref().unwrap().media_id.clone();
        assert!(id.starts_with("direct-v6:"));
        guest
            .join_party(created.room.invite_code.unwrap())
            .await
            .unwrap();
        let supplied = guest
            .supply_direct_with_destination(b.url(), b.route())
            .await
            .unwrap();
        assert_eq!(supplied.direct_video.as_ref().unwrap().media_id, id);
        for app in [&host, &guest] {
            let owner = app.lock().player.clone().unwrap();
            let mut p = owner.lock().unwrap();
            p.set_volume(0.0).unwrap();
            p.set_properties(&[("ao".into(), "null".into())]).unwrap();
        }
        host.set_ready();
        guest.set_ready();
        check(
            "W2 actual current native paused frames, authenticated clock and complete host quorum",
            || {
                let h = host.snapshot();
                let g = guest.snapshot();
                let ready = h.ready_vote == "accepted"
                    && g.ready_vote == "accepted"
                    && h.sync.clock_calibrated
                    && g.sync.clock_calibrated
                    && h.participants.len() == 2
                    && h.participants.iter().all(|p| p.connected && p.media_ready);
                let current = {
                    let s = host.lock();
                    AppRuntime::roster_evidence(&s).0.is_empty()
                        && s.recovery_clock_seats.len() == 1
                        && s.pending_operation_id.is_none()
                };
                ready
                    && current
                    && w2_owned_paused_frame(&host).is_some()
                    && w2_owned_paused_frame(&guest).is_some()
            },
        )
        .await;
        let scope = |app: &AppRuntime| {
            let s = app.lock();
            (
                s.session_generation,
                AppRuntime::ballot_source(&s),
                s.room_state,
                s.playback_commit_seq,
                s.last_committed_operation_id.clone(),
                s.pending_operation_id.clone(),
            )
        };
        let before_h = scope(&host);
        let before_g = scope(&guest);
        let host_owner = host.lock().player.clone().unwrap();
        let guest_owner = guest.lock().player.clone().unwrap();
        let guest_before = {
            let p = guest_owner.lock().unwrap();
            assert!(p.native_frame_proven());
            p.snapshot().position_ms
        };
        let held = host_owner.clone();
        let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let holder = tokio::task::spawn_blocking(move || {
            let p = held.lock().unwrap();
            let before = p.snapshot();
            assert!(p.native_frame_proven());
            assert_eq!(p.property_text("seeking").as_deref(), Some("no"));
            assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
            assert_eq!(before.state, crate::media::player::PlayerState::Paused);
            locked_tx.send(before.position_ms).unwrap();
            let _ = release_rx.blocking_recv(); // released on every outcome
            let after = p.snapshot();
            assert!(p.native_frame_proven());
            assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
            assert_eq!(after.state, crate::media::player::PlayerState::Paused);
            (before.position_ms, after.position_ms)
        });
        let locked_position = tokio::time::timeout(Duration::from_secs(8), locked_rx)
            .await
            .unwrap()
            .unwrap();
        let called = host.clone();
        let started = std::time::Instant::now();
        let mut call = tokio::task::spawn_blocking(move || called.host_play());
        // The original room-test 8s bound; no retry or second Play. Release
        // before propagating any failure, including a would-be blocking gate.
        let outcome = tokio::time::timeout(Duration::from_secs(8), &mut call).await;
        let _ = release_tx.send(());
        let held_positions = holder.await.unwrap();
        let result = match outcome {
            Ok(receipt) => receipt.unwrap(),
            Err(_) => {
                let _ = call.await;
                panic!("actual busy owner single Play blocked past the existing 8s bound");
            }
        };
        eprintln!("W2 controlled exact busy-owner one Play returned in {}ms: room={} pending={:?} error={:?}; actual held native positions={held_positions:?} guestBefore={guest_before}",started.elapsed().as_millis(),result.sync.room_state,result.sync.pending_operation.as_ref().map(|p|(&p.kind,p.committed)),result.error);
        assert_eq!(
            result.error.as_deref(),
            Some("MP-SYNC-004 The movie is preparing. Try Play again.")
        );
        assert!(result.sync.pending_operation.is_none());
        assert_eq!(held_positions, (locked_position, locked_position));
        assert_eq!(scope(&host), before_h);
        assert_eq!(scope(&guest), before_g);
        assert!(Arc::ptr_eq(
            &host_owner,
            host.lock().player.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            &guest_owner,
            guest.lock().player.as_ref().unwrap()
        ));
        check(
            "W2 same real released owners paused, no pending/peer effects",
            || {
                w2_owned_paused_frame(&host) == Some(locked_position)
                    && w2_owned_paused_frame(&guest) == Some(guest_before)
                    && host.snapshot().sync.pending_operation.is_none()
                    && guest.snapshot().sync.pending_operation.is_none()
            },
        )
        .await;
        guest.leave_party();
        host.leave_party();
        eprintln!("W2 controlled exact busy refusal left both canonical operation scopes and observed clocks unchanged; zero second Play or retry");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn w2_real_host_target_gate_refuses_disjoint_unrendered_owned_frame() {
        use crate::media::direct::W2OwnedOrigin;
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let fixture = FixtureDirectory::new();
        let host = fixture.runtime("w2-controlled-frame-host");
        host.require_native_preflight_for_test();
        let a = W2OwnedOrigin::new(1200, false, 0, None, None);
        let attempt = host
            .begin_owned_creation("cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd")
            .unwrap();
        let created = host
            .create_direct_with_destination(&attempt, a.url(), a.route(), None)
            .await
            .unwrap();
        assert!(created
            .direct_video
            .as_ref()
            .unwrap()
            .media_id
            .starts_with("direct-v6:"));
        // Stop only this fixture's own two already-running observation tasks;
        // the real initialized native decoder stays open and unchanged.
        let (owner, render, events) = {
            let mut s = host.lock();
            (
                s.player.clone().unwrap(),
                s.player_render_task.take(),
                s.player_event_task.take(),
            )
        };
        for job in [render, events].into_iter().flatten() {
            job.abort();
            let _ = job.await;
        }
        // Snapshot the exact canonical baseline after the already-running
        // owner observers reached their terminal boundary.
        let scope = {
            let s = host.lock();
            assert!(Arc::ptr_eq(&owner, s.player.as_ref().unwrap()));
            (
                s.session_generation,
                AppRuntime::ballot_source(&s),
                s.room_state,
                s.playback_commit_seq,
                s.last_committed_operation_id.clone(),
                s.sync.position_ms,
            )
        };
        let initial_proof = super::super::readiness::HlsFrameProof::capture_current(&host.lock())
            .expect("exact initial owned frame proof");
        let target = 3_598_000;
        let started = std::time::Instant::now();
        let (epoch, frame_epoch, guard, prior_position) = {
            let mut p = owner.lock().unwrap();
            p.set_volume(0.0).unwrap();
            p.set_properties(&[("ao".into(), "null".into())]).unwrap();
            assert!(p.native_frame_proven());
            assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
            let epoch = p.native_presentation_epoch();
            let old_frame_epoch = p.native_frame_epoch();
            let guard = p.property_text("options/demuxer-lavf-o");
            let prior_position = p.snapshot().position_ms;
            p.seek(target).unwrap();
            assert!(
                !p.native_frame_proven(),
                "actual disjoint native seek must retire old frame proof"
            );
            assert_ne!(p.native_frame_epoch(), old_frame_epoch);
            (epoch, p.native_frame_epoch(), guard, prior_position)
        };
        // At the same previously insufficient predicate (actual native clock
        // at target, no new rendered frame), inspect the shipping gate; do
        // not submit any Play. Use the original precise native 5s bound
        // total, including the measured interval with rendering held.
        let before = loop {
            let observed = {
                let p = owner.lock().unwrap();
                assert!(!p.native_frame_proven());
                let a = p.snapshot();
                (
                    a.state,
                    p.property_text("time-pos")
                        .and_then(|v| v.parse::<f64>().ok())
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .map(|v| (v * 1000.0) as u64),
                    p.property_text("seeking"),
                    p.property_text("pause"),
                    a.position_ms,
                )
            };
            if observed.1.is_some_and(|raw| raw.abs_diff(target) <= 150)
                && observed.2.as_deref() == Some("no")
                && observed.3.as_deref() == Some("yes")
            {
                break observed;
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "actual native raw paused/nonseeking target was not observed without render"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        };
        assert_eq!(
            before.0,
            crate::media::player::PlayerState::Seeking,
            "unrendered raw paused/nonseeking target must project pending Seeking"
        );
        assert_eq!(
            before.4, prior_position,
            "pending snapshot must retain the prior actually observed position"
        );
        assert!(!initial_proof.matches(&host.lock(), target));
        let admission = AppRuntime::native_play_target(&mut host.lock());
        let after = {
            let p = owner.lock().unwrap();
            let a = p.snapshot();
            assert!(!p.native_frame_proven());
            assert_eq!(p.native_presentation_epoch(), epoch);
            assert_eq!(p.native_frame_epoch(), frame_epoch);
            assert_eq!(p.property_text("options/demuxer-lavf-o"), guard);
            (
                a.state,
                p.property_text("time-pos")
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .map(|v| (v * 1000.0) as u64),
                p.property_text("seeking"),
                p.property_text("pause"),
                a.position_ms,
            )
        };
        assert_eq!(
            after.4, prior_position,
            "refusal must not advance observed snapshot to raw commanded target"
        );
        eprintln!("W2 controlled real unrendered frame gate: elapsed={}ms before={before:?} after={after:?} admission={admission:?}",started.elapsed().as_millis());
        assert!(
            admission.is_err(),
            "production Play target gate admitted an actual current unrendered seek frame"
        );
        {
            let s = host.lock();
            assert_eq!(
                (
                    s.session_generation,
                    AppRuntime::ballot_source(&s),
                    s.room_state,
                    s.playback_commit_seq,
                    s.last_committed_operation_id.clone(),
                    s.sync.position_ms
                ),
                scope
            );
            assert!(s.pending_operation_id.is_none());
        }
        // The same actual owner resumes its original render/event observers;
        // neither a decoder reopen nor a Play is requested by this test.
        host.spawn_player_render_loop();
        host.spawn_player_event_loop();
        loop {
            if w2_owned_paused_frame(&host).is_some_and(|p| p.abs_diff(target) <= 150) {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "actual same-owner frame did not settle within original5s"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let actual = {
            let p = owner.lock().unwrap();
            assert!(p.native_frame_proven());
            assert_eq!(p.native_presentation_epoch(), epoch);
            assert_eq!(p.property_text("options/demuxer-lavf-o"), guard);
            assert_eq!(p.property_text("seeking").as_deref(), Some("no"));
            let actual = p.snapshot();
            assert!(actual.position_ms.abs_diff(target) <= 150);
            actual
        };
        assert!(Arc::ptr_eq(&owner, host.lock().player.as_ref().unwrap()));
        // Stop the same synthetic owner observers once more after actual
        // fresh frame settlement, for a deterministic positive gate probe.
        let jobs = {
            let mut s = host.lock();
            [s.player_render_task.take(), s.player_event_task.take()]
        };
        for job in jobs.into_iter().flatten() {
            job.abort();
            let _ = job.await;
        }
        let fresh = super::super::readiness::HlsFrameProof::capture_current(&host.lock())
            .expect("actual new frame proof");
        assert!(fresh.matches(&host.lock(), target));
        assert!(!initial_proof.matches(&host.lock(), actual.position_ms));
        assert!(
            AppRuntime::native_play_target(&mut host.lock())
                .unwrap()
                .abs_diff(target)
                <= 150
        );
        let exact_position = {
            let mut p = owner.lock().unwrap();
            let current = p.snapshot().position_ms;
            assert_eq!(p.native_frame_epoch(), frame_epoch);
            p.seek(current).unwrap();
            assert_eq!(
                p.native_frame_epoch(),
                frame_epoch,
                "exact already-current proved paused no-op must not claim a new frame"
            );
            assert!(p.native_frame_proven());
            current
        };
        assert!(fresh.matches(&host.lock(), exact_position));
        let near = exact_position + 1;
        {
            let mut p = owner.lock().unwrap();
            p.seek(near).unwrap();
            assert_ne!(p.native_frame_epoch(), frame_epoch);
            assert!(!p.native_frame_proven());
        }
        assert!(
            !fresh.matches(&host.lock(), near),
            "nearby real seek invalidates even the former same-frame witness"
        );
        let near_started = std::time::Instant::now();
        host.spawn_player_render_loop();
        host.spawn_player_event_loop();
        loop {
            if w2_owned_paused_frame(&host).is_some_and(|p| p.abs_diff(near) <= 150) {
                break;
            }
            assert!(
                near_started.elapsed() < Duration::from_secs(5),
                "nearby actual fresh frame did not settle within original5s"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        {
            let p = owner.lock().unwrap();
            assert!(p.native_frame_proven());
            assert_ne!(p.native_frame_epoch(), frame_epoch);
        }
        let s = host.lock();
        assert!(
            !fresh.matches(&s, near),
            "former frame epoch cannot qualify after genuine near-target settlement"
        );
        assert!(s.pending_operation_id.is_none());
        assert_eq!(s.playback_commit_seq, scope.3);
        assert_eq!(s.last_committed_operation_id, scope.4);
        drop(s);
        eprintln!("W2 controlled same-owner fresh actual frame settled={}ms; exact current no-op {exact_position} retained epoch; nearby {near} required and observed new frame in {}ms; no Play or canonical committed operation",actual.position_ms,near_started.elapsed().as_millis());
        host.leave_party();
        assert!(
            !fresh.matches(&host.lock(), near),
            "retired room/owner cannot grant a frame witness"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn w2_actual_explicit_seek_resume_waits_for_both_current_native_frames() {
        w2_held_requested_resume(false).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn w2_actual_explicit_seek_resume_waits_for_both_current_native_frames_delayed_guest_ballot(
    ) {
        w2_held_requested_resume(true).await;
    }

    async fn w2_held_requested_resume(delay_guest_poll: bool) {
        use crate::media::direct::W2OwnedOrigin;
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let fixture = FixtureDirectory::new();
        let host = fixture.runtime("w2-resume-frame-host");
        let guest = fixture.runtime("w2-resume-frame-guest");
        host.set_display_name("Synthetic Host");
        guest.set_display_name("Synthetic Guest");
        host.require_native_preflight_for_test();
        guest.require_native_preflight_for_test();
        let a = W2OwnedOrigin::new(1200, false, 0, None, None);
        let b = W2OwnedOrigin::new(1200, false, 0, None, None);
        let attempt = host
            .begin_owned_creation("efefefefefefefefefefefefefefefef")
            .unwrap();
        let created = host
            .create_direct_with_destination(&attempt, a.url(), a.route(), None)
            .await
            .unwrap();
        let exact = created.direct_video.as_ref().unwrap().media_id.clone();
        guest
            .join_party(created.room.invite_code.unwrap())
            .await
            .unwrap();
        let supplied = guest
            .supply_direct_with_destination(b.url(), b.route())
            .await
            .unwrap();
        assert_eq!(supplied.direct_video.as_ref().unwrap().media_id, exact);
        for (app, label) in [(&host, "synthetic-host"), (&guest, "synthetic-guest")] {
            let owner = app.lock().player.clone().unwrap();
            let mut p = owner.lock().unwrap();
            p.w2_set_synthetic_frame_trace_label(label);
            p.set_volume(0.0).unwrap();
            p.set_properties(&[("ao".into(), "null".into())]).unwrap();
        }
        host.set_ready();
        guest.set_ready();
        check(
            "W2 explicit resume both exact current frames and authenticated native Ready",
            || {
                let h = host.snapshot();
                let g = guest.snapshot();
                h.ready_vote == "accepted"
                    && g.ready_vote == "accepted"
                    && h.sync.clock_calibrated
                    && g.sync.clock_calibrated
                    && h.participants.len() == 2
                    && h.participants.iter().all(|p| p.connected && p.media_ready)
                    && AppRuntime::roster_evidence(&host.lock()).0.is_empty()
                    && w2_owned_paused_frame(&host).is_some()
                    && w2_owned_paused_frame(&guest).is_some()
            },
        )
        .await;
        let initial = host.host_play();
        assert!(
            initial.error.is_none()
                && initial
                    .sync
                    .pending_operation
                    .as_ref()
                    .is_some_and(|p| p.kind == "PLAY"),
            "initial single Play was not admitted: {:?}",
            initial.error
        );
        let playing_at = |app: &AppRuntime, target: u64| {
            let owner = app.lock().player.clone();
            owner
                .as_ref()
                .and_then(|p| p.try_lock().ok())
                .is_some_and(|p| {
                    let actual = p.snapshot();
                    p.native_frame_proven()
                        && actual.state == crate::media::player::PlayerState::Playing
                        && actual.position_ms > target
                        && p.property_text("pause").as_deref() == Some("no")
                })
        };
        check(
            "W2 actual initial playback both independent decoders",
            || {
                playing_at(&host, 250)
                    && playing_at(&guest, 250)
                    && host.snapshot().sync.room_state == "PLAYING"
                    && guest.snapshot().sync.room_state == "PLAYING"
            },
        )
        .await;
        let host_owner = host.lock().player.clone().unwrap();
        let guest_owner = guest.lock().player.clone().unwrap();
        let guest_id = guest.lock().local_participant.id.clone();
        // Both sources and the prior real authenticated Ready are known
        // before suspending only this fixture's own native renderers.
        let (prior_seat, prior_ballot) = {
            let s = host.lock();
            let (seat, b) = s
                .ballots
                .get(&guest_id)
                .expect("actual authenticated prior guest Ready");
            assert!(s
                .member_control
                .as_ref()
                .is_some_and(|m| m.owns_seat(&guest_id, *seat)));
            assert_eq!(
                AppRuntime::ballot_source(&s).as_deref(),
                Some(b.source.as_str())
            );
            assert_eq!(
                s.credentials.as_ref().map(|c| c.room_id.as_str()),
                Some(b.room.as_str())
            );
            assert!(
                b.ready
                    && b.adapter_ready
                    && b.buffer_ms.is_some_and(|ms| ms >= READY_MINIMUM_BUFFER_MS)
            );
            assert!(s
                .peers
                .get(&guest_id)
                .is_some_and(|m| m.connected && m.media_ready));
            (*seat, b.clone())
        };
        let ballot_now = |s: &AppRuntimeState| {
            let (seat, b) = s.ballots.get(&guest_id)?;
            let peer = s.peers.get(&guest_id)?;
            let scope_ok = *seat == prior_seat
                && s.member_control
                    .as_ref()
                    .is_some_and(|m| m.owns_seat(&guest_id, *seat))
                && b.source == prior_ballot.source
                && b.room == prior_ballot.room
                && b.round == prior_ballot.round
                && AppRuntime::ballot_source(s).as_deref() == Some(b.source.as_str());
            Some((
                scope_ok,
                b.revision,
                b.ready,
                b.adapter_ready,
                b.buffer_ms,
                peer.connected,
                peer.media_ready,
                peer.buffer_ahead_ms,
            ))
        };
        eprintln!("W2 real prior readiness seat={prior_seat} revision={} buffer={:?} delayedGuestPoll={delay_guest_poll}",prior_ballot.revision,prior_ballot.buffer_ms);
        let hseq = host.lock().playback_commit_seq;
        let gseq = guest.lock().playback_commit_seq;
        let hwait = host.lock().hls_frame_wait_test.1;
        let gwait = guest.lock().hls_frame_wait_test.0;
        let hrender = host.lock().player_render_task.take();
        let (grender, guest_poll) = {
            let mut s = guest.lock();
            let render = s.player_render_task.take();
            // B only: real previously admitted ballot, with the next
            // synthetic observation packet delayed. Network receive/seek
            // handling remains active, no fake readiness or injected vote.
            let poll = if delay_guest_poll {
                s.player_event_task.take()
            } else {
                None
            };
            (render, poll)
        };
        for job in [hrender, grender, guest_poll].into_iter().flatten() {
            job.abort();
            let _ = job.await;
        }
        let target = 3_598_000;
        let seek = host.host_seek(target, true);
        assert!(
            seek.error.is_none()
                && seek
                    .sync
                    .pending_operation
                    .as_ref()
                    .is_some_and(|p| p.kind == "SEEK")
        );
        let raw_unrendered = |owner: &Arc<Mutex<dyn LocalPlayer + Send + Sync>>| {
            owner.try_lock().ok().is_some_and(|p| {
                let a = p.snapshot();
                !p.native_frame_proven()
                    && p.property_text("seeking").as_deref() == Some("no")
                    && p.property_text("pause").as_deref() == Some("yes")
                    && p.property_text("time-pos")
                        .and_then(|v| v.parse::<f64>().ok())
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .map(|v| (v * 1000.0) as u64)
                        .is_some_and(|v| v.abs_diff(target) <= 150)
                    && a.position_ms.abs_diff(target) > 150
                    && a.state == crate::media::player::PlayerState::Seeking
            })
        };
        check(
            "W2 explicit resume actual host worker observed unrendered target and withheld Play",
            || {
                let s = host.lock();
                let h = s.hls_frame_wait_test.1 > hwait
                    && s.playback_commit_seq == hseq + 1
                    && s.pending_operation_id.is_none()
                    && s.room_state == RoomState::ReadyCheck;
                drop(s);
                h && guest.lock().playback_commit_seq == gseq + 1
                    && raw_unrendered(&host_owner)
                    && raw_unrendered(&guest_owner)
            },
        )
        .await;
        eprintln!("W2 explicit resume observed actual raw paused/nonseeking unrendered target on both; host worker negative witness, no PlayPrepare/extra commit");
        host.spawn_player_render_loop();
        let diagnostic = std::env::var_os("MP_W2_CURRENT_FRAME_TRACE").is_some();
        let restore_started = std::time::Instant::now();
        let observe = |label: &str,
                       app: &AppRuntime,
                       owner: &Arc<Mutex<dyn LocalPlayer + Send + Sync>>| {
            let s = app.lock();
            let scope=format!("room={:?} generation={} currentOwner={} canonical={} commitSeq={} pending={:?} scheduled={} hWait={} gWait={} statePos={} statePlayer={:?} readyPhase={} localBuffer={} exactGuestBallot={:?} error={:?}",s.room_state,s.session_generation,s.player.as_ref().is_some_and(|p|Arc::ptr_eq(p,owner)),s.sync.position_ms,s.playback_commit_seq,s.pending_operation_kind,s.commit_scheduled_for.is_some(),s.hls_frame_wait_test.1,s.hls_frame_wait_test.0,s.player_snapshot.position_ms,s.player_snapshot.state,s.ready_phase,s.local_participant.buffer_ahead_ms,ballot_now(&s),s.error);
            drop(s);
            let actual = owner.try_lock().ok().map(|p| {
                let snap = p.snapshot();
                let proven = p.native_frame_proven();
                format!(
                    "phase={:?} observed={:?}/{} frameProven={proven}",
                    p.w2_frame_phase_for_test(),
                    snap.state,
                    snap.position_ms
                )
            });
            eprintln!(
                "W2 held restore observation {label} elapsed={}ms {scope} native={actual:?}",
                restore_started.elapsed().as_millis()
            );
        };
        let resumed = tokio::time::timeout(Duration::from_secs(8), async {
            let mut next = 0;
            loop {
                if diagnostic && restore_started.elapsed().as_millis() >= next {
                    observe("host", &host, &host_owner);
                    observe("guest", &guest, &guest_owner);
                    next = restore_started.elapsed().as_millis() + 250;
                }
                let hp = {
                    let hs = host.lock();
                    hs.hls_frame_wait_test.1 > hwait
                        && hs.commit_scheduled_for.is_none()
                        && hs.playback_commit_seq == hseq + 1
                        && if delay_guest_poll {
                            hs.pending_operation_kind.as_deref() == Some("PLAY")
                                && ballot_now(&hs).is_some_and(
                                    |(scope, rev, intent, adapter, buffer, connected, ready, _)| {
                                        scope
                                            && rev == prior_ballot.revision
                                            && intent
                                            && adapter
                                            && connected
                                            && ready
                                            && buffer
                                                .is_some_and(|ms| ms >= READY_MINIMUM_BUFFER_MS)
                                    },
                                )
                        } else {
                            hs.pending_operation_id.is_none()
                                && hs.room_state == RoomState::ReadyCheck
                                && ballot_now(&hs).is_some_and(
                                    |(
                                        scope,
                                        rev,
                                        intent,
                                        adapter,
                                        buffer,
                                        connected,
                                        ready,
                                        headroom,
                                    )| {
                                        scope
                                            && rev > prior_ballot.revision
                                            && intent
                                            && adapter
                                            && connected
                                            && !ready
                                            && buffer == Some(0)
                                            && headroom == 0
                                    },
                                )
                        }
                };
                let gp = {
                    let gs = guest.lock();
                    gs.playback_commit_seq == gseq + 1
                        && if delay_guest_poll {
                            gs.hls_frame_wait_test.0 > gwait
                                && gs.pending_operation_kind.as_deref() == Some("PLAY")
                        } else {
                            gs.hls_frame_wait_test.0 == gwait && gs.pending_operation_id.is_none()
                        }
                };
                if hp
                    && gp
                    && w2_owned_paused_frame(&host).is_some_and(|p| p.abs_diff(target) <= 150)
                    && raw_unrendered(&guest_owner)
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        if resumed.is_err() {
            observe("host-failed-resumed", &host, &host_owner);
            observe("guest-failed-resumed", &guest, &guest_owner);
            if diagnostic {
                // The original 8-second oracle already failed. Stop only
                // the test's restored renderer; do not take any extra
                // playback action or change the result during inspection.
                let job = host.lock().player_render_task.take();
                if let Some(job) = job {
                    job.abort();
                    let _ = job.await;
                }
                observe("host-terminal", &host, &host_owner);
                observe("guest-terminal", &guest, &guest_owner);
                for (label, owner) in [("host", &host_owner), ("guest", &guest_owner)] {
                    let probe = owner
                        .lock()
                        .ok()
                        .and_then(|p| p.w2_terminal_frame_probe_for_test());
                    eprintln!("W2 held restore terminal {label} probe={probe:?}");
                }
            }
            panic!("did not observe W2 genuine current host frame and expected authenticated guest readiness/prepare gate, delayed={delay_guest_poll}");
        }
        let negative_ballot = ballot_now(&host.lock()).expect("actual captured guest ballot");
        if delay_guest_poll {
            eprintln!("W2 B delayed observation actual previously accepted authenticated ballot {negative_ballot:?}; current Play pending, guest current native frame unproven, no positive vote/scheduled commit");
        } else {
            eprintln!("W2 A current authenticated same-seat/source ballot {negative_ballot:?}: ready intent retained, actual current headroom0/media_ready=false; host genuinely paused, no PlayPrepare nor commit while guest renderer held");
        }
        guest.spawn_player_render_loop();
        if delay_guest_poll {
            guest.spawn_player_event_loop();
        }
        let final_start = std::time::Instant::now();
        let final_result = tokio::time::timeout(Duration::from_secs(8), async {
            let mut next = 0;
            loop {
                if diagnostic && final_start.elapsed().as_millis() >= next {
                    observe("host-both-restored", &host, &host_owner);
                    observe("guest-both-restored", &guest, &guest_owner);
                    next = final_start.elapsed().as_millis() + 250;
                }
                if playing_at(&host, target + 250)
                    && playing_at(&guest, target + 250)
                    && host.snapshot().sync.room_state == "PLAYING"
                    && guest.snapshot().sync.room_state == "PLAYING"
                    && host.lock().playback_commit_seq == hseq + 2
                    && guest.lock().playback_commit_seq == gseq + 2
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        if final_result.is_err() {
            observe("host-failed-final_result", &host, &host_owner);
            observe("guest-failed-final_result", &guest, &guest_owner);
            if diagnostic {
                for app in [&host, &guest] {
                    let job = app.lock().player_render_task.take();
                    if let Some(job) = job {
                        job.abort();
                        let _ = job.await;
                    }
                }
                observe("host-final-terminal", &host, &host_owner);
                observe("guest-final-terminal", &guest, &guest_owner);
                for (label, owner) in [("host", &host_owner), ("guest", &guest_owner)] {
                    let probe = owner
                        .lock()
                        .ok()
                        .and_then(|p| p.w2_terminal_frame_probe_for_test());
                    eprintln!("W2 both-restored terminal {label} probe={probe:?}");
                }
            }
            panic!("did not observe W2 only existing expressly requested resume after both real current frames; delayed={delay_guest_poll}");
        }
        if !delay_guest_poll {
            let now =
                ballot_now(&host.lock()).expect("actual refreshed guest current-source ballot");
            assert!(
                now.0
                    && now.1 > negative_ballot.1
                    && now.2
                    && now.3
                    && now.4.is_some_and(|ms| ms >= READY_MINIMUM_BUFFER_MS)
                    && now.5
                    && now.6
            );
            eprintln!(
                "W2 A fresh actual same-seat/source guest ballot after frame restored {now:?}"
            );
        }
        assert!(Arc::ptr_eq(
            &host_owner,
            host.lock().player.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            &guest_owner,
            guest.lock().player.as_ref().unwrap()
        ));
        eprintln!("W2 actual requested resume advanced both same owners after fresh frame proof; exactly one explicit seek commit and one subsequent requested Play commit; no extra host Play or replay");
        guest.leave_party();
        host.leave_party();
    }

    async fn w2_two_real_runtime_presentation(test_external_caption: bool) {
        use crate::media::direct::W2OwnedOrigin;
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let fixture = FixtureDirectory::new();
        let host = fixture.runtime("w2-hls-host");
        let guest = fixture.runtime("w2-hls-guest");
        // Real direct decoders use the same production Play target gate as
        // the shipping app; fake protocol-only gates are not evidence here.
        host.require_native_preflight_for_test();
        guest.require_native_preflight_for_test();
        let a = W2OwnedOrigin::new(1200, false, 0, None, None);
        let b = W2OwnedOrigin::new(1200, false, 0, None, None);
        let wrong = W2OwnedOrigin::new(1200, true, 0, None, None);
        let wrong_same = W2OwnedOrigin::alternate(1200);
        let attempt = host
            .begin_owned_creation("abcdabcdabcdabcdabcdabcdabcdabcd")
            .unwrap();
        let h = host
            .create_direct_with_destination(&attempt, a.url(), a.route(), None)
            .await
            .unwrap();
        let view = h.direct_video.as_ref().unwrap();
        assert!(view.ready && view.media_id.starts_with("direct-v6:"));
        assert!(view.duration_ms.abs_diff(7_200_000) <= 150);
        let expected = view.media_id.clone();
        // A second repository-owned generated pattern, exact same six-second
        // clock and two-hour decoded duration, different sampled identity.
        // Prove the native stream is actually playable, not merely a
        // malformed negative whose parser happened to refuse.
        let other = DirectMedia::probe(&wrong_same.url(), wrong_same.route()).unwrap();
        let mut other_player = MpvPlayer::prepare_direct(other.clone()).unwrap();
        let other_duration = other_player.duration().unwrap();
        assert!(other.timeline_matches(other_duration));
        assert_eq!(other_duration, view.duration_ms);
        assert_eq!(other_player.video_height(), Some(240));
        assert_eq!(other_player.tracks().unwrap().audio.len(), 1);
        let other_id = other.identity(other_duration);
        assert_eq!(
            other_id.version,
            crate::media::direct::DIRECT_HLS_LONG_VERSION
        );
        assert_ne!(other_id.media_id(), expected);
        eprintln!("W2 equal real native timeline {other_duration}ms with independently valid alternate sampled identity {} != {}",other_id.media_id(),expected);
        other_player.close();
        drop(other_player);
        drop(other);
        assert!(!serde_json::to_string(&h).unwrap().contains("clip.m3u8"));
        let joined = guest.join_party(h.room.invite_code.unwrap()).await.unwrap();
        assert!(!joined.direct_video.unwrap().ready);
        assert_eq!(
            guest
                .supply_direct_with_destination(wrong.url(), wrong.route())
                .await
                .unwrap_err(),
            DirectError::Mismatch.to_string()
        );
        assert!(guest.lock().player.is_none());
        assert_eq!(
            guest
                .supply_direct_with_destination(wrong_same.url(), wrong_same.route())
                .await
                .unwrap_err(),
            DirectError::Mismatch.to_string()
        );
        assert!(
            guest.lock().player.is_none(),
            "same-duration different sampled identity cannot publish a player"
        );
        let g = guest
            .supply_direct_with_destination(b.url(), b.route())
            .await
            .unwrap();
        assert!(g.direct_video.as_ref().unwrap().ready);
        assert_eq!(g.direct_video.unwrap().media_id, expected);
        for app in [&host, &guest] {
            let player = app.lock().player.clone().unwrap();
            let mut player = player.lock().unwrap();
            player.set_volume(0.0).unwrap();
            player
                .set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
                .unwrap();
        }
        let guest_decoder = guest.player_handle_for_test();
        let guest_generation = guest.snapshot().session_generation;
        host.set_ready();
        guest.set_ready();
        check(
            "W2 long HLS independently verified current source, actual paused native frames, clock and Ready quorum",
            || {
                let h = host.snapshot();
                let g = guest.snapshot();
                let source_ready = [&h, &g].iter().all(|p| {
                    p.direct_video.as_ref().is_some_and(|d| d.ready && d.media_id == expected)
                        && p.ready_vote == "accepted"
                        && p.sync.clock_calibrated
                        && p.sync.pending_operation.is_none()
                });
                let current_host = {
                    let s = host.lock();
                    AppRuntime::roster_evidence(&s).0.is_empty()
                        && s.recovery_clock_seats.len() == 1
                };
                source_ready && current_host
                    && h.participants.len() == 2
                    && h.participants.iter().all(|p| p.connected && p.media_ready)
                    && w2_owned_paused_frame(&host).is_some()
                    && w2_owned_paused_frame(&guest).is_some()
            },
        )
        .await;
        // Diagnostic only: retain the original single Play and exact 8s
        // advance predicate/deadline. A returned refusal, uncommitted vote,
        // or an actual decoder state must not be hidden by a projected clock.
        let trace_start = std::time::Instant::now();
        let initial_trace = |stage: &str, label: &str, app: &AppRuntime| {
            let (view, owner, detail) = {
                let s = app.lock();
                let (blocked, evidence) = AppRuntime::roster_evidence(&s);
                let detail = format!(
                    "nativeGate={} localSourceReady={} rawReady={} roomState={:?} clock={} recoveryClockRequired={} confirmedSeats={} rosterBlocked={} rosterReady={} rosterHeadroom={} votes={} commitScheduled={} committed={} pendingKind={:?}",
                    s.native_preflight_required,
                    AppRuntime::local_media_genuinely_ready(&s),
                    s.ready_phase,
                    s.room_state,
                    s.clock_calibrated,
                    s.recovery_clock_required,
                    s.recovery_clock_seats.len(),
                    blocked.len(),
                    evidence.player_ready,
                    evidence.buffer_ahead_ms,
                    s.operation_votes.1.len(),
                    s.commit_scheduled_for.is_some(),
                    s.last_committed_operation_id.is_some(),
                    s.pending_operation_kind,
                );
                (snapshot_from_state(&s), s.player.clone(), detail)
            };
            // Never wait for a busy decoder or read it under the room lock.
            let actual = owner.as_ref().and_then(|p| p.try_lock().ok()).map(|p| {
                let a = p.snapshot();
                format!("state={:?} pos={} frame={} seeking={:?} pause={:?} duration={:?} headroom={:?} error={:?}", a.state,a.position_ms,p.native_frame_proven(),p.property_text("seeking"),p.property_text("pause"),a.duration_ms,a.buffered_ahead_ms,a.error_message)
            });
            let same_owner = owner.as_ref().is_some_and(|owner| {
                app.lock()
                    .player
                    .as_ref()
                    .is_some_and(|now| Arc::ptr_eq(now, owner))
            });
            eprintln!("W2 initial play TRACE elapsed={}ms {stage} {label}: {} sameOwner={} actual={:?} viewRoom={} viewPlayer={}/{} adapter={:?} ready={} members={:?} pending={:?} error={:?}",trace_start.elapsed().as_millis(),detail,same_owner,actual,view.sync.room_state,view.player.state,view.player.position_ms,view.playback.lifecycle,view.ready_vote,view.participants.iter().map(|m|(m.connected,m.media_ready)).collect::<Vec<_>>(),view.sync.pending_operation.as_ref().map(|p|(&p.kind,p.committed)),view.error);
        };
        initial_trace("before-one-play", "host", &host);
        initial_trace("before-one-play", "guest", &guest);
        let receipt = host.host_play();
        eprintln!("W2 initial play exact returned receipt: room={} projectedPlayer={}/{} ready={} pending={:?} error={:?}",receipt.sync.room_state,receipt.player.state,receipt.player.position_ms,receipt.ready_vote,receipt.sync.pending_operation.as_ref().map(|p|(&p.kind,p.committed)),receipt.error);
        // An honest busy-owner refusal is separately verified by the
        // controlled test; it is NOT a successful start here. No retries.
        assert!(
            receipt.error.is_none()
                && receipt
                    .sync
                    .pending_operation
                    .as_ref()
                    .is_some_and(|p| p.kind == "PLAY"),
            "single initial Play was not admitted: {:?}",
            receipt.error
        );
        let last_trace = std::cell::Cell::new(std::time::Instant::now());
        check("W2 two actual long-HLS players advanced", || {
            if last_trace.get().elapsed() >= Duration::from_millis(250) {
                last_trace.set(std::time::Instant::now());
                initial_trace("observation", "host", &host);
                initial_trace("observation", "guest", &guest);
            }
            [&host, &guest].iter().all(|app| {
                let view = app.snapshot();
                let owner = app.lock().player.clone();
                let actual = owner
                    .as_ref()
                    .and_then(|p| p.try_lock().ok())
                    .is_some_and(|p| {
                        let snap = p.snapshot();
                        p.native_frame_proven()
                            && p.property_text("seeking").as_deref() == Some("no")
                            && p.property_text("pause").as_deref() == Some("no")
                            && snap.state == crate::media::player::PlayerState::Playing
                            && snap.position_ms > 250
                    });
                let current = owner.as_ref().is_some_and(|p| {
                    app.lock()
                        .player
                        .as_ref()
                        .is_some_and(|now| Arc::ptr_eq(now, p))
                });
                actual
                    && current
                    && view.player.position_ms > 250
                    && view.sync.room_state == "PLAYING"
            })
        })
        .await;
        initial_trace("actual-advancing-predicate-passed", "host", &host);
        initial_trace("actual-advancing-predicate-passed", "guest", &guest);
        host.host_pause();
        check("W2 both paused", || {
            [&host, &guest]
                .iter()
                .all(|app| app.snapshot().sync.room_state == "PAUSED")
        })
        .await;
        let target = 3_598_000;
        let seek = std::time::Instant::now();
        host.host_seek(target, false);
        check(
            "W2 canonical paused seek commit and projected target (not frame proof)",
            || {
                [&host, &guest].iter().all(|app| {
                    let state = app.snapshot();
                    state.sync.room_state == "PAUSED"
                        && state.player.position_ms.abs_diff(target) <= 150
                })
            },
        )
        .await;
        let caption = fixture.0.join("owned-guest-caption.srt");
        if test_external_caption {
            std::fs::write(
                &caption,
                "1\n01:59:55,000 --> 01:59:59,900\nOwned guest caption\n",
            )
            .unwrap();
        }
        // Canonical PAUSED/target is a command commitment, not an observed
        // fresh frame. Capture the exact formerly insufficient predicate.
        // A previous actual broad red is preserved; no invented delay.
        let trace = |label: &str, app: &AppRuntime, guest_caption: bool| {
            let state = app.snapshot();
            let owner = app.lock().player.clone().expect("current owned decoder");
            let mut p = owner.lock().unwrap();
            let native = p.snapshot();
            let frame = p.native_frame_proven();
            let seeking = p.property_text("seeking");
            eprintln!("W2 prior-predicate TRACE {label}: canonical={} projected={} playerState={} adapter={:?} sourceBallot={} mediaReady={:?} pending={:?}; ACTUAL state={:?} pos={} frame={} seeking={:?}",state.sync.room_state,state.player.position_ms,state.player.state,state.playback.lifecycle,state.ready_vote,state.participants.iter().map(|v|v.media_ready).collect::<Vec<_>>(),state.sync.pending_operation.as_ref().map(|v|v.kind.as_str()),native.state,native.position_ms,frame,seeking);
            assert_eq!(state.sync.room_state, "PAUSED");
            assert_ne!(
                state
                    .sync
                    .pending_operation
                    .as_ref()
                    .map(|p| p.kind.as_str()),
                Some("PLAY")
            );
            assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
            assert_ne!(native.state, crate::media::player::PlayerState::Playing);
            if !frame {
                // No fresh frame can appear while this same owner lock is
                // held. An actual local-caption attempt must be refused
                // without mutating format, guard or local presentation.
                assert_ne!(
                    state.playback.lifecycle,
                    crate::playback::contract::PlaybackLifecycle::Ready,
                    "premature real adapter Ready before new native frame"
                );
                if guest_caption {
                    let before = (
                        p.property_text("options/demuxer-lavf-format"),
                        p.property_text("options/demuxer-lavf-o"),
                    );
                    assert!(matches!(
                        p.add_subtitle_file(&caption, true),
                        Err(crate::media::player::PlayerError::NotReady)
                    ));
                    assert_eq!(
                        (
                            p.property_text("options/demuxer-lavf-format"),
                            p.property_text("options/demuxer-lavf-o")
                        ),
                        before
                    );
                    eprintln!("W2 prior-predicate actual guest unproven fresh frame refused local caption before any guard mutation");
                }
            }
            frame
        };
        let before_host_frame = trace("host", &host, false);
        trace("guest", &guest, test_external_caption);
        if !before_host_frame {
            // Probe the actual production local Play target gate while this
            // observed frame is still unavailable. No Play request/event,
            // no new authority. A fresh frame may arrive while we acquire
            // the state lock; only a still-unproven success is a defect.
            let admission = AppRuntime::native_play_target(&mut host.lock());
            let owner = host.lock().player.clone().unwrap();
            let p = owner.lock().unwrap();
            let after = p.native_frame_proven();
            eprintln!(
                "W2 prior-predicate real native host target gate accepted={} afterFrame={after}",
                admission.is_ok()
            );
            assert!(
                admission.is_err() || after,
                "production Play target gate accepted before verified current native frame"
            );
        }
        let actual_at = |app: &AppRuntime, position: u64, epoch: u64| {
            let Some(player) = app.lock().player.clone() else {
                return false;
            };
            let Ok(p) = player.try_lock() else {
                return false;
            };
            let snap = p.snapshot();
            p.native_frame_proven()
                && p.property_text("seeking").as_deref() == Some("no")
                && p.native_presentation_epoch() >= epoch
                && snap.state == crate::media::player::PlayerState::Paused
                && snap.position_ms.abs_diff(position) <= 150
        };
        check(
            "W2 both actual native same-owner fresh seek frame settled",
            || actual_at(&host, target, 0) && actual_at(&guest, target, 0),
        )
        .await;
        eprintln!("W2 two actual native 2h players seek={target}ms verified fresh frame/nonseeking elapsed={}ms",seek.elapsed().as_millis());
        // Device-local caption restored only after the exact frame proof,
        // not merely the commanded canonical pause/target.
        if test_external_caption {
            guest.add_external_subtitle(&caption, true).unwrap();
        }
        let guest_audio = guest
            .playback_tracks()
            .unwrap()
            .selected_audio
            .expect("actual guest audio selected");
        guest
            .select_playback_track(crate::media::player::TrackKind::Audio, Some(guest_audio))
            .unwrap();
        guest
            .set_device_playback_options(crate::app_runtime::DevicePlaybackOptions {
                volume: 0,
                muted: true,
                subtitle_delay_ms: 200,
                aspect: crate::app_runtime::PictureAspect::Wide,
            })
            .unwrap();
        guest.remember_native_subtitle_style(crate::playback::subtitles::SubtitleStyle {
            font_scale: 1.35,
            position_percent: 92.0,
            ..Default::default()
        });
        let caption_observed = |require_text: bool| {
            let Some(player) = guest.lock().player.clone() else {
                return false;
            };
            let Ok(mut p) = player.try_lock() else {
                return false;
            };
            let Ok(tracks) = p.tracks() else {
                return false;
            };
            let caption_matches = if test_external_caption {
                let Some(id) = crate::app_runtime::local_presentation::external_id(&*p, &caption)
                else {
                    return false;
                };
                tracks.selected_subtitle == Some(id)
                    && (!require_text
                        || p.property_text("sub-text")
                            .is_some_and(|v| v.contains("Owned guest caption")))
            } else {
                tracks.subtitles.is_empty()
                    && tracks.selected_subtitle.is_none()
                    && crate::app_runtime::local_presentation::external_id(&*p, &caption).is_none()
            };
            let aspect_matches = p.property_text("video-aspect-override").is_some_and(|v| {
                v == "16:9"
                    || v.parse::<f64>()
                        .is_ok_and(|n| (n - 16.0 / 9.0).abs() < 0.01)
            });
            caption_matches
                && aspect_matches
                && tracks.selected_audio == Some(guest_audio)
                && p.property_text("volume")
                    .and_then(|v| v.parse::<f64>().ok())
                    .is_some_and(|v| v.abs() < 0.01)
                && p.property_text("mute").as_deref() == Some("yes")
                && p.property_text("sub-scale")
                    .and_then(|v| v.parse::<f64>().ok())
                    .is_some_and(|v| (v - 1.35).abs() < 0.01)
                && p.property_text("sub-delay")
                    .and_then(|v| v.parse::<f64>().ok())
                    .is_some_and(|v| (v - 0.2).abs() < 0.01)
        };
        check(
            if test_external_caption {"W2 guest local caption and actual selected style before tail revisit"} else {"W2 actual local guest audio/mute/volume/aspect/scale/delay before tail revisit, no external caption"},
            || caption_observed(false),
        )
        .await;
        let host_decoder = host.player_handle_for_test();
        let tail = 7_196_000;
        for (position, minimum_epoch) in [(tail, 0), (1_000, 0), (tail, 2)] {
            host.host_seek(position, false);
            check("W2 actual host and guest same-owned tail seek", || {
                actual_at(&host, position, minimum_epoch)
                    && actual_at(&guest, position, minimum_epoch)
            })
            .await;
        }
        check(
            if test_external_caption {"W2 same-owned native reopen restores guest local caption/style on actual frame"} else {"W2 actual same-owned reopen restores local guest audio/mute/volume/aspect/scale/delay, separate caption gate"},
            || caption_observed(true),
        )
        .await;
        assert_eq!(host.player_handle_for_test(), host_decoder);
        assert_eq!(guest.player_handle_for_test(), guest_decoder);
        assert_eq!(guest.snapshot().session_generation, guest_generation);
        assert_eq!(guest.snapshot().direct_video.unwrap().media_id, expected);
        assert_eq!(host.snapshot().sync.room_state, "PAUSED");
        assert_eq!(guest.snapshot().sync.room_state, "PAUSED");
        assert!(host.playback_tracks().unwrap().subtitles.is_empty());
        assert!(!serde_json::to_string(&host.snapshot())
            .unwrap()
            .contains("owned-guest-caption"));
        if test_external_caption {
            eprintln!("W2 PRODUCT real two-runtimes same player IDs/source and paused canonical tail revisit; guest selected local actual caption/style/mute restored, no host caption");
        } else {
            eprintln!("W2 PRODUCT independent actual two-runtimes same player IDs/source and paused tail revisit, guest actual local audio/mute/volume/aspect/style/delay retained/restored; no external-caption acceptance claim");
        }
        host.host_seek(target, false);
        check(
            "W2 both resumed original paused mid-title target before reconnect",
            || actual_at(&host, target, 2) && actual_at(&guest, target, 2),
        )
        .await;

        let client = guest.lock().client.clone().unwrap();
        client.close_room_transport();
        check("W2 host observes owned transport loss", || {
            !host.snapshot().network.connected
        })
        .await;
        check("W2 isolated two-device logical reconnect", || {
            guest.snapshot().network.connected && host.snapshot().network.connected
        })
        .await;
        assert_eq!(guest.snapshot().session_generation, guest_generation);
        assert_eq!(guest.snapshot().direct_video.unwrap().media_id, expected);
        assert_eq!(guest.player_handle_for_test(), guest_decoder);
        assert_ne!(host.snapshot().sync.room_state, "PLAYING");
        host.set_ready();
        guest.set_ready();
        check("W2 rejoin fresh scoped readiness", || {
            guest.snapshot().ready_vote == "accepted"
                && host.snapshot().participants.iter().all(|p| p.media_ready)
        })
        .await;
        // Durable history must come from actual committed playback, not
        // simply a commanded paused seek after the first few played frames.
        host.host_play();
        check(
            "W2 actual committed playback at mid-title before durable history",
            || {
                [&host, &guest].iter().all(|app| {
                    let s = app.snapshot();
                    let Some(owner) = app.lock().player.clone() else {
                        return false;
                    };
                    let Ok(p) = owner.try_lock() else {
                        return false;
                    };
                    let native = p.snapshot();
                    s.sync.room_state == "PLAYING"
                        && native.state == crate::media::player::PlayerState::Playing
                        && p.native_frame_proven()
                        && native.position_ms > target + 250
                })
            },
        )
        .await;
        host.host_pause();
        check(
            "W2 actual both paused after committed mid-title play",
            || {
                [&host, &guest].iter().all(|app| {
                    let s = app.snapshot();
                    let Some(owner) = app.lock().player.clone() else {
                        return false;
                    };
                    let Ok(p) = owner.try_lock() else {
                        return false;
                    };
                    s.sync.room_state == "PAUSED"
                        && s.player.state == "PAUSED"
                        && p.snapshot().state == crate::media::player::PlayerState::Paused
                        && p.native_frame_proven()
                        && p.property_text("seeking").as_deref() == Some("no")
                        && p.snapshot().position_ms > target + 250
                })
            },
        )
        .await;
        let actual_paused = host.snapshot().player.position_ms;
        // Durable validated v6 resumes from actual observed source/clock,
        // never the raw origin or a title. Use ordinary leave-time hook.
        let resume_id = format!("media:{expected}");
        {
            let mut state = host.lock();
            host.capture_interrupted_session(&mut state);
        }
        let history = host.refresh_continue_watching().unwrap();
        let saved = history
            .iter()
            .find(|r| r.candidate.session_id == resume_id)
            .expect("actual v6 saved");
        assert!(saved.can_resume);
        assert_eq!(saved.candidate.media_id.as_deref(), Some(expected.as_str()));
        assert!(saved.candidate.source_label.is_none());
        let serialized = serde_json::to_string(saved).unwrap();
        assert!(
            !serialized.contains("clip.m3u8")
                && !serialized.contains("127.0.0.1")
                && !serialized.contains("http://")
        );
        let resume = host.direct_resume_candidate(&resume_id).unwrap();
        assert_eq!(resume.0, expected);
        assert_eq!(resume.1, 7_200_000);
        assert!(resume.2 > target && resume.2 <= actual_paused.saturating_add(150),"saved clock {} must be an actually committed observation near paused clock {actual_paused}",resume.2);
        use crate::providers::link_capability::{LinkAction, LinkIntent, LinkReason};
        assert!(host
            .resolve_link_capability(
                "https://owned.example/video.m3u8",
                LinkIntent::DirectResume,
                None,
                Some(&resume_id)
            )
            .permits(LinkAction::CheckDirect));
        assert_eq!(
            host.resolve_link_capability(
                "https://owned.example/video.m3u8",
                LinkIntent::DirectResume,
                None,
                Some("retired")
            )
            .reason,
            LinkReason::ContextChanged
        );
        guest.leave_party();
        host.leave_party();
        assert!(
            !guest.debug_session_owned().player_owned && !host.debug_session_owned().player_owned
        );
        let wrong_resume = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let wrong_attempt = host.begin_owned_creation(wrong_resume).unwrap();
        assert_eq!(
            host.create_direct_with_destination(
                &wrong_attempt,
                wrong_same.url(),
                wrong_same.route(),
                Some(resume.clone())
            )
            .await
            .unwrap_err(),
            DirectError::Mismatch.to_string()
        );
        assert!(!host.debug_session_owned().player_owned);
        host.cancel_owned_creation(wrong_resume);
        let right_attempt = host
            .begin_owned_creation("cccccccccccccccccccccccccccccccc")
            .unwrap();
        let result = host
            .create_direct_with_destination(
                &right_attempt,
                b.url(),
                b.route(),
                Some(resume.clone()),
            )
            .await
            .unwrap();
        assert_eq!(result.direct_video.unwrap().media_id, expected);
        check("W2 actual URL-free v6 resume revalidates independent same source and native saved frame",||actual_at(&host,resume.2,0)).await;
        eprintln!("W2 actual URL-free v6 durable history, same-duration alternate re-supply refused, independently confirmed resumed native frame={}",resume.2);
        host.leave_party();
        // A new authorized independently owned source must not resurrect the
        // retired film's local caption from a late old presentation worker.
        let next = W2OwnedOrigin::new(6, false, 0, None, None);
        let next_attempt = guest
            .begin_owned_creation("efefefefefefefefefefefefefefefef")
            .unwrap();
        let new_room = guest
            .create_direct_with_destination(&next_attempt, next.url(), next.route(), None)
            .await
            .unwrap();
        assert_ne!(new_room.direct_video.as_ref().unwrap().media_id, expected);
        assert_ne!(guest.snapshot().session_generation, guest_generation);
        let new_player = guest.lock().player.clone().unwrap();
        {
            let mut p = new_player.lock().unwrap();
            assert!(p.native_frame_proven());
            assert!(crate::app_runtime::local_presentation::external_id(&*p, &caption).is_none());
            assert!(p.tracks().unwrap().subtitles.is_empty());
        }
        guest.leave_party();
        assert!(!guest.debug_session_owned().player_owned);
        eprintln!(
            "W2 PRODUCT retired owner cannot restore caption onto new actual distinct local source"
        );
    }

    include!("../../tests/fixtures/owned-reference-bridge.rs");

    async fn verify_direct_room(input: Vec<u8>) {
        let _loopback_guard = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let fixture = FixtureDirectory::new();
        let host = fixture.runtime("host");
        let guest = fixture.runtime("guest");
        let host_origin = Origin::start(input.clone(), "\"a\"", false);
        let guest_origin = Origin::start(input.clone(), "\"b\"", false);
        let mut other_bytes = input;
        let index = other_bytes.len() / 2;
        other_bytes[index] ^= 1;
        let wrong = Origin::start(other_bytes, "\"different\"", false);

        let attempt = host
            .begin_owned_creation("0123456789abcdef0123456789abcdef")
            .unwrap();
        let created = host
            .create_direct_with_destination(
                &attempt,
                host_origin.url("/content?host-session-marker"),
                host_origin.route(),
                None,
            )
            .await
            .expect("host opens guarded native media");
        let invite = created.room.invite_code.clone().unwrap();
        assert!(created.direct_video.as_ref().unwrap().ready);
        assert!(created.media.is_none() && created.transfer.is_none());
        let joined = guest.join_party(invite).await.unwrap();
        let expected = guest.lock().direct_video.as_ref().unwrap().expected.clone();
        assert!(!joined.direct_video.as_ref().unwrap().ready);
        assert_eq!(
            guest_origin.calls(),
            0,
            "joining doesn't receive/use the host URL"
        );
        assert!(joined.media.is_none() && joined.transfer.is_none());
        assert!(!serde_json::to_string(&created)
            .unwrap()
            .contains("host-session-marker"));
        assert!(!serde_json::to_string(&expected)
            .unwrap()
            .contains("127.0.0.1"));
        let client = guest.lock().client.clone().unwrap();
        assert!(matches!(
            client.send_ready_state(true, 5_000).await.unwrap(),
            ServerResponse::ReadyAck { ready: false }
        ));
        assert!(!guest.set_ready().direct_video.unwrap().ready);
        let mismatch = guest
            .supply_direct_with_destination(wrong.url("/media"), wrong.route())
            .await
            .unwrap_err();
        assert!(
            mismatch.starts_with("MP-DIRECT-011") || mismatch.starts_with("MP-DIRECT-008"),
            "{mismatch}"
        );
        assert!(guest.lock().player.is_none());
        let loaded = guest
            .supply_direct_with_destination(guest_origin.url("/redirect"), guest_origin.route())
            .await
            .unwrap();
        assert!(loaded.direct_video.as_ref().unwrap().ready);
        assert!(guest.lock().guest_cache.is_none() && guest.lock().transfer.is_none());
        let mut wrong_timeline = expected.clone();
        wrong_timeline.duration_ms += 600;
        assert!(matches!(
            client
                .send_media_ready(true, 5_000, Some(wrong_timeline))
                .await
                .unwrap(),
            ServerResponse::ReadyAck { ready: false }
        ));
        for app in [&host, &guest] {
            app.lock()
                .player
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .set_volume(0.0)
                .unwrap();
        }
        let guest_decoder = guest.player_handle_for_test();
        let host_generation = host.snapshot().session_generation;
        let guest_generation = guest.snapshot().session_generation;

        // The receipt of the first delivery may be lost. Send the same logical
        // ballot on a fresh QUIC stream, then prove it cannot undo a later retreat.
        let scope = {
            let s = guest.lock();
            AppRuntime::ballot_source(&s).unwrap()
        };
        let retry = quic::ReadinessBallot {
            round: None,
            room: guest.lock().credentials.as_ref().unwrap().room_id.clone(),
            source: scope.clone(),
            revision: client.reserve_ready_revision(),
            ready: true,
            adapter_ready: true,
            complete_tail: false,
            buffer_ms: Some(200),
            direct: Some(expected.clone()),
        };
        client.cancel_unsent_ready_stream().await.unwrap();
        assert!(
            !host
                .lock()
                .ballots
                .contains_key(&guest.lock().local_participant.id),
            "cancelled QUIC stream did not deliver the first Ready request"
        );
        assert!(client.send_scoped_ready(&retry).await.unwrap()); // retry the unchanged intent; discard first receipt
        assert!(client.send_scoped_ready(&retry).await.unwrap());
        assert_eq!(
            host.lock().peers.iter().next().unwrap().buffer_ahead_ms,
            200
        );
        let withdrawn = quic::ReadinessBallot {
            round: None,
            revision: client.reserve_ready_revision(),
            ready: false,
            ..retry.clone()
        };
        assert!(client.send_scoped_ready(&withdrawn).await.unwrap());
        assert!(!client.send_scoped_ready(&retry).await.unwrap());
        assert!(!host.lock().peers.iter().next().unwrap().media_ready);
        guest.set_ready();
        guest.back_to_lobby();
        check("ordered immediate retreat after Ready", || {
            guest.snapshot().ready_vote == "retracted"
                && !host.lock().peers.iter().next().unwrap().media_ready
        })
        .await;
        host.set_ready();
        // Drop the first *real accepted* QUIC receipt before the local vote is
        // marked accepted; prove the production retry path obtains a new receipt.
        let delivered_before = {
            let mut s = guest.lock();
            s.ready_delivery_test.0 = true;
            s.ready_delivery_test.1
        };
        assert_eq!(guest.set_ready().ready_vote, "pending");
        check("scoped guest receipt", || {
            guest.snapshot().ready_vote == "accepted"
        })
        .await;
        assert!(guest.lock().ready_delivery_test.1 >= delivered_before + 2);
        eprintln!("M36A dropped first accepted readiness receipt; confirmed after a later transport attempt");
        check("sender's source vote at host", || {
            host.snapshot().participants.iter().all(|p| p.media_ready)
        })
        .await;
        let lobby_race = hold_guard(&guest).await;
        let second = guest.supply_direct_prepared("unused://second".into(), Destination::default(), |_,_,_,_,_| async {
            panic!("a competing candidate must be rejected before starting a second preparation");
        }).await.unwrap_err();
        assert_eq!(second, DirectError::Superseded.to_string());
        assert!(
            guest.snapshot().direct_video.unwrap().checking,
            "second request did not clear the first request's ownership"
        );
        guest.back_to_lobby();
        assert_superseded(lobby_race).await;
        assert_eq!(guest.player_handle_for_test(), guest_decoder);
        check("isolated lobby-race retraction delivered", || {
            guest.snapshot().ready_vote == "retracted"
        })
        .await;
        host.set_ready();
        guest.set_ready();
        check("new ready after independent lobby race", || {
            guest.snapshot().ready_vote == "accepted"
                && host.snapshot().participants.iter().all(|p| p.media_ready)
        })
        .await;
        // A retraction during the host's real PREPARE must cancel an already armed deadline.
        let gate = std::sync::Arc::new(tokio::sync::Notify::new());
        guest.lock().prepare_delivery_gate = Some(gate.clone());
        let cancelled = host.host_play();
        assert!(
            cancelled.sync.pending_operation.is_some(),
            "{:?}",
            cancelled.error
        );
        check(
            "guest received actual Play Prepare before withdrawing",
            || {
                let s = guest.lock();
                s.pending_operation_kind.as_deref() == Some("PLAY")
                    && s.prepare_delivery_gate.is_none()
            },
        )
        .await;
        guest.back_to_lobby();
        gate.notify_one();
        check("host drops the pending operation after retreat", || {
            host.lock().pending_operation_id.is_none()
        })
        .await;
        tokio::time::sleep(Duration::from_millis(950)).await;
        assert_ne!(host.snapshot().sync.room_state, "PLAYING");
        assert_ne!(guest.snapshot().sync.room_state, "PLAYING");
        host.set_ready();
        guest.set_ready();
        check("fresh intent receipt after retreat", || {
            guest.snapshot().ready_vote == "accepted"
                && host.snapshot().participants.iter().all(|p| p.media_ready)
        })
        .await;
        let host_decoder_before_play = host.player_handle_for_test();
        let mut actual_commits = host.lock().host_event_tx.as_ref().unwrap().subscribe();
        let held_host_play = hold_guard(&host).await;
        let held_guest_roundtrip = hold_guard(&guest).await;
        let play = host.host_play();
        eprintln!("M36A direct: host/guest ready phases {}/{}; participants={} operation={:?} canonical={}ms/{:?}ms",
            host.snapshot().ready_vote,guest.snapshot().ready_vote,host.snapshot().participants.len(),
            play.sync.pending_operation,host.snapshot().sync.position_ms,guest.snapshot().player.position_ms);
        assert!(play.sync.pending_operation.is_some(), "{:?}", play.error);
        check("both clocks moving", || {
            host.snapshot().player.position_ms > 100 && guest.snapshot().player.position_ms > 100
        })
        .await;
        assert_superseded(held_host_play).await;
        assert_eq!(host.player_handle_for_test(), host_decoder_before_play);
        let (play_id, play_count) = {
            let s = host.lock();
            (
                s.last_committed_operation_id.clone().unwrap(),
                s.playback_commit_seq,
            )
        };
        client
            .send_play_ready(play_id.clone(), true, 0, 0)
            .await
            .unwrap();
        assert_eq!(host.lock().playback_commit_seq, play_count);
        host.send_chat_message("P1 ordinary concurrent chat".into())
            .await
            .unwrap();
        guest
            .submit_call_signal(
                CallSignal {
                    signal_type: CallSignalType::Offer,
                    data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.into(),
                },
                None,
            )
            .unwrap();
        check("chat and call signaling alongside native playback", || {
            guest
                .snapshot()
                .chat
                .iter()
                .any(|message| message.body == "P1 ordinary concurrent chat")
                && host
                    .snapshot()
                    .call_signals
                    .iter()
                    .any(|signal| signal.signal_type == "OFFER")
        })
        .await;
        // Drive the same guest buffer-report entry used by the native poller.
        // An enum that says BUFFERING is not proof: inspect both independent players.
        let stalled_at = guest.snapshot().player.position_ms;
        guest.report_buffer_status(stalled_at, 190, true);
        check("both actual decoders pause after guest starvation", || {
            host.snapshot().player.state == "PAUSED"
                && guest.snapshot().player.state == "PAUSED"
                && host.snapshot().sync.strict_sync_paused
        })
        .await;
        guest.report_buffer_status(stalled_at, 6250, false);
        check("host observes actual recovery", || {
            host.snapshot().sync.room_state == "READYCHECK"
        })
        .await;
        let held = (
            host.snapshot().player.position_ms,
            guest.snapshot().player.position_ms,
        );
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert_eq!(
            held,
            (
                host.snapshot().player.position_ms,
                guest.snapshot().player.position_ms
            ),
            "recovery alone must not move either decoder"
        );
        let restarted = host.host_play();
        assert!(
            restarted.sync.pending_operation.is_some(),
            "{:?}",
            restarted.error
        );
        check("explicit host resume after strict-buffer recovery", || {
            host.snapshot().player.position_ms > held.0 + 50
                && guest.snapshot().player.position_ms > held.1 + 50
        })
        .await;
        eprintln!("M36A actual strict pause/recovery: reported {stalled_at}ms and 190→6250ms headroom; held decoder positions {held:?}; both advanced only after new host play");
        host.host_pause();
        check("authoritative pause on both", || {
            host.snapshot().sync.room_state == "PAUSED"
                && guest.snapshot().sync.room_state == "PAUSED"
        })
        .await;
        assert_superseded(held_guest_roundtrip).await;
        assert_eq!(guest.player_handle_for_test(), guest_decoder);
        eprintln!("M36A held-candidate ownership: competing request refused, lobby retreat superseded, completed play superseded, completed play/pause roundtrip superseded");
        let (pause_id, pause_count) = {
            let s = host.lock();
            (
                s.last_committed_operation_id.clone().unwrap(),
                s.playback_commit_seq,
            )
        };
        client
            .send_pause_ready(pause_id.clone(), true)
            .await
            .unwrap();
        assert_eq!(host.lock().playback_commit_seq, pause_count);
        // Place a deterministic barrier after an independent decoder completed actual
        // preroll, before it can publish a decoder prepared against the old timeline.
        let replacing = guest.clone();
        let url = guest_origin.url("/redirect");
        let dest = guest_origin.route();
        let (prepared, ready) = tokio::sync::oneshot::channel();
        let (finish, wait) = tokio::sync::oneshot::channel();
        let swap = tokio::spawn(async move {
            replacing
                .supply_direct_prepared(url, dest, |u, d, r, cancel, reporter| async move {
                    let candidate = prepare(u, d, r, cancel, reporter).await;
                    let _ = prepared.send(());
                    let _ = wait.await;
                    candidate
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(8), ready)
            .await
            .unwrap()
            .unwrap();
        host.host_seek(1_250, false);
        check(
            "both native timelines completed seek and published their paused decoded position",
            || {
                [&host, &guest].iter().all(|app| {
                    let player = app.lock().player.clone().unwrap();
                    let actual = player.lock().unwrap().snapshot();
                    let projected = app.snapshot();
                    actual.state == crate::media::player::PlayerState::Paused
                        && projected.sync.room_state == "PAUSED"
                        && projected.player.state == "PAUSED"
                        && actual.position_ms.abs_diff(1_250) <= 120
                        && projected.player.position_ms == actual.position_ms
                })
            },
        )
        .await;

        let (seek_id, seek_count) = {
            let s = host.lock();
            (
                s.last_committed_operation_id.clone().unwrap(),
                s.playback_commit_seq,
            )
        };
        client
            .send_seek_ready(seek_id.clone(), true, 0)
            .await
            .unwrap();
        assert_eq!(host.lock().playback_commit_seq, seek_count);
        // Replay the actual host COMMIT payloads as well as the guest replies.
        // A later envelope sequence is legitimate; the operation IDs are old.
        let before_replay = guest.lock().playback_commit_seq;
        let before_position = guest.snapshot().player.position_ms;
        let mut saved = Vec::new();
        while let Ok(frame) = actual_commits.try_recv() {
            let wanted = match &frame.event {
                QuicServerEvent::PlayCommit { operation_id, .. } => operation_id == &play_id,
                QuicServerEvent::PauseCommit { operation_id, .. } => operation_id == &pause_id,
                QuicServerEvent::SeekCommit { operation_id, .. } => operation_id == &seek_id,
                _ => false,
            };
            if wanted {
                saved.push(frame.event);
            }
        }
        assert_eq!(
            saved.len(),
            3,
            "captured all three original canonical commits"
        );
        let replay_watermark = {
            let mut h = host.lock();
            for event in saved.into_iter().rev() {
                AppRuntime::send_host_event(&mut h, event);
            }
            let seq = h.sync_coordinator.lock().unwrap().coordinator_event_seq;
            seq
        };
        check("real guest consumed reordered host commit replays", || {
            guest
                .lock()
                .sync_coordinator
                .lock()
                .unwrap()
                .last_peer_seq_received()
                >= replay_watermark
        })
        .await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(guest.lock().playback_commit_seq, before_replay);
        assert_eq!(guest.snapshot().player.position_ms, before_position);
        assert_eq!(guest.snapshot().sync.room_state, "PAUSED");
        eprintln!("M36A guest consumed all three exact committed host payloads, sent in reverse order; unchanged commit counter {before_replay} and position {before_position}ms");
        eprintln!(
            "M36A replayed op IDs play={play_id} pause={pause_id} seek={seek_id}; no extra commit"
        );
        finish.send(()).unwrap();
        assert_eq!(
            swap.await.unwrap().unwrap_err(),
            DirectError::Superseded.to_string()
        );
        assert_eq!(
            guest.player_handle_for_test(),
            guest_decoder,
            "stale prepared decoder may not replace the viable one"
        );
        assert_eq!(guest.snapshot().session_generation, guest_generation);
        assert!(guest
            .snapshot()
            .chat
            .iter()
            .any(|m| m.body == "P1 ordinary concurrent chat"));
        eprintln!("M36A completed seek: host={}ms guest={}ms; held replacement discarded; viable decoder retained; OP={:?}",host.snapshot().player.position_ms,guest.snapshot().player.position_ms,host.lock().last_committed_operation_id);
        // Run the ordinary leave-time history hook on the real paused room.
        // Its reverse lookup must work for either identity version, without
        // persisting an origin URL.
        {
            let mut state = host.lock();
            host.capture_interrupted_session(&mut state);
        }
        let resume = host
            .direct_resume_candidate(&format!("media:{}", expected.media_id()))
            .expect("saved direct room is eligible to resume");
        assert_eq!(resume.0, expected.media_id());
        assert!(resume.2.abs_diff(1_250) <= 120);
        use crate::providers::link_capability::{LinkAction, LinkIntent, LinkReason};
        let id = format!("media:{}", expected.media_id());
        host.refresh_continue_watching().unwrap();
        assert!(host
            .resolve_link_capability(
                "https://owned.example/fixture.mp4",
                LinkIntent::DirectResume,
                None,
                Some(&id)
            )
            .permits(LinkAction::CheckDirect));
        assert_eq!(
            host.resolve_link_capability(
                "https://owned.example/fixture.mp4",
                LinkIntent::DirectResume,
                None,
                Some("retired")
            )
            .reason,
            LinkReason::ContextChanged
        );
        assert_eq!(
            host.resolve_link_capability(
                "https://cinejoy.pk/",
                LinkIntent::DirectResume,
                None,
                Some(&id)
            )
            .reason,
            LinkReason::SiteUnapproved
        );

        // Drop only the fixture guest's owned QUIC connection: the media
        // credential and decoder stay local and need no P2P re-download.
        host.set_ready();
        guest.set_ready();
        check("both fresh votes before interrupted countdown", || {
            guest.snapshot().ready_vote == "accepted"
                && host.snapshot().participants.iter().all(|p| p.media_ready)
        })
        .await;
        let interrupted = host.request_play_countdown();
        assert!(
            interrupted.sync.pending_operation.is_some(),
            "{:?}",
            interrupted.error
        );
        client.close_room_transport();
        check("host observes fixture transport loss", || {
            !host.snapshot().network.connected
        })
        .await;
        // The normal runtime reconnect machinery may also be waking. Wait
        // for its automatic attempt, not a second manual parallel worker.
        check(
            "guest resumes transport with the same independent media",
            || guest.snapshot().network.connected && host.snapshot().network.connected,
        )
        .await;
        tokio::time::sleep(Duration::from_millis(3_150)).await;
        assert_ne!(
            host.snapshot().sync.room_state,
            "PLAYING",
            "last guest disconnected during countdown"
        );
        assert!(host.lock().pending_operation_id.is_none());
        let rejoined = guest.snapshot();
        assert_eq!(rejoined.session_generation, guest_generation);
        assert_eq!(host.snapshot().session_generation, host_generation);
        assert_eq!(rejoined.direct_video.unwrap().media_id, expected.media_id());
        assert!(rejoined.media.is_none() && rejoined.transfer.is_none());
        assert!(guest.lock().guest_cache.is_none());
        assert_eq!(guest.player_handle_for_test(), guest_decoder);
        let bad_retry = guest
            .supply_direct_with_destination(guest_origin.url("/exp"), guest_origin.route())
            .await
            .unwrap_err();
        assert!(bad_retry.starts_with("MP-DIRECT-006"));
        assert_eq!(
            guest.player_handle_for_test(),
            guest_decoder,
            "an expired retry does not discard a still-working decoder"
        );
        let replacing = guest.clone();
        let url = guest_origin.url("/redirect");
        let dest = guest_origin.route();
        let (prepared, ready) = tokio::sync::oneshot::channel();
        let (finish, wait) = tokio::sync::oneshot::channel();
        let swap = tokio::spawn(async move {
            replacing
                .supply_direct_prepared(url, dest, |u, d, r, cancel, reporter| async move {
                    let candidate = prepare(u, d, r, cancel, reporter).await;
                    let _ = prepared.send(());
                    let _ = wait.await;
                    candidate
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(8), ready)
            .await
            .unwrap()
            .unwrap();
        guest.leave_party();
        finish.send(()).unwrap();
        assert_eq!(
            swap.await.unwrap().unwrap_err(),
            DirectError::Superseded.to_string()
        );
        assert!(guest.lock().player.is_none());
        assert!(!AppRuntime::has_live_room(&guest.lock()));
        assert_eq!(guest.snapshot().screen, "PARTY_ENDED");
        host.leave_party();
        let attempt_id = "ffff0000000000000000000000000002";
        let attempt = host.begin_owned_creation(attempt_id).unwrap();
        assert!(host
            .create_owned_direct(
                &attempt,
                "https://cinejoy.pk/synthetic.mp4".into(),
                Some(id)
            )
            .await
            .unwrap_err()
            .contains("not an approved source"));
        host.cancel_owned_creation(attempt_id);
        let attempt = host
            .begin_owned_creation("0123456789abcdef0123456789abcde0")
            .unwrap();
        let resumed = host
            .create_direct_with_destination(
                &attempt,
                host_origin.url("/redirect"),
                host_origin.route(),
                Some(resume),
            )
            .await
            .expect("the same media via a fresh link resumes through native seek");
        assert!(resumed.player.position_ms.abs_diff(1_250) <= 150);
        host.leave_party();
        let local = fixture.0.join("ordinary-local.mp4");
        std::fs::write(&local, Origin::CLIP).unwrap();
        let next = host
            .create_local_party_at(Some(local.to_string_lossy().into_owned()), false, None)
            .await
            .unwrap();
        assert!(next.direct_video.is_none() && next.media.is_some());
        assert_ne!(next.session_generation, host_generation);
        host.leave_party();
    }
}
