//! M36A: one ordered intent per authenticated guest, never a second playback clock.
use super::*;

/// Short sparse-cache playback is eligible only with the exact verified
/// complete source (not a guessed byte ratio), an actually embedded native
/// player, and a known positive remaining timeline fully covered by the
/// observed headroom. A partial cache, missing surface/duration, EOF or
/// buffering/error can never use this exception to the five-second gate.
fn complete_sparse_tail(
    media: &MediaManifest,
    transfer: &TransferProgress,
    player: &PlayerSnapshot,
    headroom_ms: u64,
    verified_headless: bool,
) -> bool {
    transfer.media_id == media.media_id
        && transfer.bytes_total == media.file_size
        && transfer.bytes_total > 0
        && transfer.bytes_available == transfer.bytes_total
        && (verified_headless
            || player.presentation.mode
                == crate::media::player::presentation::PlayerPresentationMode::EmbeddedNative)
        && matches!(player.state.as_str(), "READY" | "PAUSED" | "PLAYING")
        && player.error_message.is_none()
        && player.duration_ms.is_some_and(|duration| {
            let remaining = duration.saturating_sub(player.position_ms);
            remaining > 0 && headroom_ms > 0 && headroom_ms.saturating_add(100) >= remaining
        })
}

/// A native proof refers to the same target frame, not just enough bytes
/// somewhere else in the film. Permit a single frame of normal quantization.
pub(super) const NATIVE_PLAY_TARGET_TOLERANCE_MS: u64 = 150;

type WeakDecoder = std::sync::Weak<std::sync::Mutex<dyn LocalPlayer + Send + Sync>>;

pub(super) struct NativePreflightProof {
    source: String,
    player: WeakDecoder,
}
pub(super) struct NativePreflight {
    proof: NativePreflightProof,
    pub(super) cancel: Arc<AtomicBool>,
}
impl NativePreflightProof {
    fn matches(&self, state: &AppRuntimeState) -> bool {
        AppRuntime::ballot_source(state).as_deref() == Some(self.source.as_str())
            && state
                .player
                .as_ref()
                .is_some_and(|now| self.player.ptr_eq(&Arc::downgrade(now)))
    }
}

pub(super) struct GuestPlayPreparation {
    pub(super) client: QuicClient,
    pub(super) generation: u64,
    pub(super) revision: u64,
    pub(super) source: Option<String>,
    pub(super) operation_id: String,
    pub(super) target_ms: u64,
    pub(super) minimum_buffer_ms: u64,
}

/// A current paused HLS frame is a native observation, not the canonical
/// source-ready ballot or commanded playhead. Bind a positive vote to the
/// exact current owner, source and actual frame epoch across async work.
#[derive(Clone)]
pub(super) struct HlsFrameProof {
    owner: media_owner::NativePlayerOwner,
    source: String,
    epoch: u64,
}
impl HlsFrameProof {
    pub(super) fn matches(&self, s: &AppRuntimeState, target: u64) -> bool {
        self.owner.owns(s)
            && AppRuntime::ballot_source(s).as_ref() == Some(&self.source)
            && self
                .owner
                .player
                .as_ref()
                .and_then(|p| p.try_lock().ok())
                .is_some_and(|p| {
                    let actual = p.snapshot();
                    hls_ready_epoch(&*p, &actual) == Some(self.epoch)
                        && actual.position_ms.abs_diff(target) <= NATIVE_PLAY_TARGET_TOLERANCE_MS
                })
    }
    #[cfg(test)]
    pub(super) fn capture_current(s: &AppRuntimeState) -> Option<Self> {
        let owner = media_owner::NativePlayerOwner::capture(s);
        let epoch = {
            let p = owner.player.as_ref()?.try_lock().ok()?;
            hls_ready_epoch(&*p, &p.snapshot())?
        };
        Some(Self {
            owner,
            source: AppRuntime::ballot_source(s)?,
            epoch,
        })
    }
}
fn hls_ready_epoch(p: &dyn LocalPlayer, actual: &LibPlayerSnapshot) -> Option<u64> {
    (p.native_frame_proven()
        && p.property_text("pause").as_deref() == Some("yes")
        && p.property_text("seeking").as_deref() == Some("no")
        && matches!(actual.state, PlayerState::Paused | PlayerState::Ready)
        && actual.error_message.is_none()
        && actual.duration_ms.is_some_and(|d| d > 0))
    .then(|| p.native_frame_epoch())
}

impl AppRuntime {
    pub(super) fn hls_frame_required(s: &AppRuntimeState) -> bool {
        s.direct_video.as_ref().is_some_and(|d| {
            matches!(
                d.expected.version,
                crate::media::direct::DIRECT_HLS_VERSION
                    | crate::media::direct::DIRECT_HLS_LONG_VERSION
                    | crate::media::direct::DIRECT_HLS_MASTER_VERSION
            )
        })
    }
    pub(super) fn native_preflight_satisfied(state: &AppRuntimeState) -> bool {
        if !state.native_preflight_required
            || state.provider.mode != "LOCAL_PERFECT"
            || state.direct_video.is_some()
            || state.media.is_none()
        {
            return true;
        }
        state
            .native_preflight_verified
            .as_ref()
            .is_some_and(|proof| proof.matches(state))
            || (state.native_surface_handle.is_some()
                && state
                    .player_snapshot
                    .duration_ms
                    .is_some_and(|duration| duration > 0)
                && state
                    .player
                    .as_ref()
                    .and_then(|p| p.try_lock().ok())
                    .is_some_and(|p| p.native_frame_proven()))
    }

