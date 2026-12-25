//! One retirement boundary for create, join and leave. Only room-owned
//! resources are retired; device preferences, durable history and the phone
//! server are process-owned. Blocking player/browser close stays outside the
//! state mutex.
use super::*;

impl RuntimeInner {
    /// Serialize synchronous incoming events spanning several existing
    /// state transactions with room retirement, not with slow network awaits.
    /// Always acquire before the state mutex; never hold across an await.
    pub(super) fn room_event_guard(&self) -> MutexGuard<'_, ()> {
        self.room_event_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }
}

pub(super) fn owns_generation(state: &AppRuntimeState, generation: u64) -> bool {
    state.session_generation == generation && AppRuntime::has_live_room(state)
}

/// Retire topology, workers, and the single RoomPlayback adapter together.
/// An explicit host end grants the old server 300 ms to flush RoomClosed;
/// no replacement server, transport, or playback state is affected.
pub(super) fn retire_room_resources(
    state: &mut AppRuntimeState,
    flush_room_closed: bool,
    keep_prepared_browser: bool,
) -> DeferredTeardown {
    if let Some(preparing) = state.native_preflight.take() {
        preparing.cancel.store(true, Ordering::Release);
    }
    state.native_preflight_verified = None;
    if let Some(host) = state.host_session.take() {
        if flush_room_closed {
            let handle = host.server_handle;
            spawn_on_runtime(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                handle.abort();
            });
        } else {
            host.server_handle.abort();
        }
    }
    for worker in [
        &mut state.host_event_task,
        &mut state.peer_event_task,
        &mut state.calibration_task,
        &mut state.player_event_task,
        &mut state.player_render_task,
        &mut state.transfer_stall_watcher_task,
        &mut state.chrome_crash_watcher_task,
        &mut state.player_failure_watcher_task,
        &mut state.reconnect_task,
        &mut state.heartbeat_task,
        &mut state.buffer_status_task,
        &mut state.provider_selection_task,
        &mut state.provider_watch_task,
        &mut state.preload_task,
    ] {
        if let Some(task) = worker.take() {
            task.abort();
        }
    }
    if let Some(task) = state.transfer_task.take() {
        task.abort();
        state.old_transfer_task = Some(task);
    }
    state.preload_schedule_id = None;
    state.guest_range_transport = None;
    if let Some(client) = state.client.take() {
        client.close_room_transport();
    }
    if let Some(range) = state.range_server_handle.take() {
        range.shutdown();
    }
    // The native handle remains in DeferredTeardown while the playback
    // authority relinquishes its reference. No player destructor runs here.
    let teardown = DeferredTeardown::take(state, keep_prepared_browser);
    state.playback.detach();
    state.host_event_tx = None;
    state.served_media = None;
    state.served_rendition = None;
    state.guest_provider = crate::providers::selection::GuestSelection::default();
    state.youtube = youtube::YoutubeState::default();
    state.provider_verifying = None;
    state.provider_prepare_started = None;
    state.provider_gesture_required = false;
    state.provider_decision_sequence = 0;
    state.provider_open_attempt = None;
    state.provider_room = Arc::new(Mutex::new(
        crate::providers::selection::ProviderRoomAuthority::default(),
    ));
    teardown
}

