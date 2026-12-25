//! Exactly one set of guest workers per authenticated room transport.
//! Their owner is captured at installation, not on the next timer tick.
//! Old replies, including failures, cannot be delivered into a new room or
//! into a new authenticated connection for the same invitation.
use super::guest_media_tx::RoomSource;
use super::*;

impl AppRuntime {
    pub(super) fn start_guest_workers(&self, expected: &RoomSource) {
        let mut state = self.lock();
        if !expected.owns(&state) || Self::is_host_role(&state) {
            return;
        }
        let Some(client) = expected.client.clone() else {
            return;
        };
        let owner = expected.clone();
        let runtime = self.clone();
        let listener_client = client.clone();
        let listener = tokio::spawn(async move {
            loop {
                if !owner.owns(&runtime.lock()) {
                    break;
                }
                match listener_client.listen_for_server_event().await {
                    Ok(envelope) => Self::apply_peer_event_owned(
                        &runtime.inner,
                        &envelope,
                        envelope.event.clone(),
                        Some(owner.generation()),
                        Some(&owner),
                    ),
                    Err(_) => {
                        runtime.guest_transport_failed(&owner);
                        break;
                    }
                }
            }
        });
        let runtime = self.clone();
        let owner = expected.clone();
        let clock_client = client.clone();
        let calibration = tokio::spawn(async move {
            loop {
                if !owner.owns(&runtime.lock()) {
                    break;
                }
                let mut samples = Vec::with_capacity(20);
                for probe_id in 0..20u64 {
                    if !owner.owns(&runtime.lock()) {
                        return;
                    }
                    match tokio::time::timeout(
                        Duration::from_secs(2),
                        clock_client.clock_probe(probe_id, monotonic_us()),
                    )
                    .await
                    {
                        Ok(Ok(sample)) => samples.push(sample),
                        _ => break,
                    }
                }
                if samples.len() >= 4 {
                    if let Some(estimate) = clock::estimate_offset(&samples) {
                        let rtt =
                            clock::p95_rtt_us(&samples).unwrap_or(estimate.rtt_us.max(0) as u64);
                        // Confirm the host has actually recorded the
                        // current authenticated seat before publishing the
                        // fresh clock. An absent/negative response is retried
                        // only within this captured transport's bounded task.
                        let quality = format!("{:?}", estimate.quality);
                        let mut acknowledged = false;
                        for attempt in 0..3 {
                            if !owner.owns(&runtime.lock()) {
                                return;
                            }
                            if matches!(
                                tokio::time::timeout(
                                    Duration::from_secs(2),
                                    clock_client.send_clock_result(
                                        estimate.offset_to_host_us,
                                        rtt,
                                        samples.len() as u64,
                                        &quality,
                                    ),
                                )
                                .await,
                                Ok(Ok(quic::ServerResponse::ClockResultAck { accepted: true }))
                            ) {
                                acknowledged = true;
                                break;
                            }
                            if attempt < 2 {
                                tokio::time::sleep(Duration::from_millis(150 * (attempt + 1)))
                                    .await;
                            }
                        }
                        if acknowledged {
                            let snapshot = {
                                let mut state = runtime.lock();
                                if !owner.owns(&state) {
                                    return;
                                }
                                state.clock_offset_to_host_us = estimate.offset_to_host_us;
                                state.clock_calibrated = true;
                                state.network.rtt_ms =
                                    Some((estimate.rtt_us.max(0) as u32) / 1_000);
                                snapshot_from_state(&state)
                            };
                            runtime.inner.emit(snapshot);
                        }
                    }
                }
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
        let runtime = self.clone();
        let owner = expected.clone();
        let heartbeat_client = client.clone();
        let heartbeat = tokio::spawn(async move {
            let mut failures = 0_u8;
            let mut last_watchlist_reconciliation = Instant::now();
            let mut cadence = tokio::time::interval_at(
                tokio::time::Instant::now() + HEARTBEAT_INTERVAL,
                HEARTBEAT_INTERVAL,
            );
            cadence.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                cadence.tick().await;
                if !owner.owns(&runtime.lock()) {
                    break;
                }
                match tokio::time::timeout(HEARTBEAT_INTERVAL, heartbeat_client.heartbeat_status())
                    .await
                {
                    Ok(Ok((_, policy, readiness_round))) => {
                        failures = 0;
                        let next = {
                            let mut state = runtime.lock();
                            if !owner.owns(&state) {
                                break;
                            }
                            // This existing authenticated heartbeat is the
                            // policy projection; no extra request or grant.
                            let mut changed = readiness_round.as_ref().is_some_and(|round| {
                                Self::observe_readiness_round(&mut state, round)
                            });
                            if policy.is_some_and(|stamp| {
                                state
                                    .guest_shared_control_stamp
                                    .is_none_or(|old| stamp > old)
                            }) {
                                state.guest_shared_control_stamp = policy;
                                state.shared_controls = policy.is_some_and(|stamp| stamp & 1 == 1);
                                changed = true;
                            }
                            changed.then(|| snapshot_from_state(&state))
                        };
                        if let Some(snapshot) = next {
                            runtime.inner.emit(snapshot);
                        }
                        // Low-frequency full reconciliation recovers omitted
                        // broadcasts and offline local pages without blocking
                        // heartbeat/call/player work. Immediate join/rejoin or
                        // local edits use the same bounded owner lane.
                        if last_watchlist_reconciliation.elapsed() >= Duration::from_secs(300) {
                            last_watchlist_reconciliation = Instant::now();
                            runtime.push_watchlist_owned(owner.clone());
                        }
                    }
                    _ => {
                        failures = failures.saturating_add(1);
                        if heartbeat_declares_liveness_failure(failures) {
                            runtime.guest_transport_failed(&owner);
                            break;
                        }
                    }
                }
            }
        });
        let runtime = self.clone();
        let owner = expected.clone();
        let buffer = tokio::spawn(async move {
            loop {
                tokio::time::sleep(BUFFER_STATUS_INTERVAL).await;
                let (player, cache, manifest) = {
                    let state = runtime.lock();
                    if !owner.owns(&state) {
                        break;
                    }
                    if state.room_state != RoomState::Playing || state.sync.strict_sync_paused {
                        continue;
                    }
                    (
                        media_owner::NativePlayerOwner::capture(&state),
                        state.guest_cache.clone(),
                        state.media.clone(),
                    )
                };
                // Never wait for the decoder while holding the room lock.
                // If busy, the next tick can obtain the fresh sample.
                let Some(snap) = player
                    .player
                    .as_ref()
                    .and_then(|p| p.try_lock().ok())
                    .map(|p| p.snapshot())
                else {
                    continue;
                };
                let headroom = media_owner::observed_buffer_ahead_ms(&snap, cache, manifest).await;
                let stalled = matches!(snap.state, PlayerState::Buffering);
                {
                    let mut state = runtime.lock();
                    if !owner.owns(&state) {
                        break;
                    }
                    if !player.owns(&state)
                        || state.room_state != RoomState::Playing
                        || state.sync.strict_sync_paused
                    {
                        continue;
                    }
                    state.buffer.percent = Self::transfer_percent(&state);
                    state.buffer.guest_buffer_ahead_ms = headroom;
                    state.buffer.buffering_participant =
                        stalled.then(|| state.local_participant.display_name.clone());
                    evaluate_camera_ladder_locked(&mut state);
                }
                // Serial rather than spawning a potentially unlimited backlog
                // of status RPCs. No following tick starts until this resolves.
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    client.send_buffer_status(snap.position_ms, headroom, stalled),
                )
                .await;
            }
        });
        let state = &mut *state;
        for (slot, task) in [
            (&mut state.peer_event_task, listener),
            (&mut state.calibration_task, calibration),
            (&mut state.heartbeat_task, heartbeat),
            (&mut state.buffer_status_task, buffer),
        ] {
            if let Some(old) = slot.replace(task) {
                old.abort();
            }
        }
    }

    fn guest_transport_failed(&self, owner: &RoomSource) {
        let _events = self.inner.room_event_guard();
        if !owner.owns(&self.lock()) {
            return;
        }
        // Old accepted callbacks, clock samples and queued commands cannot
        // outlive their transport even while the same invite is reconnecting.
        {
            let mut s = self.lock();
            Self::retire_guest_connection(&mut s);
        }
        let _ = Self::apply_disconnect(&self.inner);
        self.spawn_reconnect_worker();
    }
}

/// Silence from an idle demand cache is normal. Only an incomplete source
/// with actual outstanding demand and a playback shortage can be stalled.
#[derive(Default)]
pub(super) struct DemandStallClock(Option<(u64, Instant)>);
impl DemandStallClock {
    pub(super) fn sample(&mut self, active: bool, bytes: u64, now: Instant) -> bool {
        if !active {
            self.0 = None;
            return false;
        }
        match self.0 {
            Some((last, since))
                if last == bytes
                    && now.saturating_duration_since(since) >= Duration::from_secs(30) =>
            {
                self.0 = Some((bytes, now));
                true
            }
            Some((last, _)) if last == bytes => false,
            _ => {
                self.0 = Some((bytes, now));
                false
            }
        }
    }
}
