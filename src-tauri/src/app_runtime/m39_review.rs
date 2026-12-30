//! Non-vacuous regression coverage for M39 ownership; actual loopback room
//! creation and rejoin, an intentionally stalled native handle and no GUI.
use super::*;
use crate::media::player::{PlayerTrack, PlayerTracks, TrackKind};

pub(super) struct Loopback(Option<std::ffi::OsString>);
impl Loopback {
    pub(super) fn start() -> Self {
        let old = std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK");
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        Self(old)
    }
}
impl Drop for Loopback {
    fn drop(&mut self) {
        if let Some(old) = self.0.take() {
            std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", old);
        } else {
            std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacement_create_and_join_retire_adapter_call_and_previous_room_events() {
    let _loopback = Loopback::start();
    let host = AppRuntime::new_without_emitter();
    let other = AppRuntime::new_without_emitter();
    let guest = AppRuntime::new_without_emitter();
    let first = host.create_local_party(None, false).await.unwrap();
    let first_generation = first.session_generation;
    {
        let mut state = host.lock();
        state
            .playback
            .install_remote(playback::runtime::PlaybackRoute::GenericWeb, |_| {
                playback::contract::CommandOutcome::Accepted
            });
        state.call.connected = true;
        state.call.status = CallRuntimeStatus::Connected;
        state.call.microphone.enabled = true;
        state.local_participant.microphone_enabled = true;
        state.shared_controls = true;
        state.shared_controls_flag.store(3, Ordering::Release);
        state.local_media_path = Some("retired-file".into());
        state.clock_calibrated = true;
        state.clock_offset_to_host_us = 1234;
        state.peer_rtt_p95_us = Some(777);
        state.pending_operation_id = Some("old-op".into());
    }
    host.host_send_chat("Retired text".into()).unwrap();
    let next = host.create_local_party(None, false).await.unwrap();
    assert_ne!(next.session_generation, first_generation);
    assert!(!next.call.connected && !next.call.microphone.enabled);
    assert!(!next.participants[0].microphone_enabled && !next.room.shared_controls);
    assert!(next.chat.is_empty());
    {
        let state = host.lock();
        assert!(!state.playback.has_active_adapter());
        assert!(state.pending_operation_id.is_none() && state.local_media_path.is_none());
        assert!(!state.clock_calibrated && state.peer_rtt_p95_us.is_none());
    }
    host.apply_host_event_owned(
        first_generation,
        QuicHostEvent::PeerAuthenticated {
            seat: None,
            device_id: "retired-peer".into(),
            display_name: "retired".into(),
        },
    );
    host.apply_host_event_owned(
        first_generation,
        QuicHostEvent::ClockResultReceived {
            broadcaster_device_id: "retired-peer".into(),
            seat: None,
            applied: Arc::new(AtomicBool::new(false)),
            offset_to_host_us: 99000,
            rtt_p95_us: 111,
            sample_count: 20,
            quality: "old".into(),
        },
    );
    assert!(!host
        .snapshot()
        .participants
        .iter()
        .any(|p| p.id == "retired-peer"));
    assert!(!host.lock().clock_calibrated);
    let code = next.room.invite_code.unwrap();
    guest.join_party(code.clone()).await.unwrap();
    let old = guest_media_tx::RoomSource::capture(&guest.lock());
    let old_gen = old.generation();
    let host_id = host.inner.identity().device_id;
    let old_room = guest.snapshot().room.room_id.unwrap();
    let event = QuicServerEvent::RoomClosed {
        reason: "retired delivery".into(),
        host_display_name: "Fixture".into(),
    };
    let envelope = EventEnvelope {
        v_major: crate::protocol::ENVELOPE_V_MAJOR,
        v_minor: crate::protocol::ENVELOPE_V_MINOR,
        room_id: old_room.clone(),
        seq: 9999,
        sender: host_id,
        sent_mono_us: monotonic_us(),
        event: event.clone(),
    };
    // Same invitation is a fresh authenticated connection, not the previous
    // generation. Old closure must not shut down this new seat.
    assert!(
        guest.join_party(code.clone()).await.is_err(),
        "same-room rejoin also requires explicit leave"
    );
    guest.leave_party();
    guest.join_party(code).await.unwrap();
    assert_ne!(guest.snapshot().session_generation, old_gen);
    SelfCheck::deliver(&guest, &envelope, event, &old);
    assert!(guest.snapshot().room.active);
    assert_ne!(guest.snapshot().screen, "PARTY_ENDED");
    host.leave_party();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if guest.snapshot().screen == "PARTY_ENDED" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("actual host close broadcast");
    {
        let state = guest.lock();
        assert!(
            state.client.is_none()
                && state.peer_event_task.is_none()
                && state.heartbeat_task.is_none()
        );
        assert!(state.buffer_status_task.is_none() && state.calibration_task.is_none());
        assert!(!state.playback.has_active_adapter() && !state.call.connected);
    }
    host.create_local_party(None, false).await.unwrap();
    // Replacement host→guest must not retain the old host's sender or flag.
    let invite = other
        .create_local_party(None, false)
        .await
        .unwrap()
        .room
        .invite_code
        .unwrap();
    assert!(
        host.join_party(invite.clone()).await.is_err(),
        "new invitation cannot implicitly end a host room"
    );
    host.leave_party();
    let joined = host.join_party(invite).await.unwrap();
    assert_eq!(joined.room.role, "GUEST");
    let state = host.lock();
    assert!(state.host_event_tx.is_none() && state.served_media.is_none());
    assert_eq!(state.shared_controls_flag.load(Ordering::Acquire), 0);
    assert!(!state.local_participant.media_ready && !state.call.connected);
    drop(state);
    host.leave_party();
    guest.leave_party();
    other.leave_party();
}

struct SelfCheck;
impl SelfCheck {
    fn deliver(
        runtime: &AppRuntime,
        envelope: &EventEnvelope,
        event: QuicServerEvent,
        old: &guest_media_tx::RoomSource,
    ) {
        AppRuntime::apply_peer_event_owned(
            &runtime.inner,
            envelope,
            event,
            Some(old.generation()),
            Some(old),
        );
    }
}

struct TrackFixture {
    id: i64,
    selected: Option<i64>,
    entered: Arc<AtomicBool>,
    release: Arc<AtomicBool>,
    writes: Arc<AtomicU64>,
    volume: f32,
}
impl LocalPlayer for TrackFixture {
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
    fn set_volume(&mut self, volume: f32) -> Result<(), PlayerError> {
        self.volume = volume;
        Ok(())
    }
    fn set_playback_rate(&mut self, _: f32) -> Result<(), PlayerError> {
        Ok(())
    }
    fn snapshot(&self) -> LibPlayerSnapshot {
        LibPlayerSnapshot {
            volume: self.volume,
            ..Default::default()
        }
    }
    fn duration(&self) -> Option<u64> {
        Some(10000)
    }
    fn buffered_ahead_ms(&self) -> Option<u64> {
        Some(10000)
    }
    fn error_message(&self) -> Option<String> {
        None
    }
    fn close(&mut self) {}
    fn video_height(&self) -> Option<u32> {
        Some(360)
    }
    fn tracks(&mut self) -> Result<PlayerTracks, PlayerError> {
        self.entered.store(true, Ordering::Release);
        let until = Instant::now() + Duration::from_secs(3);
        while !self.release.load(Ordering::Acquire) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(PlayerTracks {
            audio: vec![PlayerTrack {
                id: self.id,
                kind: TrackKind::Audio,
                language: None,
                title: None,
                codec: None,
            }],
            selected_audio: self.selected,
            ..Default::default()
        })
    }
    fn set_properties(&mut self, p: &[(String, String)]) -> Result<(), PlayerError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.selected = p
            .iter()
            .find(|(key, _)| key == "aid")
            .and_then(|(_, v)| v.parse().ok());
        Ok(())
    }
}
type FixtureHandles = (
    Arc<Mutex<dyn LocalPlayer + Send + Sync>>,
    Arc<AtomicBool>,
    Arc<AtomicBool>,
    Arc<AtomicU64>,
);
fn fixture(id: i64, park: bool) -> FixtureHandles {
    let entered = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(!park));
    let writes = Arc::new(AtomicU64::new(0));
    let player = Arc::new(Mutex::new(TrackFixture {
        id,
        selected: None,
        entered: entered.clone(),
        release: release.clone(),
        writes: writes.clone(),
        volume: 1.0,
    }));
    (player, entered, release, writes)
}

#[test]
fn in_flight_track_selection_cannot_select_or_publish_into_replacement_and_call_does_not_wait() {
    let runtime = AppRuntime::new_without_emitter();
    let (old, entered, release, _) = fixture(17, true);
    let (new, _, _, new_writes) = fixture(23, false);
    {
        let mut state = runtime.lock();
        state.player = Some(old.clone());
        state.playback.install_native(old);
        state.call.connected = true;
        state.call.status = CallRuntimeStatus::Connected;
    }
    let selection = runtime.clone();
    let job =
        std::thread::spawn(move || selection.select_playback_track(TrackKind::Audio, Some(17)));
    let until = Instant::now() + Duration::from_secs(2);
    while !entered.load(Ordering::Acquire) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(entered.load(Ordering::Acquire));
    // The decoder is intentionally blocked. Local capture and chat state are
    // distinct from that mutex; quality stays honestly unmeasured.
    let start = Instant::now();
    assert!(runtime.set_microphone_enabled(true).call.microphone.enabled);
    assert!(runtime.advanced_context().source_height.is_none());
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "capture and context stalled {elapsed:?}"
    );
    {
        let mut state = runtime.lock();
        state.player = Some(new.clone());
        state.playback.install_native(new);
        state.player_tracks = None;
    }
    release.store(true, Ordering::Release);
    assert!(job.join().unwrap().unwrap_err().contains("movie changed"));
    assert_eq!(new_writes.load(Ordering::Acquire), 0);
    assert!(runtime.snapshot().player_tracks.is_none());
    assert_eq!(
        runtime.playback_tracks().unwrap().ids(TrackKind::Audio),
        vec![23]
    );
    assert_eq!(runtime.advanced_context().source_height, Some(360));
    eprintln!(
        "M39 busy-decoder call + coherent context: {:.3} ms; replacement writes 0",
        elapsed.as_secs_f64() * 1000.0
    );
}