    /// The owned preflight loads paused and keeps the decoder mutex while
    /// range demand is serviced. A concurrent room Pause must never hold the
    /// room mutex waiting for that same worker: the range transfer needs it.
    pub(super) fn native_preflight_in_progress(s: &AppRuntimeState) -> bool {
        s.native_preflight
            .as_ref()
            .is_some_and(|job| job.proof.matches(s))
    }

    /// Record proof only from the currently sampled real decoder, never from
    /// the presence of an attached native layer or a filename.
    pub(super) fn remember_native_frame(
        state: &mut AppRuntimeState,
        player: &Arc<Mutex<dyn LocalPlayer + Send + Sync>>,
    ) {
        if state.native_preflight_required
            && state.provider.mode == "LOCAL_PERFECT"
            && state.direct_video.is_none()
            && state
                .player
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, player))
            && !state
                .native_preflight_verified
                .as_ref()
                .is_some_and(|proof| proof.matches(state))
        {
            if let Some(source) = Self::ballot_source(state) {
                state.native_preflight_verified = Some(NativePreflightProof {
                    source,
                    player: Arc::downgrade(player),
                });
            }
        }
    }

    /// A real paused host decoder owns the starting frame, not a previous
    /// 200 ms poll or a UI-supplied position. Never block the room waiting
    /// for a busy renderer, or announce a false ready position.
    pub(super) fn native_play_target(state: &mut AppRuntimeState) -> Result<u64, String> {
        let hls = Self::hls_frame_required(state);
        if (!state.native_preflight_required && !hls)
            || state.provider.mode != "LOCAL_PERFECT"
            || (state.media.is_none() && state.direct_video.is_none())
        {
            return Ok(state.sync.position_ms);
        }
        if !Self::native_preflight_satisfied(state) {
            return Err("MP-SYNC-004 Prepare this movie before starting.".into());
        }
        let player = state
            .player
            .clone()
            .ok_or("MP-MEDIA-001 The movie is not available.")?;
        let actual = player
            .try_lock()
            .map_err(|_| "MP-SYNC-004 The movie is preparing. Try Play again.")?;
        let snapshot = actual.snapshot();
        let hls_ready = !hls || hls_ready_epoch(&*actual, &snapshot).is_some();
        let actual = PlayerSnapshot::from_parts(snapshot, actual.presentation_status());
        if !hls_ready
            || !matches!(actual.state.as_str(), "PAUSED" | "READY")
            || actual.error_message.is_some()
            || !actual.duration_ms.is_some_and(|duration| duration > 0)
        {
            if hls {
                state.player_snapshot.observe(actual);
            } // observed pending, not canonical target
            return Err("MP-SYNC-004 Wait for the current movie frame before starting.".into());
        }
        state.player_snapshot.observe(actual);
        state.sync.position_ms = state.player_snapshot.position_ms;
        Ok(state.sync.position_ms)
    }

    /// Native preflight runs outside the room mutex and outside the async
    /// reactor. This owns the same selected player, permits only one attempt
    /// per current source, and cannot publish after Back/source/room changes.
    pub(super) fn begin_native_preflight(&self, state: &mut AppRuntimeState) {
        if state
            .native_preflight
            .as_ref()
            .is_some_and(|job| job.proof.matches(state))
        {
            return;
        }
        if let Some(old) = state.native_preflight.take() {
            old.cancel.store(true, Ordering::Release);
        }
        let owner = media_owner::NativePlayerOwner::capture(state);
        let Some(player) = owner.player.clone() else {
            state.error = Some("MP-MEDIA-001 The selected movie is not available.".into());
            return;
        };
        let Some(source) = Self::ballot_source(state) else {
            return;
        };
        let proof = NativePreflightProof {
            source: source.clone(),
            player: Arc::downgrade(&player),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        state.native_preflight = Some(NativePreflight {
            proof,
            cancel: cancel.clone(),
        });
        let runtime = self.clone();
        let cache = state.guest_cache.clone();
        let manifest = state.media.clone();
        spawn_on_runtime(async move {
            let worker_cancel = cancel.clone();
            let mut task = tokio::task::spawn_blocking(move || {
                let mut player = player.lock().map_err(|_| PlayerError::NotReady)?;
                player.prepare_native_decoder(&worker_cancel)?;
                Ok::<_, PlayerError>((player.snapshot(), player.presentation_status()))
            });
            let owns = |s: &AppRuntimeState| {
                owner.owns(s)
                    && Self::ballot_source(s).as_deref() == Some(source.as_str())
                    && s.native_preflight
                        .as_ref()
                        .is_some_and(|job| Arc::ptr_eq(&job.cancel, &cancel))
                    && s.screen == "READY_CHECK"
            };
            let outcome = loop {
                tokio::select! {
                    joined = &mut task => break joined.ok().and_then(Result::ok),
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {
                        if !owns(&runtime.lock()) {
                            cancel.store(true, Ordering::Release);
                        }
                    }
                }
            };
            let observed = if let Some((snapshot, presentation)) = outcome {
                let headroom = tokio::time::timeout(
                    Duration::from_secs(1),
                    media_owner::observed_buffer_ahead_ms(&snapshot, cache, manifest),
                )
                .await
                .ok()
                .unwrap_or(0);
                Some((snapshot, presentation, headroom))
            } else {
                None
            };
            let snapshot = {
                let mut s = runtime.lock();
                if !owns(&s) {
                    return;
                }
                s.native_preflight = None;
                if let Some((snapshot, presentation, headroom)) = observed {
                    s.native_preflight_verified = Some(NativePreflightProof {
                        source: source.clone(),
                        player: Arc::downgrade(owner.player.as_ref().unwrap()),
                    });
                    s.player_snapshot
                        .observe(PlayerSnapshot::from_parts(snapshot, presentation));
                    s.buffer.guest_buffer_ahead_ms = headroom;
                    s.local_participant.buffer_ahead_ms = headroom;
                    s.error = None;
                } else {
                    s.error = Some("MP-MEDIA-001 Could not prepare a playable movie frame. Retry Ready or choose another movie.".into());
                    s.local_participant.media_ready = false;
                }
                snapshot_from_state(&s)
            };
            let prepared = snapshot.error.is_none();
            runtime.inner.emit(snapshot);
            if prepared {
                runtime.set_ready_if(|s| {
                    owner.owns(s)
                        && s.screen == "READY_CHECK"
                        && Self::ballot_source(s).as_deref() == Some(source.as_str())
                        && Self::native_preflight_satisfied(s)
                });
            }
        });
    }

    /// One bounded PREPARE worker, with no other player authority. Align
    /// late guests while paused, observe the settled decoder and headroom
    /// at the actual target and only then participate in the Play quorum.
    pub(super) async fn prepare_guest_play(&self, request: GuestPlayPreparation) {
        let owns = |s: &AppRuntimeState| {
            s.session_generation == request.generation
                && s.pending_operation_id.as_deref() == Some(request.operation_id.as_str())
                && s.pending_operation_kind.as_deref() == Some("PLAY")
                && s.ready_revision == request.revision
                && Self::ballot_source(s) == request.source
                && s.client
                    .as_ref()
                    .is_some_and(|client| client.is_same_connection(&request.client))
        };
        let end = tokio::time::Instant::now() + Duration::from_secs(7);
        let mut aligned_seek = false;
        let mut rate_reset = false;
        let mut hls_answer = None;
        let mut answer = loop {
            let capture = {
                let s = self.lock();
                if !owns(&s) {
                    return;
                }
                if (Self::current_ready_phase(&s) == "pending"
                    || (s.recovery_clock_required && !s.clock_calibrated))
                    && tokio::time::Instant::now() < end
                {
                    None
                } else if Self::current_ready_phase(&s) != "accepted"
                    || (s.recovery_clock_required && !s.clock_calibrated)
                {
                    break (false, s.player_snapshot.position_ms, 0);
                } else if Self::provider_browser_is_media(&s) || s.player.is_none() {
                    // The official player keeps its own scoped adapter proof.
                    let evidence = Self::readiness_evidence(&s);
                    break (
                        evidence.satisfies(request.minimum_buffer_ms),
                        s.player_snapshot.position_ms,
                        evidence.buffer_ahead_ms,
                    );
                } else {
                    // Only a real native / direct route needs a calibrated
                    // clock before acknowledging a scheduled native commit.
                    let real = s.native_surface_handle.is_some()
                        || s.direct_video.is_some()
                        || s.native_preflight_required;
                    if real && !s.clock_calibrated {
                        None
                    } else {
                        Some((
                            media_owner::NativePlayerOwner::capture(&s),
                            s.guest_cache.clone(),
                            s.media.clone(),
                            Self::hls_frame_required(&s),
                        ))
                    }
                }
            };
            if let Some((owner, cache, manifest, hls)) = capture {
                let observation = owner
                    .player
                    .as_ref()
                    .and_then(|p| p.try_lock().ok())
                    .map(|p| {
                        let actual = p.snapshot();
                        let epoch = if hls {
                            hls_ready_epoch(&*p, &actual)
                        } else {
                            None
                        };
                        (actual, p.presentation_status(), epoch)
                    });
                if let Some((actual, presentation, epoch)) = observation {
                    let headroom = tokio::time::timeout_at(
                        end,
                        media_owner::observed_buffer_ahead_ms(&actual, cache, manifest),
                    )
                    .await
                    .ok()
                    .unwrap_or(0);
                    let mut s = self.lock();
                    if !owns(&s) || !owner.owns(&s) {
                        return;
                    }
                    if Self::current_ready_phase(&s) != "accepted" {
                        break (false, actual.position_ms, 0);
                    }
                    if actual.error_message.is_some()
                        || matches!(actual.state, PlayerState::Error | PlayerState::Completed)
                        || (s.native_preflight_required
                            && !actual.duration_ms.is_some_and(|duration| duration > 0))
                    {
                        break (false, actual.position_ms, 0);
                    }
                    let proof = epoch.and_then(|epoch| {
                        request.source.clone().map(|source| HlsFrameProof {
                            owner: owner.clone(),
                            source,
                            epoch,
                        })
                    });
                    // Headroom observation above was outside the state lock.
                    // Recheck any HLS witness against this exact current
                    // owner/epoch before dispatching or admitting a vote.
                    let native_current = !hls
                        || proof
                            .as_ref()
                            .is_some_and(|p| p.matches(&s, actual.position_ms));
                    #[cfg(test)]
                    if hls && epoch.is_none() {
                        s.hls_frame_wait_test.0 += 1;
                    }
                    let settled = native_current
                        && matches!(actual.state, PlayerState::Paused | PlayerState::Ready);
                    if settled
                        && actual.position_ms.abs_diff(request.target_ms)
                            > NATIVE_PLAY_TARGET_TOLERANCE_MS
                    {
                        if !aligned_seek {
                            aligned_seek = true;
                            Self::dispatch_player_seek(&mut s, request.target_ms);
                        }
                    } else if settled && (actual.playback_rate - 1.0).abs() > 0.001 {
                        if !rate_reset {
                            rate_reset = true;
                            Self::dispatch_player_command(
                                &mut s,
                                crate::playback::contract::PlaybackCommand::SetRate { rate: 1.0 },
                            );
                        }
                    } else if settled {
                        // Cache estimate is tied to this decoder observation,
                        // never to an old playhead or UI-supplied byte count.
                        s.player_snapshot
                            .observe(PlayerSnapshot::from_parts(actual.clone(), presentation));
                        s.buffer.guest_buffer_ahead_ms = headroom;
                        s.local_participant.buffer_ahead_ms = headroom;
                        let evidence = Self::readiness_evidence(&s);
                        if evidence.satisfies(request.minimum_buffer_ms) {
                            s.drift_controller.reset();
                            hls_answer = proof;
                            break (true, actual.position_ms, evidence.buffer_ahead_ms);
                        }
                    }
                    if tokio::time::Instant::now() >= end {
                        break (false, actual.position_ms, 0);
                    }
                }
            }
            if tokio::time::Instant::now() >= end {
                break (false, 0, 0);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        loop {
            let retry = {
                let mut s = self.lock();
                if !owns(&s) {
                    return;
                }
                // The final positive receipt still belongs to this actual
                // current frame. Brief native lock contention may resolve
                // within the original 7s preparation window; a replaced
                // epoch/owner or unavailable proof cannot send a positive.
                let stale = answer.0
                    && Self::hls_frame_required(&s)
                    && !hls_answer
                        .as_ref()
                        .is_some_and(|proof| proof.matches(&s, request.target_ms));
                if stale && tokio::time::Instant::now() < end {
                    true
                } else {
                    if stale {
                        answer = (false, s.player_snapshot.position_ms, 0);
                    }
                    if !answer.0 {
                        s.error = Some("MP-SYNC-004 The current movie position is not ready. Wait for it to buffer and try Play again.".into());
                    }
                    false
                }
            };
            if !retry {
                break;
            }
            // Never hold the room or decoder lock across this existing
            // preparation cadence; no new operation or Play request.
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            request
                .client
                .send_play_ready(request.operation_id, answer.0, answer.1, answer.2),
        )
        .await;
    }

    pub(super) fn ballot_source(s: &AppRuntimeState) -> Option<String> {
        let key = if let Some(d) = &s.direct_video {
            ("direct", d.expected.media_id(), String::new())
        } else if let Some(p) = Self::selected_provider(s) {
            (
                "official",
                p.content_id.clone(),
                serde_json::to_string(&p.context()).ok()?,
            )
        } else if let Some(g) = s.generic_media.source.as_ref().filter(|g| !g.manual_sync) {
            (
                "generic",
                g.fingerprint.clone().unwrap_or_default(),
                g.generation.to_string(),
            )
        } else {
            let m = s.media.as_ref()?;
            let ep = s.episode_launch.as_ref().map(|p| p.transition_id.as_str());
            let rend = if Self::is_host_role(s) {
                s.last_rendition_commit
                    .as_ref()
                    .filter(|r| r.media_id == m.media_id)
                    .map(|r| r.switch_id.as_str())
            } else {
                s.applied_rendition_switches
                    .as_ref()
                    .and_then(|v| v.iter().rev().find(|r| r.media_id == m.media_id))
                    .map(|r| r.switch_id.as_str())
            };
            (
                "local",
                m.media_id.clone(),
                serde_json::to_string(&(ep, rend)).ok()?,
            )
        };
        serde_json::to_string(&key).ok()
    }

    pub(super) fn current_ready_phase(s: &AppRuntimeState) -> &'static str {
        if matches!(s.ready_phase, "accepted" | "pending")
            && s.ready_source != Self::ballot_source(s)
        {
            "invalidated"
        } else if !Self::is_host_role(s)
            && s.ready_phase == "accepted"
            && s.recovery_clock_required
            && !s.clock_calibrated
        {
            // A ballot receipt is not a fresh transport clock. Keep the
            // guest's existing explicit Ready intent pending until its
            // current authenticated clock is acknowledged.
            "pending"
        } else {
            s.ready_phase
        }
    }

    pub(super) fn readiness_evidence(s: &AppRuntimeState) -> ParticipantReadiness {
        if !Self::local_media_genuinely_ready(s)
            || matches!(s.player_snapshot.state.as_str(), "BUFFERING" | "ERROR")
                && Self::selected_provider(s).is_none()
        {
            return ParticipantReadiness::not_ready("adapter");
        }
        if Self::selected_provider(s).is_some()
            || s.generic_media
                .source
                .as_ref()
                .is_some_and(|g| !g.manual_sync)
        {
            // Confirmed adapter observation, not an invented millisecond duration.
            return ParticipantReadiness::confirmed_adapter();
        }
        if s.media.is_some()
            && s.local_media_path.is_some()
            && s.direct_video.is_none()
            && s.guest_cache.is_none()
        {
            // The full local file was opened successfully; network headroom does not apply.
            return ParticipantReadiness::confirmed_adapter();
        }
        if s.direct_video.as_ref().is_some_and(|d| d.complete_local) {
            return ParticipantReadiness::confirmed_adapter();
        }
        if let Some(ms) = s.player_snapshot.buffered_ahead_ms {
            let mut r = ParticipantReadiness::ready(ms);
            // Complete buffered tail of a short film may be below the nominal five-second window.
            if let Some(duration) = s.player_snapshot.duration_ms {
                let left = duration.saturating_sub(s.player_snapshot.position_ms);
                r.adapter_confirmed = left > 0 && ms > 0 && ms.saturating_add(100) >= left;
            }
            return r;
        }
        if s.guest_cache.is_some() {
            let headroom_ms = s.buffer.guest_buffer_ahead_ms;
            let mut observed = ParticipantReadiness::ready(headroom_ms);
            observed.adapter_confirmed =
                s.media
                    .as_ref()
                    .zip(s.transfer.as_ref())
                    .is_some_and(|(media, transfer)| {
                        complete_sparse_tail(
                            media,
                            transfer,
                            &s.player_snapshot,
                            headroom_ms,
                            s.native_preflight_verified
                                .as_ref()
                                .is_some_and(|proof| proof.matches(s)),
                        )
                    });
            return observed;
        }
        if s.direct_video.is_some() {
            return ParticipantReadiness::ready(0);
        }
        ParticipantReadiness::ready(s.local_participant.buffer_ahead_ms)
    }

    /// Explicit canonical host retreat invalidates all prior ballots and
    /// advances the current room's readiness round, even in an initial Lobby.
    pub(super) fn retract_host_readiness(s: &mut AppRuntimeState) {
        if Self::is_host_role(s) {
            let source = Self::ballot_source(s);
            s.ballots.clear();
            s.local_participant.media_ready = false;
            s.local_readiness = ParticipantReadiness::not_ready("host retracted readiness");
            s.ready_phase = "retracted";
            s.ready_source = None;
            for peer in s.peers.iter_mut() {
                peer.media_ready = false;
            }
            s.sync_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retract_readiness_for(source);
        } else {
            s.sync_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retract_readiness();
        }
    }

    pub(super) fn invalidate_guest_readiness(s: &mut AppRuntimeState) {
        if let Some(preparing) = s.native_preflight.take() {
            preparing.cancel.store(true, Ordering::Release);
        }
        s.episode_ready_wait = None;
        s.episode_cancel_revision = s.episode_cancel_revision.wrapping_add(1);
        s.ready_revision = 0;
        s.ready_phase = "retracted";
        s.ready_source = None;
        s.local_participant.media_ready = false;
        s.local_readiness = ParticipantReadiness::not_ready("host retracted readiness");
        s.playback_intent_epoch = s.playback_intent_epoch.wrapping_add(1);
        s.pending_operation_id = None;
        s.pending_operation_kind = None;
        s.commit_scheduled_for = None;
        if s.screen == "READY_CHECK" {
            s.screen = "LOBBY".into();
        }
    }

    /// Same authenticated connection and room is checked by both upstream
    /// event and heartbeat paths. An old-source retreat cannot close a newer
    /// source's preflight, but the latest round is still required for ballots.
    pub(super) fn observe_readiness_round(
        s: &mut AppRuntimeState,
        round: &quic::ReadinessRound,
    ) -> bool {
        if Self::is_host_role(s)
            || s.guest_ready_round
                .is_some_and(|known| round.number <= known)
        {
            return false;
        }
        s.guest_ready_round = Some(round.number);
        if round.number > 0 && round.source == Self::ballot_source(s) {
            Self::invalidate_guest_readiness(s);
        } else if matches!(s.ready_phase, "pending" | "accepted") {
            // Existing receipts refer to the earlier round. Do not cancel
            // that newer source's native decoder; require a fresh vote.
            s.ready_revision = 0;
            s.ready_phase = "invalidated";
            s.local_participant.media_ready = false;
            s.local_readiness = ParticipantReadiness::not_ready("ready round changed");
        }
        true
    }

    pub(super) fn send_ready_locked(&self, s: &mut AppRuntimeState, ready: bool) {
        let Some(client) = s.client.clone() else {
            s.ready_phase = "invalidated";
            return;
        };
        let Some(room) = s.credentials.as_ref().map(|c| c.room_id.clone()) else {
            s.ready_phase = "invalidated";
            return;
        };
        let Some(source) = Self::ballot_source(s) else {
            s.ready_phase = "invalidated";
            return;
        };
        let r = Self::readiness_evidence(s);
        let b = quic::ReadinessBallot {
            revision: client.reserve_ready_revision(),
            round: s.guest_ready_round,
            room,
            source,
            ready,
            buffer_ms: if r.buffer_ahead_ms > 0 || !r.adapter_confirmed {
                Some(r.buffer_ahead_ms)
            } else {
                None
            },
            complete_tail: r.adapter_confirmed && r.buffer_ahead_ms > 0,
            adapter_ready: r.player_ready,
            direct: s.direct_video.as_ref().and_then(|d| d.vote()),
        };
        s.ready_revision = b.revision;
        s.ready_source = Some(b.source.clone());
        s.ready_phase = if ready { "pending" } else { "retracting" };
        let runtime = self.clone();
        let gen = s.session_generation;
        spawn_on_runtime(async move {
            // Each attempt gets its own transport sequence but the *same* intent revision.
            let owns = |s: &AppRuntimeState| {
                s.session_generation == gen
                    && s.ready_revision == b.revision
                    && s.guest_ready_round == b.round
                    && s.client
                        .as_ref()
                        .is_some_and(|c| c.is_same_connection(&client))
                    && Self::ballot_source(s).as_deref() == Some(b.source.as_str())
            };
            let mut ok = false;
            for i in 0..3 {
                if !owns(&runtime.lock()) {
                    return;
                }
                if let Ok(Ok(accepted)) =
                    tokio::time::timeout(Duration::from_secs(2), client.send_scoped_ready(&b)).await
                {
                    #[cfg(test)]
                    let lost = {
                        let mut s = runtime.lock();
                        s.ready_delivery_test.1 += 1;
                        std::mem::take(&mut s.ready_delivery_test.0)
                    };
                    #[cfg(not(test))]
                    let lost = false;
                    if !lost {
                        ok = accepted;
                        break;
                    }
                }
                if i < 2 {
                    tokio::time::sleep(Duration::from_millis(150 * (1 + i))).await;
                }
            }
            let snap = {
                let mut s = runtime.lock();
                if !owns(&s) {
                    return;
                }
                s.ready_phase = if ok && b.ready {
                    "accepted"
                } else if ok {
                    "retracted"
                } else {
                    "rejected"
                };
                if !ok {
                    s.local_participant.media_ready = false;
                    s.error=Some("Host did not confirm readiness. Check your connection or join with compatible Movie Party versions, then try Ready again.".into());
                }
                s.sync_coordinator
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .guest_ready(if ok && b.ready {
                        r
                    } else {
                        ParticipantReadiness::not_ready("unconfirmed")
                    });
                sync_room_snapshot(&mut s);
                snapshot_from_state(&s)
            };
            runtime.inner.emit(snap);
        });
    }

    pub(super) fn apply_ready_ballot(
        &self,
        sender: &str,
        seat: u64,
        b: quic::ReadinessBallot,
    ) -> bool {
        let mut s = self.lock();
        if !Self::is_host_role(&s)
            || s.credentials.as_ref().is_none_or(|c| c.room_id != b.room)
            || !s
                .member_control
                .as_ref()
                .is_some_and(|m| m.owns_seat(sender, seat))
            || !s.peers.get(sender).is_some_and(|m| m.connected)
            || Self::ballot_source(&s).as_deref() != Some(b.source.as_str())
            || (b.ready && !b.adapter_ready)
        {
            return false;
        }
        let round = s
            .sync_coordinator
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .readiness_round
            .number;
        if b.round.unwrap_or(0) != round {
            return false;
        }
        if let Some((g, old)) = s.ballots.get(sender) {
            if *g == seat {
                if b.revision == old.revision {
                    return b == *old;
                }
                if b.revision < old.revision {
                    return false;
                }
            }
        }
        let accepted = b.ready;
        let eligible = accepted
            && (b.complete_tail || b.buffer_ms.is_none_or(|ms| ms >= READY_MINIMUM_BUFFER_MS));
        if let Some(m) = s.peers.get_mut(sender) {
            m.media_ready = eligible;
            m.buffer_ahead_ms = b.buffer_ms.unwrap_or(0);
        }
        s.ballots.insert(sender.to_owned(), (seat, b));
        if !accepted
            || s.ballots.get(sender).is_some_and(|(_, b)| {
                !b.complete_tail && b.buffer_ms.is_some_and(|ms| ms < READY_MINIMUM_BUFFER_MS)
            })
        {
            Self::cancel_pending_play(&mut s);
        }
        Self::refresh_group_consensus(&mut s);
        sync_room_snapshot(&mut s);
        let snap = snapshot_from_state(&s);
        drop(s);
        self.inner.emit(snap);
        self.try_resume_rendition();
        true
    }

    /// Project only the same current-source, exact-seat readiness that
    /// the host's Play gate uses. The stored ballot remains independent of
    /// clock arrival order; nobody must repeat a valid Ready after a clock
    /// result, and no pending clock can appear as a playable quorum.
    pub(super) fn roster_member_evidence(
        s: &AppRuntimeState,
        m: &ParticipantSnapshot,
        source: Option<&String>,
    ) -> (bool, bool) {
        let b = s
            .ballots
            .get(&m.id)
            .filter(|(seat, _)| {
                s.member_control
                    .as_ref()
                    .is_none_or(|c| c.owns_seat(&m.id, *seat))
            })
            .map(|(_, b)| b);
        let current = b.map_or(s.member_control.is_none(), |b| {
            Some(&b.source) == source && b.ready
        });
        let adapter_only =
            b.is_some_and(|b| b.adapter_ready && (b.buffer_ms.is_none() || b.complete_tail));
        let fresh_clock = !s.recovery_clock_required
            || s.member_control.as_ref().is_none_or(|control| {
                s.recovery_clock_seats
                    .get(&m.id)
                    .is_some_and(|seat| control.owns_seat(&m.id, *seat))
            });
        (
            m.connected
                && m.media_ready
                && current
                && fresh_clock
                && (adapter_only || m.buffer_ahead_ms >= READY_MINIMUM_BUFFER_MS),
            adapter_only,
        )
    }

    pub(super) fn roster_evidence(s: &AppRuntimeState) -> (Vec<String>, ParticipantReadiness) {
        let source = Self::ballot_source(s);
        let mut blockers = vec![];
        let mut measured = None;
        let mut any = false;
        for m in s.peers.iter().filter(|p| p.connected) {
            any = true;
            let (ready, adapter_only) = Self::roster_member_evidence(s, m, source.as_ref());
            if !ready {
                blockers.push(m.display_name.clone());
            }
            if !adapter_only {
                measured =
                    Some(measured.map_or(m.buffer_ahead_ms, |n: u64| n.min(m.buffer_ahead_ms)));
            }
        }
        let evidence = if !any || !blockers.is_empty() {
            ParticipantReadiness::not_ready("roster")
        } else {
            measured.map_or_else(
                ParticipantReadiness::confirmed_adapter,
                ParticipantReadiness::ready,
            )
        };
        (blockers, evidence)
    }
    pub(super) fn record_guest_play_vote(&self, sender: &str, op: &str, ready: bool, pos: u64) {
        let unanimous = {
            let mut s = self.lock();
            if s.pending_operation_id.as_deref() != Some(op)
                || s.pending_operation_kind.as_deref() != Some("PLAY")
                || !s.peers.get(sender).is_some_and(|p| p.connected)
            {
                return;
            }
            let native = s.player.is_some() && !Self::provider_browser_is_media(&s);
            if !ready
                || (native
                    && pos.abs_diff(s.pending_operation_target_ms)
                        > NATIVE_PLAY_TARGET_TOLERANCE_MS)
            {
                Self::cancel_pending_play(&mut s);
                s.error=Some("MP-SYNC-004 A participant could not confirm the current movie position. Wait for readiness and try Play again.".into());
                sync_room_snapshot(&mut s);
                let out = snapshot_from_state(&s);
                drop(s);
                self.inner.emit(out);
                return;
            }
            if s.operation_votes.0 != op {
                s.operation_votes = (op.to_string(), Default::default());
            }
            s.operation_votes.1.insert(sender.to_owned());
            let unanimous = s
                .peers
                .iter()
                .filter(|p| p.connected)
                .all(|p| s.operation_votes.1.contains(&p.id));
            unanimous
        };
        if unanimous {
            self.on_guest_play_ready(op, true, pos);
        }
    }
    /// Resume via the canonical Play protocol only after the same host
    /// decoder is paused at the committed seek target. No fixed wait: the
    /// observation, room, source, operation and participant quorum own it.
    pub(super) async fn resume_after_committed_seek(
        &self,
        intent: PlaybackIntentScope,
        operation_id: &str,
        target: u64,
    ) {
        let current = |s: &AppRuntimeState| {
            intent.owns(s)
                && s.last_committed_operation_id.as_deref() == Some(operation_id)
                && s.pending_operation_id.is_none()
                && s.room_state == RoomState::ReadyCheck
                && Self::selected_provider(s).is_none()
        };
        let end = tokio::time::Instant::now() + Duration::from_secs(7);
        loop {
            let (owner, hls, source) = {
                let s = self.lock();
                if !current(&s) {
                    return;
                }
                let hls = Self::hls_frame_required(&s);
                if (!s.native_preflight_required && !hls) || Self::provider_browser_is_media(&s) {
                    drop(s);
                    self.host_play_if(None, current);
                    return;
                }
                (
                    media_owner::NativePlayerOwner::capture(&s),
                    hls,
                    Self::ballot_source(&s),
                )
            };
            let observation = owner
                .player
                .as_ref()
                .and_then(|p| p.try_lock().ok())
                .map(|p| {
                    let actual = p.snapshot();
                    let epoch = if hls {
                        hls_ready_epoch(&*p, &actual)
                    } else {
                        None
                    };
                    (actual, epoch)
                });
            let proof = observation
                .as_ref()
                .and_then(|(_, epoch)| *epoch)
                .zip(source)
                .map(|(epoch, source)| HlsFrameProof {
                    owner: owner.clone(),
                    source,
                    epoch,
                });
            let settled = observation.as_ref().is_some_and(|(actual, _)| {
                (!hls || proof.is_some())
                    && matches!(actual.state, PlayerState::Paused | PlayerState::Ready)
                    && actual.error_message.is_none()
                    && actual.duration_ms.is_some_and(|duration| duration > 0)
                    && actual.position_ms.abs_diff(target) <= NATIVE_PLAY_TARGET_TOLERANCE_MS
            });
            #[cfg(test)]
            if hls
                && observation
                    .as_ref()
                    .is_some_and(|(_, epoch)| epoch.is_none())
            {
                let mut s = self.lock();
                if current(&s) && owner.owns(&s) {
                    s.hls_frame_wait_test.1 += 1;
                }
            }
            if settled {
                let result = self.host_play_if(None, |s| {
                    current(s)
                        && owner.owns(s)
                        && (!hls || proof.as_ref().is_some_and(|p| p.matches(s, target)))
                });
                if result
                    .sync
                    .pending_operation
                    .as_ref()
                    .is_some_and(|p| p.kind == "PLAY")
                {
                    return;
                }
            }
            if tokio::time::Instant::now() >= end {
                let mut s = self.lock();
                if !current(&s) || !owner.owns(&s) {
                    return;
                }
                s.error = Some("MP-SYNC-004 The seek target could not be confirmed. Remain paused and retry Play when ready.".into());
                let snapshot = snapshot_from_state(&s);
                drop(s);
                self.inner.emit(snapshot);
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub(super) fn cancel_pending_seek(s: &mut AppRuntimeState) {
        if s.pending_operation_kind.as_deref() != Some("SEEK") {
            return;
        }
        s.operation_votes = Default::default();
        s.pending_operation_id = None;
        s.pending_operation_kind = None;
        s.commit_scheduled_for = None;
        s.provider_prepare_started = None;
        s.ready_phase = "retracted";
        s.local_participant.media_ready = false;
        s.local_readiness = ParticipantReadiness::not_ready("seek readiness not received");
        s.ballots.clear();
        Self::retract_host_readiness(s);
        s.room_state = RoomState::Lobby;
        s.error=Some("MP-SYNC-004 A participant could not prepare the seek. Playback remains paused; retry after everyone is ready.".into());
        sync_room_snapshot(s);
    }
    pub(super) fn cancel_pending_play(s: &mut AppRuntimeState) {
        if s.pending_operation_kind.as_deref() != Some("PLAY") {
            return;
        }
        s.operation_votes = Default::default();
        s.pending_operation_id = None;
        s.pending_operation_kind = None;
        s.commit_scheduled_for = None;
        Self::retract_host_readiness(s);
        s.room_state = RoomState::Lobby;
    }
}

#[cfg(test)]
mod sparse_tail_tests {
    use super::*;

    #[test]
    fn m41c_confirmed_discontinuity_retires_pending_decoder_and_episode_authority() {
        let runtime =
            AppRuntime::new_with_key_store_for_test(Arc::new(crate::secure::FakeKeyStore::new()));
        let player: Arc<Mutex<dyn LocalPlayer + Send + Sync>> =
            Arc::new(Mutex::new(crate::media::player::LibMpvPlayer::new()));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut s = runtime.lock();
        s.player = Some(player.clone());
        s.room_state = RoomState::Lobby;
        s.native_preflight = Some(NativePreflight {
            proof: NativePreflightProof {
                source: "synthetic-pending-source".into(),
                player: Arc::downgrade(&player),
            },
            cancel: cancel.clone(),
        });
        s.episode_ready_wait = Some(("pending-owner".into(), 5));
        s.episode_cancel_revision = 5;
        s.ready_revision = 12;
        s.ready_phase = "pending";
        s.ready_source = Some("synthetic-pending-source".into());
        s.local_participant.media_ready = true;
        s.pending_operation_id = Some("stale-intent".into());
        s.pending_operation_kind = Some("PLAY".into());
        let old_intent = s.playback_intent_epoch;
        AppRuntime::freeze_for_transport_recovery(&mut s);
        assert!(cancel.load(Ordering::Acquire));
        assert!(s.native_preflight.is_none() && s.episode_ready_wait.is_none());
        assert_eq!(s.episode_cancel_revision, 6);
        assert_eq!(s.ready_revision, 0);
        assert_eq!(s.ready_phase, "invalidated");
        assert!(s.ready_source.is_none() && !s.local_participant.media_ready);
        assert!(s.pending_operation_id.is_none() && s.pending_operation_kind.is_none());
        assert_ne!(s.playback_intent_epoch, old_intent);
        assert!(Arc::ptr_eq(s.player.as_ref().unwrap(), &player));
    }

    #[test]
    fn incoming_pause_does_not_wait_for_the_owned_paused_preflight_decoder() {
        let runtime =
            AppRuntime::new_with_key_store_for_test(Arc::new(crate::secure::FakeKeyStore::new()));
        let player: Arc<Mutex<dyn LocalPlayer + Send + Sync>> =
            Arc::new(Mutex::new(crate::media::player::LibMpvPlayer::new()));
        {
            let mut state = runtime.lock();
            state.media = Some(MediaManifest {
                media_id: "preflight-fixture".into(),
                filename: "synthetic.mp4".into(),
                file_size: 100,
                container: Some("mp4".into()),
                full_hash: "test".into(),
                quick_fingerprint: crate::media::manifest::QuickFingerprint {
                    file_size: 100,
                    first_hash: "test".into(),
                    last_hash: "test".into(),
                },
                chunk_size: 100,
                chunk_count: 1,
            });
            state.player = Some(player.clone());
            state.native_preflight = Some(NativePreflight {
                proof: NativePreflightProof {
                    source: AppRuntime::ballot_source(&state).unwrap(),
                    player: Arc::downgrade(&player),
                },
                cancel: Arc::new(AtomicBool::new(false)),
            });
        }
        let (acquired, wait) = std::sync::mpsc::channel();
        let guard_owner = std::thread::spawn(move || {
            let _held = player.lock().unwrap();
            acquired.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(450));
        });
        wait.recv_timeout(Duration::from_secs(2)).unwrap();
        let start = Instant::now();
        {
            let mut state = runtime.lock();
            assert!(AppRuntime::native_preflight_in_progress(&state));
            AppRuntime::dispatch_player_pause(&mut state);
            AppRuntime::sync_player_snapshot(&mut state);
        }
        assert!(
            start.elapsed() < Duration::from_millis(150),
            "a room Pause/readback must not wait for the range-dependent decoder"
        );
        guard_owner.join().unwrap();
    }

    #[test]
    fn short_verified_complete_cache_tail_requires_live_matching_decoder_evidence() {
        // Explicit synthetic inputs; the real independently decoded short
        // source and episode transition are exercised in real_episode_end_to_end.
        let media = MediaManifest {
            media_id: "fixture-a".into(),
            filename: "fixture.mp4".into(),
            file_size: 100,
            container: Some("mp4".into()),
            full_hash: "fixture".into(),
            quick_fingerprint: crate::media::manifest::QuickFingerprint {
                file_size: 100,
                first_hash: "fixture".into(),
                last_hash: "fixture".into(),
            },
            chunk_size: 100,
            chunk_count: 1,
        };
        let mut transfer = transfer_progress(&media, 100, 0, 0);
        let mut player = PlayerSnapshot {
            state: "PAUSED".into(),
            duration_ms: Some(3_000),
            presentation: PlayerPresentationStatus::embedded_native("fixture".to_string()),
            ..PlayerSnapshot::default()
        };
        assert!(complete_sparse_tail(
            &media, &transfer, &player, 3_000, false
        ));
        assert!(!complete_sparse_tail(&media, &transfer, &player, 0, false));
        assert!(!complete_sparse_tail(
            &media, &transfer, &player, 2_000, false
        ));
        transfer.bytes_available = 99;
        assert!(!complete_sparse_tail(
            &media, &transfer, &player, 3_000, false
        ));
        transfer.bytes_available = 100;
        transfer.media_id = "other".into();
        assert!(!complete_sparse_tail(
            &media, &transfer, &player, 3_000, false
        ));
        transfer.media_id = media.media_id.clone();
        player.presentation = PlayerPresentationStatus::native_render_host_required();
        assert!(!complete_sparse_tail(
            &media, &transfer, &player, 3_000, false
        ));
        player.presentation = PlayerPresentationStatus::embedded_native("fixture");
        for state in ["BUFFERING", "ERROR", "SEEKING", "COMPLETED"] {
            player.state = state.into();
            assert!(!complete_sparse_tail(
                &media, &transfer, &player, 3_000, false
            ));
        }
        player.state = "PAUSED".into();
        player.duration_ms = None;
        assert!(!complete_sparse_tail(
            &media, &transfer, &player, 3_000, false
        ));
        player.duration_ms = Some(3_000);
        player.position_ms = 3_000;
        assert!(!complete_sparse_tail(
            &media, &transfer, &player, 3_000, false
        ));
    }
}