/// Shared per-room state must not survive a generation change. Preserve
/// persisted preferences and the explicitly chosen prepared browser; neither
/// retained preference nor a former participant is proof of readiness.
pub(super) fn reset_room_projection(state: &mut AppRuntimeState) {
    state.guest_cache = None;
    state.media = None;
    state.local_media_path = None;
    state.transfer = None;
    state.buffer = BufferSnapshot {
        guest_buffer_ahead_ms: 0,
        percent: 0,
        buffering_participant: None,
        buffering_participants: Vec::new(),
        buffering_participant_ids: Vec::new(),
    };
    state.sync = SyncSnapshot {
        room_state: "CREATED".into(),
        ..SyncSnapshot::default()
    };
    state.sync_coordinator = Arc::new(Mutex::new(LocalSyncCoordinator::new()));
    state.last_estimated_drift_ms = 0;
    state.correction_count = 0;
    state.recent_corrections.clear();
    state.drift_controller.reset();
    state.provider_drift = None;
    state.provider = ProviderSnapshot {
        mode: "LOCAL_PERFECT".into(),
        provider_id: None,
        url: None,
        state: "Idle".into(),
        readiness: crate::providers::sync::ProviderReadiness::NotStarted,
        manual_sync: false,
        generic_media: None,
    };
    state.generic_guest = crate::providers::generic_source::GenericSourceLifecycle::new("");
    state.generic_media = crate::providers::generic::GenericRoomMedia::default();
    state.generic_source_token = None;
    state.generic_source_generation = state.generic_source_generation.wrapping_add(1);
    state.provider_shared_attempts.clear();
    state.chat.clear();
    state.recent_chat.clear();
    state.reactions.clear();
    state.reaction_limiter = ReactionRateLimiter::default();
    state.peer_social.clear();
    state.player_snapshot = PlayerSnapshot::default();
    state.player_tracks = None;
    state.call.status = CallRuntimeStatus::Unavailable;
    state.call.connected = false;
    state.call.camera = CameraState::disabled();
    state.call.microphone.enabled = false;
    state.call.camera_notice = None;
    state.call.capture_revision = state.call.capture_revision.wrapping_add(1);
    state.camera_tier_changed_at = None;
    state.camera_notice_tier = None;
    apply_movie_ducking(state);
    state.call_signals.clear();
    state.call_signal_ledger.reset();
    state.local_participant.connected = false;
    state.local_participant.media_ready = false;
    state.local_participant.buffer_ahead_ms = 0;
    state.local_participant.camera_enabled = false;
    state.local_participant.microphone_enabled = false;
    state.local_readiness = ParticipantReadiness::not_ready("new-room");
    state.peers.clear();
    state.invite = None;
    state.credentials = None;
    state.shared_controls = false;
    state.shared_controls_flag = Arc::new(AtomicU64::new(0));
    state.guest_shared_control_stamp = None;
    state.party_measured_uplink_bps = None;
    state.party_measured_uplink_at_ms = None;
    state.network.connected = false;
    state.network.goodput_bps = 0;
    state.network.rtt_ms = None;
    state.network.path = "Not connected".into();
    state.clock_offset_to_host_us = 0;
    state.clock_calibrated = false;
    state.recovery_clock_required = false;
    state.recovery_clock_seats.clear();
    state.reconnect_epoch = state.reconnect_epoch.wrapping_add(1);
    state.peer_rtt_p95_us = None;
    state.pending_operation_id = None;
    state.pending_operation_kind = None;
    state.pending_operation_target_ms = 0;
    state.pending_operation_execute_at_us = 0;
    state.pending_play_lead_us = 0;
    state.pending_operation_resume_after = false;
    state.last_committed_operation_id = None;
    state.commit_scheduled_for = None;
    state.committed_playback = None;
    state.native_host_anchor = None;
    state.native_watch_observation = None;
    state.native_watch_checkpoint = None;
    state.provider_watch_observation = None;
    state.dismissed_watch_scope = None;
    state.pending_guest_control = None;
    state.pending_guest_schedule = None;
    state.pending_preload_state = None;
    state.episode_launch = None;
    state.episode_hold_event_seq = 0;
    state.current_episode = None;
    state.episode_ready_wait = None;
    state.episode_cancel_revision = state.episode_cancel_revision.wrapping_add(1);
    state.rendition_switch = None;
    state.prepared_rendition = None;
    state.rendition_benefit_guard = Default::default();
    state.applied_quality_tier = crate::media::quality::QualityTier::Original;
    state.quality_samples.clear();
    state.last_quality_sample_at = None;
    state.last_recovery = None;
    state.error = None;
    state.room_state = RoomState::Created;
    state.screen = "HOME".into();
}

/// The exact retired room's history/cache decision and blocking resources.
/// No state mutex is held by finish: history remains valid after retirement,
/// but its UI prompt can only be published into the same ended generation.
pub(super) struct EndedRoom {
    teardown: DeferredTeardown,
    history: Option<(
        Arc<crate::storage::sqlite::MoviePartyDb>,
        crate::continue_watching::ContinueCandidate,
        u64,
    )>,
    retention: Option<(Arc<crate::storage::sqlite::MoviePartyDb>, String)>,
    snapshot: AppSnapshot,
    generation: u64,
}

impl EndedRoom {
    pub(super) fn capture(
        runtime: &AppRuntime,
        state: &mut AppRuntimeState,
        flush: bool,
        remote_reason: Option<String>,
    ) -> Self {
        let history = runtime
            .interrupted_session_record(state)
            .map(|(db, c)| (db, c, runtime.inner.history_epoch.load(Ordering::Acquire)));
        let retention = if state.guest_cache.is_some() && state.local_participant.role == "Guest" {
            state
                .db
                .clone()
                .zip(state.media.as_ref().map(|m| m.media_id.clone()))
        } else {
            None
        };
        let retired_credentials = state.credentials.clone();
        let teardown = retire_room_resources(state, flush, false);
        reset_room_projection(state);
        state.credentials = retired_credentials;
        state.call.status = CallRuntimeStatus::Ended;
        state.local_participant.role = if remote_reason.is_some() {
            "Guest".into()
        } else {
            "Host".into()
        };
        state.screen = "PARTY_ENDED".into();
        state.room_state = RoomState::Ended;
        if remote_reason.is_some() {
            state.network.path = "Party ended by the host".into();
        }
        state.error = remote_reason;
        bump_session_generation(state);
        sync_room_snapshot(state);
        Self {
            teardown,
            history,
            retention,
            snapshot: snapshot_from_state(state),
            generation: state.session_generation,
        }
    }
    pub(super) fn finish(self, runtime: &AppRuntime) -> AppSnapshot {
        self.teardown.run();
        if let Some((db, candidate, epoch)) = self.history {
            let _gate = runtime
                .inner
                .history_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if epoch == runtime.inner.history_epoch.load(Ordering::Acquire) {
                let _ = db.upsert_continue_watching(&candidate);
                let _ = db.prune_continue_watching(crate::continue_watching::MAX_RECORDED_SESSIONS);
            }
        }
        let entry = self.retention.and_then(|(db, media_id)| {
            db.list_cache_entries()
                .ok()
                .and_then(|entries| entries.into_iter().find(|entry| entry.media_id == media_id))
        });
        let mut state = runtime.lock();
        if state.session_generation != self.generation {
            return self.snapshot;
        }
        if let Some(entry) = entry {
            state.retention_prompt = Some(entry);
        }
        snapshot_from_state(&state)
    }
}