#[test]
fn recovery_failures_do_not_remove_call_chat_or_local_media_authority() {
    let runtime = AppRuntime::new_without_emitter();
    let (player, _, _, _) = fixture(17, false);
    {
        let mut state = runtime.lock();
        state.player = Some(player.clone());
        state.playback.install_native(player);
        state.call.connected = true;
        state.call.status = CallRuntimeStatus::Connected;
        state.chat.push(ChatSnapshot {
            id: "kept".into(),
            sender: "fixture".into(),
            body: "kept".into(),
            created_host_time_us: 1,
        });
    }
    let failure = runtime.handle_failure_event(FailureEvent::PlayerFailure);
    assert!(failure.call.connected);
    assert_eq!(failure.chat.len(), 1);
    assert!(failure.last_recovery.is_some());
    let route = runtime.lock().playback.route();
    let off = runtime.set_call_mode(CallMode::Off);
    assert!(!off.call.connected);
    assert_eq!(runtime.lock().playback.route(), route);
    assert_eq!(
        runtime.playback_tracks().unwrap().ids(TrackKind::Audio),
        vec![17]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_watchlist_removal_reaches_host_and_survives_a_rejoin() {
    let _loopback = Loopback::start();
    let host = AppRuntime::new_without_emitter();
    let guest = AppRuntime::new_without_emitter();
    for app in [&host, &guest] {
        app.lock().db = Some(Arc::new(
            crate::storage::sqlite::MoviePartyDb::open_in_memory().unwrap(),
        ));
    }
    let invite = host
        .create_local_party(None, false)
        .await
        .unwrap()
        .room
        .invite_code
        .unwrap();
    guest.join_party(invite.clone()).await.unwrap();
    let row = host
        .add_watchlist_entry(WatchlistInput {
            title: "Synthetic movie".into(),
            year: None,
            tmdb_id: None,
            poster_path: None,
            source_kind: "online".into(),
            media_id: None,
        })
        .unwrap()
        .remove(0);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if guest
                .list_watchlist()
                .unwrap()
                .iter()
                .any(|e| e.entry_id == row.entry_id)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    guest.remove_watchlist_entry(&row.entry_id).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if host.list_watchlist().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let db = host.lock().db.clone().unwrap();
    assert!(db
        .list_watchlist_entries()
        .unwrap()
        .iter()
        .any(|e| e.entry_id == row.entry_id && e.deleted));
    db.merge_watchlist_entries(&[row]).unwrap();
    assert!(host.list_watchlist().unwrap().is_empty());
    guest.leave_party();
    guest.join_party(invite).await.unwrap();
    assert!(guest.list_watchlist().unwrap().is_empty());
    guest.leave_party();
    host.leave_party();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn latest_call_ducking_is_applied_by_the_one_owned_native_poll() {
    let runtime = AppRuntime::new_without_emitter();
    let (player, _, _, _) = fixture(17, false);
    {
        let mut state = runtime.lock();
        state.player = Some(player.clone());
        state.playback.install_native(player.clone());
        state.call.connected = true;
        state.call.status = CallRuntimeStatus::Connected;
    }
    runtime.spawn_player_event_loop();
    for (enabled, volume) in [(true, 0.25), (false, 1.0)] {
        runtime.set_microphone_enabled(enabled);
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if (player.lock().unwrap().snapshot().volume - volume).abs() < 0.001 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("decoder consumed current call volume");
    }
    runtime.leave_party();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sequential_authenticated_visitors_cannot_grow_disconnected_roster_forever() {
    let _loopback = Loopback::start();
    let host = AppRuntime::new_without_emitter();
    let invite = host
        .create_local_party(None, false)
        .await
        .unwrap()
        .room
        .invite_code
        .unwrap();
    for _ in 0..8 {
        let guest = AppRuntime::new_without_emitter();
        let id = guest.inner.identity().device_id;
        guest.join_party(invite.clone()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if host.lock().peers.get(&id).is_some_and(|p| p.connected) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(host.lock().peers.len() <= quic::MAX_GUESTS);
        guest.leave_party();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let disconnected = {
                    let state = host.lock();
                    !state.peers.get(&id).is_some_and(|p| p.connected)
                        && state
                            .member_control
                            .as_ref()
                            .is_some_and(|m| m.seated_count() == 0)
                };
                if disconnected {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
    host.leave_party();
}

#[test]
fn retired_history_cannot_overwrite_a_newer_resume_position() {
    let db = crate::storage::sqlite::MoviePartyDb::open_in_memory().unwrap();
    let mut entry = crate::continue_watching::ContinueCandidate {
        session_id: "local-fixture".into(),
        media_id: Some("fixture".into()),
        media_title: "Fixture".into(),
        source_kind: "localFile".into(),
        source_label: None,
        position_ms: 90000,
        duration_ms: Some(300000),
        participants: vec!["Host".into()],
        updated_at_ms: 2000,
        room_id: Some("new".into()),
        interrupted_playback: false,
    };
    db.upsert_continue_watching(&entry).unwrap();
    entry.updated_at_ms = 1000;
    entry.position_ms = 30000;
    entry.room_id = Some("old".into());
    db.upsert_continue_watching(&entry).unwrap();
    let saved = db.list_continue_watching().unwrap().remove(0);
    assert_eq!(saved.position_ms, 90000);
    assert_eq!(saved.room_id.as_deref(), Some("new"));
}

#[test]
fn demand_stall_clock_requires_incomplete_active_work_and_progress_resets_it() {
    let mut clock = guest_workers::DemandStallClock::default();
    let start = Instant::now();
    assert!(!clock.sample(false, 500, start));
    assert!(!clock.sample(false, 500, start + Duration::from_secs(90)));
    assert!(!clock.sample(true, 0, start + Duration::from_secs(90)));
    assert!(!clock.sample(true, 0, start + Duration::from_secs(119)));
    assert!(clock.sample(true, 0, start + Duration::from_secs(120)));
    assert!(!clock.sample(true, 1, start + Duration::from_secs(140)));
    assert!(!clock.sample(true, 1, start + Duration::from_secs(169)));
    assert!(!clock.sample(false, 1, start + Duration::from_secs(200)));
    assert!(!clock.sample(true, 1, start + Duration::from_secs(250)));
    let demand = crate::media::transfer::ChunkDemandHandle::new();
    demand.request(0, crate::media::transfer::ChunkPriority::Critical);
    assert!(demand.has_pending());
    let request = demand.pop_next().unwrap();
    assert!(demand.is_empty() && demand.has_pending());
    demand.finish_fetch(request.index);
    assert!(!demand.has_pending());
}
