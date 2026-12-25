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
            let player = MpvPlayer::prepare_direct_cancellable(media.clone(), &_cancel)
                .inspect_err(|error| {
                    tracing::debug!(%error, "direct source preroll refused");
                    #[cfg(test)]
                    eprintln!("P1 decode: {error}");
                })?;
            let identity = media.identity(player.duration().ok_or(DirectError::NotSeekable)?);
            if !identity.valid() || !media.timeline_matches(identity.duration_ms) {
                return Err(DirectError::NotSeekable);
            }
            let mut player = player;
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
            return decide_official_title(url, context);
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
        decide(url, intent, expected)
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
        self.inner.emit(snap.clone());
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
        self.inner.emit(snap.clone());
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
            let app = AppRuntime::new_with_key_store_for_test(Arc::new(
                crate::secure::FakeKeyStore::new(),
            ));
            app.init_db_at_path(&self.0.join(format!("{name}.sqlite")));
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
        let runtime = f.runtime("retention");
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
        let runtime = f.runtime("retention");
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
