//! Native power/transport recovery uses actual monotonic-clock evidence and
//! authenticated seat ownership, never webview visibility or wall time.
use super::*;

#[derive(Clone, Copy, Debug)]
struct PowerSample {
    awake_ms: u64,
    continuous_ms: u64,
}

impl PowerSample {
    fn slept_since(self, previous: Self) -> bool {
        self.awake_ms
            .checked_sub(previous.awake_ms)
            .zip(self.continuous_ms.checked_sub(previous.continuous_ms))
            .is_some_and(|(awake, continuous)| continuous.saturating_sub(awake) >= 500)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn sample_power() -> Option<PowerSample> {
    fn ms(clock: libc::clockid_t) -> Option<u64> {
        let mut ts = std::mem::MaybeUninit::<libc::timespec>::uninit();
        if unsafe { libc::clock_gettime(clock, ts.as_mut_ptr()) } != 0 {
            return None;
        }
        let ts = unsafe { ts.assume_init() };
        u64::try_from(ts.tv_sec)
            .ok()?
            .checked_mul(1000)?
            .checked_add(u64::try_from(ts.tv_nsec).ok()? / 1_000_000)
    }
    #[cfg(target_os = "macos")]
    let (awake, continuous) = (libc::CLOCK_UPTIME_RAW, libc::CLOCK_MONOTONIC_RAW);
    #[cfg(target_os = "linux")]
    let (awake, continuous) = (libc::CLOCK_MONOTONIC, libc::CLOCK_BOOTTIME);
    let first = ms(awake)?;
    let inclusive = ms(continuous)?;
    let last = ms(awake)?;
    // A descheduled sample pair is not evidence. Only compare tightly
    // bracketed clocks, both monotonic and independent of time-of-day.
    (last.checked_sub(first)? <= 100).then_some(PowerSample {
        awake_ms: first + (last - first) / 2,
        continuous_ms: inclusive,
    })
}

#[cfg(windows)]
fn sample_power() -> Option<PowerSample> {
    use windows_sys::Win32::System::{
        SystemInformation::GetTickCount64, WindowsProgramming::QueryUnbiasedInterruptTime,
    };
    let awake = || {
        let mut value = 0u64;
        (unsafe { QueryUnbiasedInterruptTime(&mut value) } != 0).then_some(value / 10_000)
    };
    let first = awake()?;
    let inclusive = unsafe { GetTickCount64() };
    let last = awake()?;
    (last.checked_sub(first)? <= 100).then_some(PowerSample {
        awake_ms: first + (last - first) / 2,
        continuous_ms: inclusive,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn sample_power() -> Option<PowerSample> {
    None
}

#[derive(Default)]
struct PowerWatch(Option<(PlaybackIntentScope, PowerSample)>);
impl PowerWatch {
    fn observe(
        &mut self,
        owner: Option<PlaybackIntentScope>,
        sample: Option<PowerSample>,
    ) -> Option<PlaybackIntentScope> {
        let Some(owner) = owner else {
            self.0 = None;
            return None;
        };
        // A failed or descheduled sample is not proof of either wake or
        // continuity. Keep the last valid same-owner clocks for comparison,
        // but a new source/room must always establish its own baseline.
        if self.0.is_some_and(|(prior, _)| prior != owner) {
            self.0 = None;
        }
        let sample = sample?;
        let previous = self.0.replace((owner, sample));
        previous.and_then(|(_, before)| sample.slept_since(before).then_some(owner))
    }
}

impl AppRuntime {
    pub fn spawn_power_watch(&self) {
        let mut state = self.lock();
        if state.shutting_down
            || state
                .power_task
                .as_ref()
                .is_some_and(|task| !task.inner().is_finished())
        {
            return;
        }
        let runtime = self.clone();
        state.power_task = Some(tauri::async_runtime::spawn(async move {
            let mut watch = PowerWatch::default();
            loop {
                let owner = {
                    let state = runtime.lock();
                    if state.shutting_down {
                        break;
                    }
                    Self::has_live_room(&state).then(|| PlaybackIntentScope::capture(&state))
                };
                if let Some(owner) = watch.observe(owner, owner.and_then(|_| sample_power())) {
                    runtime.recover_discontinuous_room(owner, FailureEvent::SleepWake);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }));
    }

    /// Actual production detector + recovery entry with injected monotonic
    /// observations; only compiled for test/debug, never a webview command.
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn sample_power_transition_for_test(
        &self,
        awake_delta_ms: u64,
        continuous_delta_ms: u64,
    ) -> bool {
        let owner = {
            let s = self.lock();
            Self::has_live_room(&s).then(|| PlaybackIntentScope::capture(&s))
        };
        let mut watch = PowerWatch::default();
        watch.observe(
            owner,
            Some(PowerSample {
                awake_ms: 100,
                continuous_ms: 100,
            }),
        );
        if let Some(owner) = watch.observe(
            owner,
            Some(PowerSample {
                awake_ms: 100 + awake_delta_ms,
                continuous_ms: 100 + continuous_delta_ms,
            }),
        ) {
            self.recover_discontinuous_room(owner, FailureEvent::SleepWake);
            true
        } else {
            false
        }
    }

    /// A true platform suspension or loss of the authorized local interface
    /// retires that exact live room's time-sensitive authority. Normal window
    /// hiding and single peer loss do not invoke the host-wide path.
    pub(super) fn recover_discontinuous_room(
        &self,
        owner: PlaybackIntentScope,
        event: FailureEvent,
    ) {
        let events = self.inner.room_event_guard();
        let provider_pause = {
            let mut s = self.lock();
            if !owner.owns(&s) || !Self::has_live_room(&s) || s.shutting_down {
                return;
            }
            let provider_pause = Self::freeze_for_transport_recovery(&mut s);
            // Invalidate seats atomically without blocking/removing the people.
            // A fresh authenticated connection must establish a new seat.
            if Self::is_host_role(&s) {
                if let Some(control) = &s.member_control {
                    control.retire_connections();
                }
                s.recovery_clock_seats.clear();
            } else {
                Self::retire_guest_connection(&mut s);
            }
            s.peers.mark_all_disconnected();
            s.ballots.clear();
            s.ready_revision = 0;
            s.ready_phase = "invalidated";
            s.local_readiness = ParticipantReadiness::not_ready("transport discontinuity");
            s.local_participant.media_ready = false;
            let mut coordinator = s.sync_coordinator.lock().unwrap_or_else(|e| e.into_inner());
            coordinator.host_ready(ParticipantReadiness::not_ready("transport discontinuity"));
            let _ = coordinator.peer_disconnected();
            drop(coordinator);
            apply_recovery_to_state(&mut s, event, recovery_plan(event));
            s.network.connected = false;
            s.network.path = "Reconnecting; fresh clock and readiness required".into();
            s.room_state = RoomState::Reconnecting;
            sync_room_snapshot(&mut s);
            provider_pause
        };
        if !Self::is_host_role(&self.lock()) {
            self.spawn_reconnect_worker();
        }
        drop(events);
        if let Some((id, position)) = provider_pause {
            self.dispatch_provider_commit("PAUSE", position, &id);
        }
        // The room event guard is retained until the caller has issued the
        // correct room's reconnect request; no new room can be borrowed.
        self.inner.emit(self.snapshot());
    }

    /// Preserve the one owned decoder, pause it through RoomPlayback, and
    /// invalidate old operations before a late clock/seek/play callback.
    pub(super) fn freeze_for_transport_recovery(s: &mut AppRuntimeState) -> Option<(String, u64)> {
        Self::sync_player_snapshot(s);
        let may_be_playing = matches!(
            s.room_state,
            RoomState::Playing | RoomState::Pausing | RoomState::Seeking | RoomState::Buffering
        ) || matches!(
            s.player_snapshot.state.as_str(),
            "PLAYING" | "BUFFERING" | "SEEKING"
        );
        if may_be_playing && !Self::provider_browser_is_media(s) && s.player.is_some() {
            Self::dispatch_player_pause(s);
            Self::sync_player_snapshot(s);
            if s.player_snapshot.state == "PAUSED" {
                s.sync.position_ms = s.player_snapshot.position_ms;
            }
        }
        // Native preflight or automatic episode readiness may have been
        // running before the suspension. Retire their exact ownership after
        // the pause path has safely avoided the busy decoder mutex.
        if let Some(preparing) = s.native_preflight.take() {
            preparing.cancel.store(true, Ordering::Release);
        }
        s.episode_ready_wait = None;
        s.episode_cancel_revision = s.episode_cancel_revision.wrapping_add(1);
        s.ready_revision = 0;
        s.ready_phase = "invalidated";
        s.ready_source = None;
        s.local_participant.media_ready = false;
        s.local_readiness = ParticipantReadiness::not_ready("transport discontinuity");
        s.playback_intent_epoch = s.playback_intent_epoch.wrapping_add(1);
        s.pending_operation_id = None;
        s.pending_operation_kind = None;
        s.commit_scheduled_for = None;
        s.pending_guest_control = None;
        s.operation_votes = Default::default();
        s.committed_playback = None;
        s.native_host_anchor = None;
        s.drift_controller.reset();
        s.clock_calibrated = false;
        s.clock_offset_to_host_us = 0;
        s.peer_rtt_p95_us = None;
        s.recovery_clock_required = true;
        s.provider_verifying = None;
        s.provider_prepare_started = None;
        if let Some(commit) = s.last_rendition_commit.as_mut() {
            commit.resume_requested = false;
        }
        s.sync.strict_sync_paused = true;
        if may_be_playing && Self::provider_browser_is_media(s) && !s.provider.manual_sync {
            let id = Uuid::now_v7().to_string();
            s.last_committed_operation_id = Some(id.clone());
            Some((id, s.sync.position_ms))
        } else {
            s.last_committed_operation_id = None;
            None
        }
    }

    pub(super) fn retire_guest_connection(s: &mut AppRuntimeState) {
        s.guest_range_transport = None;
        if let Some(client) = s.client.take() {
            client.close_room_transport();
        }
        for slot in [
            &mut s.peer_event_task,
            &mut s.calibration_task,
            &mut s.heartbeat_task,
            &mut s.buffer_status_task,
            &mut s.reconnect_task,
        ] {
            if let Some(task) = slot.take() {
                task.abort();
            }
        }
        s.reconnect_epoch = s.reconnect_epoch.wrapping_add(1);
        s.guest_shared_control_stamp = None;
        s.shared_controls = false;
    }
}

/// Why the native desktop process is really closing. The OS event adapter
/// calls one idempotent retirement boundary; no webview visibility trigger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopClose {
    Window,
    Quit,
    ExitFallback,
}

impl AppRuntime {
    pub fn begin_desktop_shutdown(&self) -> bool {
        let _events = self.inner.room_event_guard();
        let mut s = self.lock();
        if s.shutting_down {
            false
        } else {
            s.shutting_down = true;
            true
        }
    }

    pub fn desktop_shutdown_finished(&self) -> bool {
        self.lock().shutdown_finished
    }

    pub async fn finish_desktop_shutdown(&self, reason: DesktopClose) {
        // Already-running and duplicate native events cannot start another
        // media/room cleanup. Wait for the one owner (or bounded fallback).
        let notified = self.inner.shutdown_notify.notified();
        let is_owner = {
            let mut s = self.lock();
            s.shutting_down = true;
            if s.shutdown_finished {
                return;
            }
            if s.shutdown_cleanup_started {
                false
            } else {
                s.shutdown_cleanup_started = true;
                true
            }
        };
        if !is_owner {
            let _ = tokio::time::timeout(Duration::from_secs(30), notified).await;
            return;
        }
        let (retirement, process_workers, flush) = {
            let _events = self.inner.room_event_guard();
            let mut s = self.lock();
            let player = s.player.clone();
            if let Some(player) = player.as_ref() {
                if let Ok(p) = player.try_lock() {
                    let actual = p.snapshot();
                    Self::observe_native_watch(&mut s, player, &actual, p.native_frame_proven());
                }
            }
            let live = Self::has_live_room(&s);
            let flush = live && Self::is_host_role(&s) && !s.peers.is_empty();
            if flush {
                let name = s.local_participant.display_name.clone();
                Self::send_host_event(
                    &mut s,
                    QuicServerEvent::RoomClosed {
                        reason: "The host closed Movie Party.".into(),
                        host_display_name: name,
                    },
                );
            }
            let workers = [
                s.scheduler_task.take(),
                s.friend_task.take(),
                s.power_task.take(),
            ];
            // If the app was already ended, nothing in the room is live.
            // An in-flight create/prepared decoder is also retired, so it
            // cannot publish itself after title bar close or Cmd+Q.
            let needs_retirement = live
                || s.player.is_some()
                || s.chrome_session.is_some()
                || s.host_session.is_some()
                || s.client.is_some()
                || s.transfer_task.is_some()
                || s.screen != "PARTY_ENDED";
            let retirement = needs_retirement
                .then(|| room_lifecycle::EndedRoom::capture(self, &mut s, flush, None));
            if !needs_retirement {
                bump_session_generation(&mut s);
            }
            (retirement, workers, flush)
        };
        for worker in process_workers.into_iter().flatten() {
            worker.abort();
            let _ = tokio::time::timeout(Duration::from_secs(5), worker).await;
        }
        let cleanup = self.clone();
        let _ = tauri::async_runtime::spawn_blocking(move || {
            if let Some(retirement) = retirement {
                retirement.finish(&cleanup);
            }
            cleanup.mobile_stop();
            cleanup.companion_stop();
            cleanup.close_provider_session();
        })
        .await;
        // Give the authenticated host's explicit RoomClosed notice time to
        // drain before native application exit; no new room owns this server.
        if flush {
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
        self.lock().shutdown_finished = true;
        self.inner.shutdown_notify.notify_waiters();
        tracing::debug!(?reason, "desktop room resources retired");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scope(room_generation: u64, media_epoch: u64) -> PlaybackIntentScope {
        PlaybackIntentScope {
            room_generation,
            media_epoch,
        }
    }
    fn sample(awake_ms: u64, continuous_ms: u64) -> Option<PowerSample> {
        Some(PowerSample {
            awake_ms,
            continuous_ms,
        })
    }
    #[test]
    fn m41c_monotonic_power_evidence_ignores_awake_delays_new_rooms_and_invalid_samples() {
        let mut watch = PowerWatch::default();
        let a = Some(scope(1, 1));
        let b = Some(scope(2, 1));
        assert!(watch.observe(a, sample(100, 100)).is_none());
        for (awake, inclusive) in [(5000, 5000), (11000, 11000), (71000, 71000)] {
            assert!(watch.observe(a, sample(awake, inclusive)).is_none());
        }
        assert_eq!(watch.observe(a, sample(72000, 82000)), a);
        assert!(watch.observe(a, sample(73000, 83000)).is_none());
        assert!(watch.observe(b, sample(74000, 94000)).is_none());
        assert!(watch.observe(b, None).is_none());
        assert_eq!(watch.observe(b, sample(75000, 105000)), b);
        assert!(watch.observe(b, None).is_none());
        assert!(watch.observe(b, sample(100, 99999)).is_none());
        assert!(watch.observe(b, sample(101, 200)).is_none());
        assert_eq!(watch.observe(b, sample(102, 800)), b);
    }
    #[test]
    fn m41c_platform_clocks_advance_together_on_running_fixture() {
        let first = sample_power().expect("current supported OS power clocks");
        std::thread::sleep(Duration::from_millis(25));
        let second = sample_power().expect("power clocks");
        assert!(second.awake_ms >= first.awake_ms && second.continuous_ms >= first.continuous_ms);
        assert!(!second.slept_since(first));
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn m41c_host_private_rebind_and_old_authenticated_callback_are_fenced() {
        let _serial = crate::app_runtime::tests::loopback_env_lock().lock().await;
        let before = std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK");
        struct Reset(Option<std::ffi::OsString>);
        impl Drop for Reset {
            fn drop(&mut self) {
                if let Some(v) = &self.0 {
                    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", v)
                } else {
                    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK")
                }
            }
        }
        let _reset = Reset(before);
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        let host = AppRuntime::new_without_emitter();
        let guest = AppRuntime::new_without_emitter();
        let ip = std::net::Ipv4Addr::LOCALHOST;
        let created = host.create_local_party(None, false).await.unwrap();
        let original = created.room.invite_code.unwrap();
        let invite = crate::room::parse_invite(&original).unwrap();
        host.reconcile_private_interface(Some(ip));
        guest.join_party(original.clone()).await.unwrap();
        assert!(host.snapshot().participants[0].connected);
        assert!(guest.snapshot().participants[0].connected);
        let device = guest.inner.identity().device_id;
        let (control, old_seat, generation) = {
            let s = host.lock();
            let c = s.member_control.clone().unwrap();
            let seat = c.current_seat(&device).unwrap();
            (c, seat, s.session_generation)
        };
        // A non-private address is never a bind fallback. Simulate confirmed
        // unavailable interface while the original QUIC identity stays pinned.
        host.reconcile_private_interface(Some(std::net::Ipv4Addr::new(192, 0, 2, 1)));
        assert!(host.snapshot().room.invite_code.is_none());
        assert!(!host.snapshot().participants[0].connected);
        assert!(!control.owns_seat(&device, old_seat));
        tokio::time::timeout(Duration::from_secs(5), async {
            while guest.snapshot().network.connected {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("actual guest transport loss");
        assert!(!guest.snapshot().participants[0].connected);
        let old_clock_applied = Arc::new(AtomicBool::new(false));
        host.apply_host_event_owned(
            generation,
            QuicHostEvent::SeatScoped {
                device_id: device.clone(),
                seat: old_seat,
                event: Box::new(QuicHostEvent::ClockResultReceived {
                    broadcaster_device_id: device.clone(),
                    seat: Some(old_seat),
                    applied: old_clock_applied.clone(),
                    offset_to_host_us: 0,
                    rtt_p95_us: 100,
                    sample_count: 20,
                    quality: "old".into(),
                }),
            },
        );
        assert!(!host.lock().clock_calibrated);
        assert!(!old_clock_applied.load(Ordering::Acquire));
        assert!(control
            .rebind_private(std::net::Ipv4Addr::new(192, 0, 2, 1), 0)
            .is_err());
        // Emulate a different logical private address without adding a real
        // interface alias. The old socket is actually rebound to a fresh
        // loopback port using the original endpoint/certificate.
        guest.leave_party();
        {
            let mut s = host.lock();
            s.private_network_address = Some(Some(ip));
            s.host_session.as_mut().unwrap().bound_addr = std::net::SocketAddr::from((
                std::net::Ipv4Addr::new(100, 64, 0, 42),
                invite.host_port,
            ));
        }
        host.restore_private_host_address(ip);
        let fresh = host.snapshot().room.invite_code.unwrap();
        let parsed = crate::room::parse_invite(&fresh).unwrap();
        assert_eq!(parsed.room_id, invite.room_id);
        assert_eq!(
            parsed.server_certificate_fingerprint,
            invite.server_certificate_fingerprint
        );
        assert_eq!(parsed.join_secret, invite.join_secret);
        guest.join_party(fresh).await.unwrap();
        assert!(host.snapshot().participants[0].connected);
        assert!(guest.snapshot().participants[0].connected);
        assert_ne!(control.current_seat(&device), Some(old_seat));
        assert_eq!(control.seated_count(), 1);
        assert_eq!(
            host.snapshot()
                .participants
                .iter()
                .filter(|p| p.id == device)
                .count(),
            1
        );
        host.leave_party();
        guest.leave_party();
    }

    #[tokio::test]
    async fn m41c_shutdown_variants_share_one_retirement_boundary() {
        for reason in [
            DesktopClose::Window,
            DesktopClose::Quit,
            DesktopClose::ExitFallback,
        ] {
            let runtime = AppRuntime::new_without_emitter();
            assert!(runtime.begin_desktop_shutdown());
            assert!(!runtime.begin_desktop_shutdown());
            runtime.finish_desktop_shutdown(reason).await;
            let ended = runtime.snapshot().session_generation;
            runtime.finish_desktop_shutdown(reason).await;
            assert_eq!(runtime.snapshot().session_generation, ended);
            assert!(runtime.desktop_shutdown_finished());
            let s = runtime.lock();
            assert!(s.host_session.is_none() && s.client.is_none());
        }
    }
}
