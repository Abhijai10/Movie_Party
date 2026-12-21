use super::*;
#[cfg(feature = "mpv")]
use crate::media::direct::DirectMedia;
use crate::media::direct::{Destination, DirectError, DirectIdentity};
use serde::Serialize;

#[derive(Clone, Debug, serde::Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectVideoView {
    pub media_id: String,
    pub title: String,
    pub duration_ms: u64,
    pub ready: bool,
    pub checking: bool,
}
pub(super) struct DirectRoom {
    pub(super) expected: DirectIdentity,
    actual: Option<DirectIdentity>,
    label: Option<String>,
    ticket: u64,
    checking: bool,
}

impl DirectRoom {
    pub(super) fn awaiting_link(expected: DirectIdentity) -> Self {
        Self {
            expected,
            actual: None,
            label: None,
            ticket: 0,
            checking: false,
        }
    }

    pub(super) fn checking(&self) -> bool {
        self.checking
    }

    pub(super) fn vote(&self) -> Option<DirectIdentity> {
        self.actual
            .clone()
            .filter(|actual| self.expected.matches(actual))
    }

    pub(super) fn view(&self, error: bool) -> DirectVideoView {
        DirectVideoView {
            media_id: self.expected.media_id(),
            title: self
                .label
                .as_ref()
                .map(|host| format!("Video link · {host}"))
                .unwrap_or_else(|| "Video link".to_string()),
            duration_ms: self.expected.duration_ms,
            ready: !error && self.vote().is_some(),
            checking: self.checking,
        }
    }
}

pub(super) struct PreparedDirect {
    pub(super) identity: DirectIdentity,
    label: String,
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
        room.label = Some(self.label);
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
) -> Result<PreparedDirect, String> {
    #[cfg(not(feature = "mpv"))]
    return Err(DirectError::Unsupported.to_string());
    #[cfg(feature = "mpv")]
    {
        // At most two user-requested probes across the process. Blocking DNS,
        // HTTP and libmpv preparation do not hold the room's shared lock.
        static PROBES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let permit = PROBES
            .try_acquire()
            .map_err(|_| DirectError::Superseded.to_string())?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let media = DirectMedia::probe(&_url, _destination).inspect_err(|error| {
                tracing::debug!(%error, "direct source metadata refused");
                #[cfg(test)]
                eprintln!("P1 inspect: {error}");
            })?;
            let player = MpvPlayer::prepare_direct(media.clone()).inspect_err(|error| {
                tracing::debug!(%error, "direct source preroll refused");
                #[cfg(test)]
                eprintln!("P1 decode: {error}");
            })?;
            let identity = media.identity(player.duration().ok_or(DirectError::NotSeekable)?);
            if !identity.valid() {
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
                player.verify_direct_seek(position)?;
            }
            Ok(PreparedDirect {
                label: media.source_label().to_owned(),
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
        let direct = prepare(url, destination, resume).await?;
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

    pub(crate) async fn supply_direct_video(&self, url: String) -> Result<AppSnapshot, String> {
        self.supply_direct_with_destination(url, Destination::default())
            .await
    }

    pub(super) async fn supply_direct_with_destination(
        &self,
        url: String,
        destination: Destination,
    ) -> Result<AppSnapshot, String> {
        let (room_gen, ticket, expected, position) = {
            let mut state = self.lock();
            if !Self::has_live_room(&state)
                || matches!(
                    state.room_state,
                    RoomState::Playing | RoomState::Pausing | RoomState::Seeking
                )
            {
                return Err(DirectError::Superseded.to_string());
            }
            let position = state.sync.position_ms;
            let generation = state.session_generation;
            let direct = state
                .direct_video
                .as_mut()
                .ok_or_else(|| DirectError::Superseded.to_string())?;
            if direct.checking {
                return Err(DirectError::Superseded.to_string());
            }
            direct.ticket = direct.ticket.wrapping_add(1);
            direct.checking = true;
            let ticket = direct.ticket;
            let expected = direct.expected.clone();
            self.inner.emit(snapshot_from_state(&state));
            (generation, ticket, expected, position)
        };
        let prepared = prepare(
            url,
            destination,
            (position > 0).then(|| {
                (
                    expected.media_id(),
                    expected.duration_ms,
                    position.min(expected.duration_ms.saturating_sub(1)),
                )
            }),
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
            let playing = matches!(
                state.room_state,
                RoomState::Playing | RoomState::Pausing | RoomState::Seeking
            );
            let direct = state.direct_video.as_mut().expect("current direct room");
            direct.checking = false;
            if playing {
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

        host.set_ready();
        guest.set_ready();
        check("sender's source vote at host", || {
            host.snapshot().participants.iter().all(|p| p.media_ready)
        })
        .await;
        let play = host.host_play();
        assert!(play.sync.pending_operation.is_some(), "{:?}", play.error);
        check("both clocks moving", || {
            host.snapshot().player.position_ms > 100 && guest.snapshot().player.position_ms > 100
        })
        .await;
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
        host.host_pause();
        check("authoritative pause on both", || {
            host.snapshot().sync.room_state == "PAUSED"
                && guest.snapshot().sync.room_state == "PAUSED"
        })
        .await;
        host.host_seek(1_250, false);
        check("both native timelines seek", || {
            [host.snapshot(), guest.snapshot()].iter().all(|snapshot| {
                snapshot.sync.room_state == "PAUSED"
                    && snapshot.player.position_ms.abs_diff(1_250) <= 120
            })
        })
        .await;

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

        // Drop only the fixture guest's owned QUIC connection: the media
        // credential and decoder stay local and need no P2P re-download.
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
        guest.leave_party();
        host.leave_party();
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
