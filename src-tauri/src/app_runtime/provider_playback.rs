use super::*;
use crate::providers::{
    playback::{Action, Observation, Operation, Outcome, Phase, Report},
    selection::ProviderSelection,
};

use crate::playback::{
    contract::{CommandOutcome, PlaybackCommand},
    runtime::{AdapterReceipt, PlaybackRoute},
};

#[derive(Clone, Copy)]
pub(super) struct SelectedPlaybackReceipt {
    pub adapter: AdapterReceipt,
    pub browser_generation: Option<u64>,
}

/// M3C: a provider position jump larger than this in one poll is an
/// advertisement, a page restart or a different video — not drift. The policy
/// is reset and no correction is commanded while it settles.
const MAX_PLAUSIBLE_PROVIDER_DRIFT_MS: u64 = 10_000;

impl AppRuntime {
    /// M3C: the drift decision for a provider guest's polled position.
    ///
    /// Host-guarded and calibration-guarded by `drift_correction_for_player`;
    /// the route's registry capabilities then pick the honest verb. Returns the
    /// decision to dispatch, or `None` when nothing should be commanded.
    pub(super) fn provider_drift_decision(
        state: &mut AppRuntimeState,
        position_ms: u64,
        at_host_mono_us: u64,
    ) -> Option<crate::sync::policy::SyncDecision> {
        use crate::sync::policy::{DriftController, SyncAction, SyncCapabilities, SyncPolicy};

        // M5B: manual sync is the explicitly labeled limited mode. Position is
        // still reported, but nothing is ever commanded into the provider.
        if state.provider.manual_sync {
            return None;
        }
        let (drift_ms, _) = Self::drift_correction_for_player(state, position_ms)?;
        if drift_ms.unsigned_abs() > MAX_PLAUSIBLE_PROVIDER_DRIFT_MS {
            if let Some((_, controller)) = state.provider_drift.as_mut() {
                controller.reset();
            }
            return None;
        }
        // A live edge has no seekable range (it reports no duration), so it
        // accepts rate correction but never a positional jump.
        let live = state
            .provider_chooser
            .selected
            .as_ref()
            .and_then(|selected| selected.evidence.as_ref())
            .is_some_and(|evidence| evidence.duration_ms == 0);
        let route = state.playback.route()?;
        let capabilities = SyncCapabilities::from_capability_set(
            &crate::playback::registry::capabilities_for(route.adapter()),
        );
        let route_changed = !matches!(&state.provider_drift, Some((active, _)) if *active == route);
        if route_changed {
            state.provider_drift =
                Some((route, DriftController::new(SyncPolicy::TUNED, capabilities)));
        }
        let decision = state
            .provider_drift
            .as_mut()
            .expect("installed above")
            .1
            .decide(at_host_mono_us / 1_000, drift_ms, position_ms as i64);
        Self::record_drift_observation(state, drift_ms, decision, at_host_mono_us);
        if matches!(decision.action, SyncAction::None)
            || (live && matches!(decision.action, SyncAction::Seek { .. }))
        {
            None
        } else {
            Some(decision)
        }
    }

    /// M3C: dispatch a drift decision through the room's playback session, so
    /// the provider transport (CDP seek, script rate) does the work and its
    /// rejection surfaces in the playback contract.
    pub(super) fn dispatch_provider_correction(
        playback: &mut crate::playback::runtime::RoomPlayback,
        decision: crate::sync::policy::SyncDecision,
    ) {
        use crate::playback::contract::PlaybackCommand;
        use crate::sync::policy::SyncAction;
        let command = match decision.action {
            SyncAction::None => return,
            SyncAction::Rate { rate } => PlaybackCommand::SetRate { rate },
            SyncAction::Seek { position_ms } => PlaybackCommand::Seek {
                position_ms: position_ms.max(0) as u64,
            },
        };
        if let Err(error) = playback.dispatch(command) {
            tracing::debug!(?error, "provider drift correction rejected by the contract");
        }
    }

    pub(super) async fn pause_provider_for_recovery(&self) {
        let iframe_pause = {
            let state = self.lock();
            state.youtube.enabled
                && (state.sync.strict_sync_paused || state.room_state == RoomState::Ended)
        };
        if iframe_pause {
            let position = self.lock().sync.position_ms;
            self.queue_youtube_command(Action::Pause, position, None);
            return;
        }
        let managed_youtube = self.lock().youtube.managed_fallback;
        if managed_youtube {
            self.pause_managed_youtube_for_recovery().await;
            return;
        }
        let context = {
            let mut state = self.lock();
            if state.provider.manual_sync || state.youtube.managed_fallback {
                return;
            }
            if (!state.sync.strict_sync_paused && state.room_state != RoomState::Ended)
                || Self::selected_provider(&state).is_none()
            {
                return;
            }
            state
                .chrome_session
                .take()
                .map(|session| (session, state.chrome_generation, state.session_generation))
        };
        let Some((session, chrome_generation, generation)) = context else {
            return;
        };
        let result = tokio::task::spawn_blocking(move || {
            let paused = (|| {
                let mut page = session.legacy_page()?;
                let command =
                    crate::providers::generic::GenericProviderAdapter.pause(page.next_command_id());
                page.execute(&command)
                    .and_then(|r| crate::providers::sync::verify_action_result(&r))
            })();
            (session, paused.is_ok())
        })
        .await;
        if let Ok((session, paused)) = result {
            self.restore_room_browser(Some(session), chrome_generation);
            let mut state = self.lock();
            if state.session_generation == generation && !paused {
                state.error=Some("Movie Party could not confirm a pause in Chrome. Pause the provider video manually before continuing.".into());
                state.provider.readiness = crate::providers::sync::ProviderReadiness::Error;
            }
        }
    }
    async fn pause_managed_youtube_for_recovery(&self) {
        let (selection, target, document, session, room_generation, browser_generation, receipt) = {
            let mut state = self.lock();
            if !state.youtube.managed_fallback
                || state.youtube.handoff
                || state.provider.manual_sync
                || (!state.sync.strict_sync_paused && state.room_state != RoomState::Ended)
                || state.playback.pending_len() != 0
                || state.chrome_session.is_none()
            {
                return;
            }
            let Some(selection) = Self::selected_provider(&state) else {
                return;
            };
            let Some(tab) = state.provider_chooser.selected.as_ref().filter(|tab| {
                tab.playback_ready
                    && tab.player.as_ref().is_some_and(|p| !p.paused)
                    && tab
                        .identity
                        .as_ref()
                        .is_some_and(|i| selection.matches_identity(i))
                    && tab
                        .evidence
                        .as_ref()
                        .is_some_and(|e| managed_youtube_evidence_matches(&selection, e))
            }) else {
                return;
            };
            let (target, document) = (tab.target_id.clone(), tab.selection_key());
            state
                .playback
                .install_remote(PlaybackRoute::ManagedChromium, |_| CommandOutcome::Accepted);
            let Ok((CommandOutcome::Accepted, Some(receipt))) =
                state.playback.dispatch_with_receipt(PlaybackCommand::Pause)
            else {
                return;
            };
            let session = state.chrome_session.take().expect("guarded above");
            (
                selection,
                target,
                document,
                session,
                state.session_generation,
                state.chrome_generation,
                receipt,
            )
        };
        let runtime = self.clone();
        let result = tokio::task::spawn_blocking(move || {
            let still_current = |state: &AppRuntimeState| {
                state.session_generation == room_generation
                    && state.chrome_generation == browser_generation
                    && state.youtube.managed_fallback
                    && !state.provider.manual_sync
                    && Self::selected_provider(state).as_ref() == Some(&selection)
                    && state.playback.is_pending(receipt)
                    && state
                        .provider_chooser
                        .selected
                        .as_ref()
                        .is_some_and(|tab| tab.selection_key() == document)
            };
            let outcome = (|| {
                if !still_current(&runtime.lock()) {
                    return Err(Outcome::Rejected);
                }
                let mut page = session.legacy_target(&target).map_err(|_| Outcome::Rejected)?;
                let current = observe_selected(&mut page, &selection, true)?;
                if !still_current(&runtime.lock()) {
                    return Err(Outcome::Rejected);
                }
                if current.paused {
                    return Ok(());
                }
                let response = page
                    .evaluate(&crate::providers::playback::action_expression(Action::Pause, current.position_ms))
                    .map_err(|_| Outcome::TimedOut)?;
                if response["result"]["value"].as_str() == Some("APPLIED")
                    && response.get("exceptionDetails").is_none()
                    && observe_selected(&mut page, &selection, true)?.paused
                {
                    Ok(())
                } else {
                    Err(Outcome::Rejected)
                }
            })();
            runtime.restore_room_browser(Some(session), browser_generation);
            let mut state = runtime.lock();
            if !still_current(&state) {
                state.playback.finish_receipt(receipt, CommandOutcome::Superseded);
                return;
            }
            let command_outcome = match outcome {
                Ok(()) => CommandOutcome::Applied,
                Err(Outcome::TimedOut) => CommandOutcome::TimedOut,
                Err(_) => CommandOutcome::Rejected,
            };
            state.playback.finish_receipt(receipt, command_outcome);
            if command_outcome != CommandOutcome::Applied {
                state.error = Some("Pause was not verified in the optional browser. Pause the video there, then retry Ready.".into());
                state.local_participant.media_ready = false;
                state.provider.readiness = crate::providers::sync::ProviderReadiness::Error;
            }
        }).await;
        if result.is_err() {
            self.lock()
                .playback
                .finish_receipt(receipt, CommandOutcome::Rejected);
        }
    }

    pub(super) fn observe_provider_health(
        &self,
        tabs: &[crate::providers::content::ContentTab],
    ) -> bool {
        self.observe_provider_health_if(tabs, |_| true)
    }

    pub(super) fn observe_provider_health_if(
        &self,
        tabs: &[crate::providers::content::ContentTab],
        current: impl FnOnce(&AppRuntimeState) -> bool,
    ) -> bool {
        let mut state = self.lock();
        if !current(&state) {
            return false;
        }
        let Some(selection) = Self::selected_provider(&state) else {
            return true;
        };
        let matching: Vec<_> = tabs
            .iter()
            .filter(|t| {
                t.identity
                    .as_ref()
                    .is_some_and(|i| selection.matches_identity(i))
                    && t.evidence.as_ref().is_some_and(|e| {
                        selection
                            .evidence
                            .matches(e, &selection.provider, &selection.content_id)
                    })
            })
            .collect();
        let tab = state
            .provider_chooser
            .selected
            .as_ref()
            .and_then(|selected| {
                matching
                    .iter()
                    .find(|tab| tab.target_id == selected.target_id)
                    .copied()
            })
            .or_else(|| {
                if matching.len() == 1 {
                    Some(matching[0])
                } else {
                    let focused: Vec<_> =
                        matching.iter().filter(|tab| tab.focused).copied().collect();
                    if focused.len() == 1 {
                        Some(focused[0])
                    } else {
                        None
                    }
                }
            });
        let Some(tab) = tab else {
            return true;
        };
        let Some(player) = &tab.player else {
            return true;
        };
        // Actual provider observations feed the existing playback snapshot and
        // canonical host-clock comparison; never advance a synthetic timer UI.
        state.sync.position_ms = player.position_ms;
        state.player_snapshot.position_ms = player.position_ms;
        state.player_snapshot.duration_ms = Some(player.duration_ms);
        state.player_snapshot.buffered_ahead_ms = Some(player.buffer_ms);
        state.player_snapshot.state = if player.ended {
            "COMPLETED"
        } else if !player.ready() {
            "BUFFERING"
        } else if player.paused {
            "PAUSED"
        } else {
            "PLAYING"
        }
        .into();
        state.local_participant.buffer_ahead_ms = player.buffer_ms;
        state.buffer.guest_buffer_ahead_ms = player.buffer_ms;
        if state.room_state == RoomState::Ended {
            return false;
        }
        if state.provider_gesture_required {
            let previous = if Self::is_host_role(&state) {
                state
                    .provider_room
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .descriptor
                    .playback
                    .as_ref()
                    .and_then(|op| op.host.as_ref())
                    .map(|r| r.position_ms)
            } else {
                state
                    .guest_provider
                    .playback_report
                    .as_ref()
                    .map(|r| r.position_ms)
            };
            if player.ready()
                && (!player.paused
                    || previous.is_some_and(|p| player.position_ms > p.saturating_add(100)))
            {
                state.provider_gesture_required = false;
                state.sync.strict_sync_paused = true;
                state.error = None;
            } else {
                return false;
            }
        }
        let history_write = self.observe_provider_watch(&mut state, player);
        if let Some(write) = history_write {
            self.queue_history_write(state.session_generation, None, write);
        }
        if player.ended {
            crate::providers::playback::diagnostic(
                Action::Pause,
                Outcome::Ended,
                selection.content_revision,
            );
            let host = Self::is_host_role(&state);
            Self::invalidate_provider_content(&mut state);
            state.provider.state = "ENDED · The provider reached the end of this video".into();
            state.provider.readiness = crate::providers::sync::ProviderReadiness::NotStarted;
            if host {
                state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .ended();
                state.room_state = RoomState::Ended;
                state.sync.strict_sync_paused = false;
                Self::send_host_event(
                    &mut state,
                    QuicServerEvent::RoomStateUpdate {
                        state: "ENDED".into(),
                        position_ms: player.position_ms,
                        observation: None,
                    },
                );
            } else {
                state
                    .guest_provider
                    .observe(
                        crate::providers::selection::ContentLoadingState::ContentConfirmed,
                        tab.evidence.clone(),
                    )
                    .ok();
                state.room_state = RoomState::Buffering;
                state.error = Some(
                    "Your provider reached the end. The host must confirm the room has finished."
                        .into(),
                );
            }
            sync_room_snapshot(&mut state);
            return false;
        }
        let out_of_sync = state.room_state == RoomState::Playing
            && (player.paused
                || ((Self::is_host_role(&state) || state.clock_calibrated)
                    && Self::projected_host_position_ms(&state)
                        .is_some_and(|target| target.abs_diff(player.position_ms) > 1500)));
        if (!player.ready() || out_of_sync)
            && (state.room_state == RoomState::Playing || state.provider_verifying.is_some())
        {
            crate::providers::playback::diagnostic(
                Action::Pause,
                Outcome::Buffering,
                selection.content_revision,
            );
            Self::invalidate_provider_content(&mut state);
            state.room_state = RoomState::Buffering;
            state.provider.state = if out_of_sync {
                "PAUSED · Provider playback diverged. Check both players, then retry Ready."
            } else {
                "BUFFERING · Waiting for the selected provider player"
            }
            .into();
            state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
            if Self::is_host_role(&state) {
                if let Some(op) = state
                    .provider_room
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .descriptor
                    .playback
                    .as_mut()
                {
                    if op.phase == Phase::Verifying {
                        op.phase = Phase::Failed;
                    }
                }
                let position = player.position_ms;
                Self::send_host_event(
                    &mut state,
                    QuicServerEvent::BufferLow {
                        position_ms: position,
                        buffer_ahead_ms: player.buffer_ms,
                    },
                );
            } else {
                state
                    .guest_provider
                    .observe(
                        crate::providers::selection::ContentLoadingState::ContentConfirmed,
                        tab.evidence.clone(),
                    )
                    .ok();
            }
            sync_room_snapshot(&mut state);
            return false;
        }
        true
    }
    pub(super) fn selected_provider(state: &AppRuntimeState) -> Option<ProviderSelection> {
        if Self::is_host_role(state) {
            state
                .provider_room
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .descriptor
                .selection
                .clone()
        } else {
            state.guest_provider.selection().cloned()
        }
    }
    pub(super) fn begin_provider_operation(state: &mut AppRuntimeState, event: &QuicServerEvent) {
        let Some(selection) = Self::selected_provider(state) else {
            return;
        };
        let (id, action, target, resume) = match event {
            QuicServerEvent::PlayCommit {
                operation_id,
                target_position_ms,
                ..
            } => (operation_id, Action::Play, *target_position_ms, true),
            QuicServerEvent::PauseCommit {
                operation_id,
                target_position_ms,
                ..
            } => (operation_id, Action::Pause, *target_position_ms, false),
            QuicServerEvent::SeekCommit {
                operation_id,
                target_position_ms,
                resume_after_seek,
                ..
            } => (
                operation_id,
                Action::Seek,
                *target_position_ms,
                *resume_after_seek,
            ),
            _ => return,
        };
        state.provider_prepare_started = None;
        let mut room = state
            .provider_room
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if room
            .descriptor
            .playback
            .as_ref()
            .is_some_and(|op| op.operation_id == *id)
        {
            return;
        }
        room.playback_sequence = room.playback_sequence.saturating_add(1);
        room.playback_started = Some(Instant::now());
        room.descriptor.playback = Some(Operation {
            context: selection.context(),
            operation_id: id.clone(),
            sequence: room.playback_sequence,
            action,
            target_ms: target,
            resume,
            phase: Phase::Verifying,
            host: None,
            guest: None,
        });
    }

    pub(super) fn guard_provider_playback(state: &mut AppRuntimeState) {
        if Self::selected_provider(state).is_none() || state.room_state != RoomState::Playing {
            return;
        }
        let operation = if Self::is_host_role(state) {
            state
                .provider_room
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .descriptor
                .playback
                .clone()
        } else {
            state
                .guest_provider
                .descriptor
                .as_ref()
                .and_then(|d| d.playback.clone())
        };
        let confirmed = operation.as_ref().is_some_and(|op| {
            op.phase == Phase::Applied
                && op.action == Action::Play
                && op.sequence == state.provider_decision_sequence
        });
        let local_ready = if Self::is_host_role(state) {
            Self::provider_peer_selection_ready(state)
        } else {
            state.guest_provider.state
                == crate::providers::selection::ContentLoadingState::PlaybackReady
                && state
                    .guest_provider
                    .playback_report
                    .as_ref()
                    .is_some_and(|r| {
                        operation.as_ref().is_some_and(|op| {
                            r.operation_id == op.operation_id && r.outcome == Outcome::Applied
                        })
                    })
        };
        if !confirmed || !local_ready {
            let failed = operation
                .as_ref()
                .is_some_and(|op| op.phase == Phase::Failed);
            state.room_state = if failed {
                RoomState::Buffering
            } else {
                RoomState::ReadyCheck
            };
            if failed {
                state.sync.strict_sync_paused = true;
            }
        }
    }

    pub(super) fn dispatch_selected_provider(&self, kind: &str, target: u64, operation_id: &str) {
        let Some(action) = Action::from_commit(kind) else {
            return;
        };
        let (
            selection,
            id,
            generation,
            chrome_generation,
            deadline,
            companion,
            youtube,
            managed_youtube,
            receipt,
        ) = {
            let mut state = self.lock();
            if state.provider.manual_sync {
                return;
            }
            let Some(selection) = Self::selected_provider(&state) else {
                return;
            };
            if selection.provider == "youtube"
                && (state.youtube.handoff || state.youtube.return_to_embed.is_some())
            {
                return;
            }
            if state.last_committed_operation_id.as_deref() != Some(operation_id)
                || !state.playback.claim_operation(operation_id)
            {
                return;
            }
            let id = operation_id.to_owned();
            let youtube = selection.provider == "youtube" && state.youtube.enabled;
            let companion = (!youtube)
                .then(|| state.provider_companion_route)
                .flatten()
                .map(|_| {
                    state
                        .provider_chooser
                        .selected
                        .as_ref()
                        .map(|tab| tab.selection_key())
                });
            let receipt = if companion.is_some() {
                None // That path already owns its adapter receipt and observed ack.
            } else {
                let route = if youtube {
                    PlaybackRoute::YoutubeEmbed
                } else {
                    PlaybackRoute::ManagedChromium
                };
                let command = match action {
                    Action::Play => PlaybackCommand::Play,
                    Action::Pause => PlaybackCommand::Pause,
                    Action::Seek => PlaybackCommand::Seek {
                        position_ms: target,
                    },
                };
                // Register one real outstanding command before touching the transport.
                state
                    .playback
                    .install_remote(route, |_| CommandOutcome::Accepted);
                match state.playback.dispatch_with_receipt(command) {
                    Ok((CommandOutcome::Accepted, Some(adapter))) => {
                        Some(SelectedPlaybackReceipt {
                            adapter,
                            browser_generation: (!youtube).then_some(state.chrome_generation),
                        })
                    }
                    _ => {
                        Self::set_player_error(
                            &mut state,
                            "Movie Party could not queue the provider command.".into(),
                        );
                        let snapshot = snapshot_from_state(&state);
                        drop(state);
                        self.inner.emit(snapshot);
                        return;
                    }
                }
            };
            (
                selection,
                id,
                state.session_generation,
                state.chrome_generation,
                state.committed_playback.as_ref().map(|p| {
                    instant_for_host_mono(
                        p.execute_at_host_mono_us,
                        if Self::is_host_role(&state) {
                            0
                        } else {
                            state.clock_offset_to_host_us
                        },
                    )
                }),
                companion,
                youtube,
                state.youtube.managed_fallback,
                receipt,
            )
        };
        if youtube {
            let Some(receipt) = receipt else {
                return;
            };
            let outcome =
                if action == Action::Play && !play_deadline_valid(deadline, Instant::now()) {
                    Outcome::TimedOut
                } else if self.queue_youtube_command_with_receipt(
                    action,
                    target,
                    Some(id.clone()),
                    Some(receipt.adapter),
                ) {
                    return;
                } else {
                    Outcome::Rejected
                };
            let _ = self.complete_provider_report(
                &selection,
                generation,
                Some(receipt),
                Report {
                    context: selection.context(),
                    operation_id: id,
                    action,
                    outcome,
                    position_ms: target,
                },
            );
            return;
        }
        if let Some(document_key) = companion {
            let current = self.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let before = current
                    .lock()
                    .provider_chooser
                    .selected
                    .as_ref()
                    .and_then(|tab| tab.player.clone());
                let cutoff =
                    deadline.and_then(|instant| instant.checked_add(Duration::from_millis(500)));
                let mut position = target;
                let mut outcome = Outcome::Rejected;
                if action == Action::Play && !play_deadline_valid(deadline, Instant::now()) {
                    outcome = Outcome::TimedOut;
                } else if let Some(receipt) = document_key.as_deref().and_then(|key| {
                    current
                        .dispatch_companion_playback(
                            action,
                            target,
                            generation,
                            if action == Action::Play { cutoff } else { None },
                            Some((id.as_str(), key)),
                        )
                        .ok()
                }) {
                    let started = Instant::now();
                    let mut acknowledged = false;
                    while started.elapsed() < Duration::from_secs(9) {
                        let (still_current, observed, gesture) = {
                            let state = current.lock();
                            (
                                state.session_generation == generation
                                    && state.provider_chooser.selected.as_ref().is_some_and(
                                        |tab| {
                                            document_key.as_deref()
                                                == Some(tab.selection_key().as_str())
                                        },
                                    )
                                    && Self::selected_provider(&state).as_ref() == Some(&selection)
                                    && state.last_committed_operation_id.as_deref()
                                        == Some(id.as_str()),
                                state
                                    .provider_chooser
                                    .selected
                                    .as_ref()
                                    .and_then(|tab| tab.player.clone()),
                                state.companion.last_command_error.as_deref() == Some("Blocked"),
                            )
                        };
                        if !still_current {
                            return;
                        }
                        if !acknowledged {
                            match current.companion_operation_outcome(receipt) {
                                Some(crate::playback::contract::CommandOutcome::Applied) => {
                                    acknowledged = true
                                }
                                Some(crate::playback::contract::CommandOutcome::TimedOut) => {
                                    outcome = Outcome::TimedOut;
                                    break;
                                }
                                Some(_) => {
                                    outcome = if gesture {
                                        Outcome::GestureRequired
                                    } else {
                                        Outcome::Rejected
                                    };
                                    break;
                                }
                                None => {}
                            }
                        }
                        if acknowledged
                            && observed.as_ref().is_some_and(|player| {
                                player.verifies(action, target)
                                    && (action != Action::Play
                                        || before.as_ref().is_some_and(|old| {
                                            player.position_ms > old.position_ms
                                        }))
                            })
                        {
                            position = observed.map_or(target, |player| player.position_ms);
                            outcome = Outcome::Applied;
                            break;
                        }
                        outcome = Outcome::TimedOut;
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                let _ = current.complete_provider_report(
                    &selection,
                    generation,
                    None,
                    Report {
                        context: selection.context(),
                        operation_id: id,
                        action,
                        outcome,
                        position_ms: position,
                    },
                );
            });
            return;
        }
        let Some(receipt) = receipt else {
            return;
        };
        let runtime = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            // Other observers may temporarily own Chrome. Wait boundedly rather
            // than interpreting that borrow as a browser crash.
            let start = Instant::now();
            let session = loop {
                let mut state = runtime.lock();
                if !Self::selected_playback_is_current(&state, &selection, &id, generation, receipt)
                {
                    state
                        .playback
                        .finish_receipt(receipt.adapter, CommandOutcome::Superseded);
                    return;
                }
                if let Some(session) = state.chrome_session.take() {
                    break Some(session);
                }
                drop(state);
                if start.elapsed() > Duration::from_secs(4) {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(40));
            };
            let (outcome, position) = if let Some(session) = session {
                let result = (|| {
                    let mut page = session.legacy_page().map_err(|_| Outcome::Rejected)?;
                    let before = observe_selected(&mut page, &selection, managed_youtube)?;
                    if action == Action::Play && !play_deadline_valid(deadline, Instant::now()) {
                        return Err(Outcome::TimedOut);
                    }
                    {
                        let state = runtime.lock();
                        if !Self::selected_playback_is_current(
                            &state, &selection, &id, generation, receipt,
                        ) {
                            return Err(Outcome::Rejected);
                        }
                    }
                    if action != Action::Pause && !before.ready() {
                        return Err(if before.ended {
                            Outcome::Ended
                        } else {
                            Outcome::Buffering
                        });
                    }
                    let response = page
                        .evaluate(&crate::providers::playback::action_expression(
                            action, target,
                        ))
                        .map_err(|_| Outcome::TimedOut)?;
                    match response["result"]["value"].as_str() {
                        Some("GESTURE_REQUIRED") => return Err(Outcome::GestureRequired),
                        Some("APPLIED") if response.get("exceptionDetails").is_none() => {}
                        _ => return Err(Outcome::Rejected),
                    }
                    let after = observe_selected(&mut page, &selection, managed_youtube)?;
                    if !after.verifies(action, target) {
                        return Err(Outcome::Rejected);
                    }
                    if action == Action::Play {
                        std::thread::sleep(Duration::from_millis(180));
                        let advancing = observe_selected(&mut page, &selection, managed_youtube)?;
                        if !advancing.verifies(action, target)
                            || advancing.position_ms <= after.position_ms
                        {
                            return Err(Outcome::Rejected);
                        }
                    }
                    Ok(after.position_ms)
                })();
                runtime.restore_room_browser(Some(session), chrome_generation);
                match result {
                    Ok(position) => (Outcome::Applied, position),
                    Err(outcome) => (outcome, target),
                }
            } else {
                (Outcome::TimedOut, target)
            };
            let report = Report {
                context: selection.context(),
                operation_id: id,
                action,
                outcome,
                position_ms: position,
            };
            let _ = runtime.complete_provider_report(&selection, generation, Some(receipt), report);
        });
    }

    fn selected_playback_is_current(
        state: &AppRuntimeState,
        selection: &ProviderSelection,
        operation: &str,
        room_generation: u64,
        receipt: SelectedPlaybackReceipt,
    ) -> bool {
        state.session_generation == room_generation
            && Self::selected_provider(state).as_ref() == Some(selection)
            && state.last_committed_operation_id.as_deref() == Some(operation)
            && receipt
                .browser_generation
                .is_none_or(|id| id == state.chrome_generation)
            && state.playback.is_pending(receipt.adapter)
    }

    pub(super) fn complete_provider_report(
        &self,
        selection: &ProviderSelection,
        generation: u64,
        receipt: Option<SelectedPlaybackReceipt>,
        report: Report,
    ) -> Result<AppSnapshot, String> {
        let mut state = self.lock();
        if report.context != selection.context()
            || state.session_generation != generation
            || Self::selected_provider(&state).as_ref() != Some(selection)
            || state.last_committed_operation_id.as_deref() != Some(&report.operation_id)
            || receipt.is_some_and(|receipt| {
                !Self::selected_playback_is_current(
                    &state,
                    selection,
                    &report.operation_id,
                    generation,
                    receipt,
                )
            })
        {
            if let Some(receipt) = receipt {
                state
                    .playback
                    .finish_receipt(receipt.adapter, CommandOutcome::Superseded);
            }
            return Err("Stale provider operation result".into());
        }
        let outcome = report.outcome;
        if let Some(receipt) = receipt {
            let outcome = match outcome {
                Outcome::Applied => CommandOutcome::Applied,
                Outcome::TimedOut => CommandOutcome::TimedOut,
                Outcome::Cancelled => CommandOutcome::Cancelled,
                _ => CommandOutcome::Rejected,
            };
            if !state.playback.finish_receipt(receipt.adapter, outcome) {
                return Err("Provider command no longer awaits a result".into());
            }
        }
        crate::providers::playback::diagnostic(report.action, outcome, selection.content_revision);
        if Self::is_host_role(&state) {
            let solo = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .guest_is_abandoned();
            if let Some(op) = state
                .provider_room
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .descriptor
                .playback
                .as_mut()
            {
                op.record(report, true, solo);
            }
        } else {
            state.guest_provider.playback_report = Some(report);
            let content_state = if outcome == Outcome::Applied {
                state.guest_provider.state
            } else {
                crate::providers::selection::ContentLoadingState::Error
            };
            let observed = if outcome == Outcome::Applied {
                state.guest_provider.observed.clone()
            } else {
                None
            };
            state.guest_provider.observe(content_state, observed).ok();
        }
        if outcome != Outcome::Applied {
            state.provider_gesture_required = outcome == Outcome::GestureRequired;
            state.sync.strict_sync_paused = true;
            state.room_state = RoomState::Buffering;
            state.provider.readiness = crate::providers::sync::ProviderReadiness::Error;
            state.error=Some(if outcome==Outcome::GestureRequired {"Click to enable playback. In managed Chrome, click the video play button once, then pause it and retry Ready."}else{"Provider playback was not verified. Playback remains paused; reopen the selected title and retry Ready."}.into());
        }
        drop(state);
        self.settle_provider_playback();
        let snapshot = self.snapshot();
        self.inner.emit(snapshot.clone());
        Ok(snapshot)
    }

    pub(super) fn settle_provider_playback(&self) {
        let prepare_timeout = {
            let state = self.lock();
            Self::is_host_role(&state)
                && Self::selected_provider(&state).is_some()
                && state.pending_operation_id.is_some()
                && state.commit_scheduled_for.is_none()
                && state
                    .provider_prepare_started
                    .is_some_and(|t| t.elapsed() > Duration::from_secs(15))
        };
        if prepare_timeout {
            let position = {
                let mut state = self.lock();
                Self::invalidate_provider_content(&mut state);
                state.error = Some(
                    "Provider preparation timed out. Check both players and retry Ready.".into(),
                );
                state.sync.position_ms
            };
            crate::providers::playback::diagnostic(Action::Play, Outcome::TimedOut, 0);
            self.report_buffer_low(position, 0);
        }

        let operation = {
            let state = self.lock();
            if !Self::is_host_role(&state) {
                return;
            }
            let mut room = state
                .provider_room
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let peer_not_ready = room.guest_ack.as_ref().is_some_and(|ack| {
                ack.state != crate::providers::selection::ContentLoadingState::PlaybackReady
            });
            if peer_not_ready {
                if let Some(op) = room.descriptor.playback.as_mut() {
                    if op.phase == Phase::Verifying && op.action != Action::Pause {
                        op.phase = Phase::Failed;
                    }
                }
            }
            if room
                .playback_started
                .is_some_and(|t| t.elapsed() > Duration::from_secs(15))
            {
                if let Some(op) = room.descriptor.playback.as_mut() {
                    if op.phase == Phase::Verifying {
                        op.phase = Phase::Failed;
                        crate::providers::playback::diagnostic(
                            op.action,
                            Outcome::TimedOut,
                            op.context.content_revision,
                        );
                    }
                }
            }
            room.descriptor.playback.clone()
        };
        if let Some(op) = operation {
            self.apply_provider_decision(op);
        }
    }

    pub(super) fn apply_provider_decision(&self, operation: Operation) {
        let resume = {
            let mut state = self.lock();
            if state.room_state == RoomState::Ended {
                return;
            }
            if Self::selected_provider(&state).is_none_or(|s| s.context() != operation.context) {
                return;
            }
            if operation.sequence < state.provider_decision_sequence {
                return;
            }
            if !Self::is_host_role(&state)
                && operation.phase == Phase::Applied
                && (state.guest_provider.state
                    != crate::providers::selection::ContentLoadingState::PlaybackReady
                    || state
                        .guest_provider
                        .playback_report
                        .as_ref()
                        .is_none_or(|r| {
                            r.operation_id != operation.operation_id
                                || r.context != operation.context
                                || r.outcome != Outcome::Applied
                        }))
            {
                return;
            }
            if !Self::is_host_role(&state) {
                if let Some(descriptor) = state.guest_provider.descriptor.as_mut() {
                    if descriptor
                        .playback
                        .as_ref()
                        .is_some_and(|old| !operation.follows(old))
                    {
                        return;
                    }
                    descriptor.playback = Some(operation.clone());
                }
            }
            if operation.phase == Phase::Verifying
                || state.provider_decision_sequence == operation.sequence
            {
                return;
            }
            state.provider_decision_sequence = operation.sequence;
            state.provider_verifying = None;
            let applied = operation.phase == Phase::Applied;
            state.sync.strict_sync_paused = !applied || operation.action != Action::Play;
            state.room_state = if applied && operation.action == Action::Play {
                RoomState::Playing
            } else if applied {
                RoomState::Paused
            } else {
                RoomState::Buffering
            };
            if !applied {
                state.committed_playback = None;
                state.error=Some("A provider could not verify the operation. Both players are paused; check Chrome and retry Ready.".into());
            } else {
                state.sync.position_ms = operation.target_ms;
                state.error = None;
            }
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .room_state = state.room_state;
            sync_room_snapshot(&mut state);
            applied
                && operation.action == Action::Seek
                && operation.resume
                && Self::is_host_role(&state)
        };
        if resume {
            self.host_play();
        }
    }

    pub fn focus_provider_playback(&self) -> Result<AppSnapshot, String> {
        if !self.lock().provider_gesture_required {
            return Err("Playback does not currently require a browser gesture.".into());
        }
        if self.lock().provider_companion_route.is_some() {
            return Err("Switch to your selected browser tab and click its player once, then return and retry Ready.".into());
        }
        let (session, generation) = {
            let mut state = self.lock();
            if state.youtube.return_to_embed.is_some() || state.youtube.handoff {
                return Err("Wait for the current player return.".into());
            }
            (
                state
                    .chrome_session
                    .take()
                    .ok_or("Chrome is busy. Try again shortly.")?,
                state.chrome_generation,
            )
        };
        let result: Result<(), &str> = (|| {
            let mut page = session
                .legacy_page()
                .map_err(|_| "Open the selected provider title in Chrome.")?;
            let id = page.next_command_id();
            page.execute(&crate::providers::chrome::CdpCommand {
                id,
                method: "Page.bringToFront",
                params: serde_json::json!({}),
            })
            .map_err(|_| "Could not focus Chrome.")?;
            Ok(())
        })();
        self.restore_room_browser(Some(session), generation);
        result?;
        Ok(self.snapshot())
    }
}

/// Observing an ordinary player briefly change duration is allowed for an
/// in-app YouTube timeline. It is not authorization for the optional managed
/// route to issue a command into an unrelated/replacement timeline.
pub(super) fn managed_youtube_evidence_matches(
    selection: &ProviderSelection,
    observed: &crate::providers::selection::ContentEvidence,
) -> bool {
    selection.provider == "youtube"
        && selection.evidence.duration_ms > 0
        && observed.duration_ms > 0
        && selection
            .evidence
            .duration_ms
            .abs_diff(observed.duration_ms)
            <= 1500
        && selection
            .evidence
            .matches(observed, &selection.provider, &selection.content_id)
}

fn observe_selected(
    page: &mut crate::providers::chrome::CdpPageSession,
    selection: &ProviderSelection,
    managed_youtube: bool,
) -> Result<Observation, Outcome> {
    let response = page
        .evaluate(crate::providers::chrome::content::OBSERVE_PAGE)
        .map_err(|_| Outcome::TimedOut)?;
    let v = &response["result"]["value"];
    let identity = crate::providers::content::parse_content(
        &selection.provider,
        v["url"].as_str().ok_or(Outcome::Rejected)?,
    )
    .map_err(|_| Outcome::Rejected)?;
    let evidence = crate::providers::selection::ContentEvidence {
        title: v["title"].as_str().unwrap_or("").trim().into(),
        duration_ms: v["durationMs"].as_u64().unwrap_or(0),
        player_content_id: v[if managed_youtube {
            "activePlayerContentId"
        } else {
            "playerContentId"
        }]
        .as_str()
        .map(str::to_owned),
    };
    let matching = if managed_youtube {
        managed_youtube_evidence_matches(selection, &evidence)
    } else {
        selection
            .evidence
            .matches(&evidence, &selection.provider, &selection.content_id)
    };
    if !selection.matches_identity(&identity) || !matching {
        return Err(Outcome::Rejected);
    }
    serde_json::from_value(v["player"].clone()).map_err(|_| Outcome::Rejected)
}

fn play_deadline_valid(deadline: Option<Instant>, now: Instant) -> bool {
    deadline.is_some_and(|deadline| {
        now.saturating_duration_since(deadline) <= Duration::from_millis(500)
    })
}

// ── M6A: generic website media discovery ────────────────────────────────────

use crate::providers::generic::{
    DiscoveryOutcome, GenericMediaPhase, MediaCandidate, MediaCapabilities,
};
use crate::providers::generic_source::{
    website_support, GenericSourceDescriptor, GenericSourceError, GenericSourcePhase,
    GuestObservation, Negotiation, OpenIntent, SafeDestination, SourceFacts, SourceProbe,
};

impl AppRuntime {
    /// One discovery pass against the live generic page.
    ///
    /// Records what the page exposes, measures the chosen element, and marks the
    /// room playback-ready only when the choice is unambiguous (one plausible
    /// player, or one decisively ahead of the rest). Two plausible players leave
    /// the room in `AMBIGUOUS` until the user picks — the adapter never guesses.
    pub fn discover_generic_media(&self) -> AppSnapshot {
        self.discover_generic_media_from(None)
    }

    pub(super) fn discover_generic_media_from(
        &self,
        expected: Option<&ProviderActionOrigin>,
    ) -> AppSnapshot {
        let origin = {
            let mut state = self.lock();
            if state.provider.mode != "GENERIC_LINK"
                || expected.is_some_and(|origin| !origin.owns(&state))
            {
                return snapshot_from_state(&state);
            }
            state.generic_media.phase = GenericMediaPhase::Searching;
            state.generic_media.message = None;
            ProviderActionOrigin::capture(&state)
        };
        let response = self.with_generic_page_from(Some(&origin), |page| {
            let command = crate::providers::sync::generic_discovery_command(page.next_command_id());
            page.execute(&command)
        });
        let (outcome, next_origin, previous_token) = {
            let mut state = self.lock();
            if !origin.owns(&state) {
                return snapshot_from_state(&state);
            }
            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    state.generic_media.phase = GenericMediaPhase::Unavailable;
                    state.generic_media.message =
                        Some(format!("Could not inspect the page: {error}"));
                    state.generic_media.candidates.clear();
                    state.generic_media.selected = None;
                    state.generic_media.capabilities = None;
                    return snapshot_from_state(&state);
                }
            };
            let Some(discovery) =
                crate::providers::generic::parse_discovery(&response["result"]["value"])
            else {
                state.generic_media.phase = GenericMediaPhase::Unavailable;
                state.generic_media.message =
                    Some("The page did not answer the media check.".to_string());
                return snapshot_from_state(&state);
            };
            let previous_token = state.generic_media.selected.clone();
            let outcome = state.generic_media.apply_discovery(discovery);
            (
                outcome,
                ProviderActionOrigin::capture(&state),
                previous_token,
            )
        };

        if let DiscoveryOutcome::Selected { candidate } = outcome {
            let capabilities =
                self.probe_generic_capabilities_from(&candidate.token, Some(&next_origin));
            let mut state = self.lock();
            if !next_origin.owns(&state) {
                return snapshot_from_state(&state);
            }
            if let Some(capabilities) = capabilities {
                Self::apply_generic_selection(&mut state, candidate, capabilities);
            } else {
                state.generic_media.phase = GenericMediaPhase::Unavailable;
                state.generic_media.message =
                    Some("The selected player did not answer the capability check.".to_string());
                state.generic_media.candidates = vec![candidate];
                state.generic_media.selected = None;
                state.generic_media.capabilities = None;
                state.provider.readiness = crate::providers::sync::ProviderReadiness::Ready;
            }
        }

        let replaced = {
            let state = self.lock();
            previous_token.is_some()
                && previous_token != state.generic_media.selected
                && !Self::is_host_role(&state)
        };
        if replaced {
            self.guest_source_changed();
        }
        self.after_generic_page_changed();
        self.snapshot()
    }

    /// Keep the negotiated source in step with whichever side just changed:
    /// the host republishes its descriptor, the guest re-measures its own page.
    fn after_generic_page_changed(&self) {
        let is_host = {
            let state = self.lock();
            Self::is_host_role(&state)
        };
        if is_host {
            self.publish_generic_source();
        } else {
            self.observe_guest_generic_source();
        }
    }

    /// The user's explicit choice among ambiguous candidates.
    ///
    /// Only a token this pass surfaced can be chosen: a crafted token for a
    /// hidden or unrelated element is refused, so the chooser cannot be turned
    /// into "play anything on the page".
    pub fn select_generic_media(&self, token: String) -> AppSnapshot {
        let candidate = {
            let state = self.lock();
            if state.provider.mode != "GENERIC_LINK" {
                return snapshot_from_state(&state);
            }
            state
                .generic_media
                .candidates
                .iter()
                .find(|candidate| candidate.token == token)
                .cloned()
        };

        let Some(candidate) = candidate else {
            let (code, message) = crate::providers::sync::provider_runtime_error_response(
                crate::providers::sync::ProviderRuntimeError::MediaNotDetected,
            );
            let mut state = self.lock();
            state.error = Some(format!("{code} {message}"));
            return snapshot_from_state(&state);
        };

        match self.probe_generic_capabilities(&candidate.token) {
            Some(capabilities) => {
                {
                    let mut state = self.lock();
                    Self::apply_generic_selection(&mut state, candidate, capabilities);
                }
                self.after_generic_page_changed();
                self.snapshot()
            }
            None => {
                let mut state = self.lock();
                state.generic_media.message =
                    Some("That player stopped answering. Check the page again.".to_string());
                snapshot_from_state(&state)
            }
        }
    }

    /// Commit a resolved candidate: refresh the token, the measured
    /// capabilities and the provider readiness the lobby gates on.
    fn apply_generic_selection(
        state: &mut AppRuntimeState,
        candidate: MediaCandidate,
        capabilities: MediaCapabilities,
    ) {
        let limitation = capabilities.limitation_summary();
        state.generic_media.selected(candidate, capabilities);
        state.provider.readiness = crate::providers::sync::ProviderReadiness::PlaybackReady;
        state.provider.state = match limitation {
            Some(limitation) => format!("PLAYBACK_READY · {limitation}"),
            None => "PLAYBACK_READY · page media selected".to_string(),
        };
    }

    // ── M18A: generic website source negotiation ────────────────────────────

    /// Host: describe the page it selected for the guest to compare against.
    ///
    /// The descriptor is rebuilt from the live page every time, and its
    /// generation only advances when the page, its stable identifier or the
    /// selected element actually changed. It is stored in the room authority the
    /// authenticated QUIC handler serves, so it can never outlive the room.
    pub fn publish_generic_source(&self) -> Option<GenericSourceDescriptor> {
        let (mode, room, token, capabilities) = {
            let state = self.lock();
            (
                state.provider.mode.clone(),
                state.credentials.as_ref().map(|c| c.room_id.clone()),
                state.generic_media.selected.clone(),
                state.generic_media.capabilities.unwrap_or_default(),
            )
        };
        if mode != "GENERIC_LINK" {
            return None;
        }
        let token = token?;
        let room = room?;
        let probe = self.probe_generic_source(&token, 0)?;
        let destination = SafeDestination::parse(&probe.facts.url).ok()?;
        let fingerprint = probe.facts.fingerprint();

        let mut state = self.lock();
        if state.provider.mode != "GENERIC_LINK" {
            return None;
        }
        let changed = state.generic_source_token.as_deref() != Some(token.as_str())
            || state.generic_media.source.as_ref().is_none_or(|previous| {
                previous.fingerprint != fingerprint || previous.destination != destination
            });
        if changed {
            state.generic_source_generation = state.generic_source_generation.saturating_add(1);
        }
        let generation = state.generic_source_generation.max(1);
        state.generic_source_token = Some(token);
        let manual_sync = !(capabilities.play_pause && capabilities.seekable);
        let facts = SourceFacts {
            generation,
            ..probe.facts.clone()
        };
        let descriptor =
            GenericSourceDescriptor::new(&room, &facts, capabilities, manual_sync).ok()?;
        state.generic_media.source = Some(descriptor.clone());
        state.generic_media.website =
            Some(crate::providers::generic_source::website_support(&probe));
        {
            let mut authority = state
                .provider_room
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            authority.generic_source = Some(descriptor.clone());
        }
        Some(descriptor)
    }

    /// Guest: the host's descriptor arrived over the authenticated room channel.
    pub fn receive_generic_source(&self, descriptor: GenericSourceDescriptor) -> AppSnapshot {
        let mut state = self.lock();
        if state.provider.mode != "GENERIC_LINK" {
            return snapshot_from_state(&state);
        }
        let mut lifecycle = state.generic_guest.clone();
        lifecycle.bind_room(&descriptor.room_id);
        if lifecycle.offer(&descriptor).is_ok() {
            state.generic_guest = lifecycle;
            state.generic_media.source = Some(descriptor);
        }
        snapshot_from_state(&state)
    }

    /// Guest: explicit approval to open the host's page — and nothing happens
    /// on the guest's own browser before this call.
    ///
    /// `Shared` opens the address the host was able to share (a public page with
    /// no query, fragment, credentials or opaque segment). `Local` covers a page
    /// the guest opened itself: the guest's own address stays on this device and
    /// is never part of a descriptor, a snapshot or a room message.
    pub fn approve_generic_source(&self, generation: u64, intent: OpenIntent) -> AppSnapshot {
        let (host, lifecycle) = {
            let state = self.lock();
            (
                state.generic_media.source.clone(),
                state.generic_guest.clone(),
            )
        };
        let Some(host) = host else {
            return self.record_generic_guest_reason(Some(GenericSourceError::NotConfirmable));
        };
        let mut approved = lifecycle;
        approved.bind_room(&host.room_id);
        if generation != approved.generation {
            return self.record_generic_guest_reason(Some(GenericSourceError::StaleGeneration));
        }
        if let Err(error) = approved.approve_open(&host, intent) {
            return self.record_generic_guest_reason(Some(error));
        }
        // The approval is validated on a copy; opening the page runs without the
        // lock, and the approval commits only once the page actually opened.
        if intent == OpenIntent::Shared {
            if let Some(address) = host.destination.shareable_address() {
                if let Err(error) = self.open_shared_guest_page(address) {
                    return self.record_generic_guest_reason(Some(error));
                }
            }
        }
        {
            let mut state = self.lock();
            if state.generic_guest.generation != generation {
                state.generic_guest.reason = Some(GenericSourceError::StaleGeneration);
                return snapshot_from_state(&state);
            }
            state.generic_guest = approved;
        }
        self.observe_guest_generic_source();
        self.snapshot()
    }

    /// Record why the guest's side of the negotiation stopped, without touching
    /// anything else about it.
    fn record_generic_guest_reason(&self, reason: Option<GenericSourceError>) -> AppSnapshot {
        let mut state = self.lock();
        state.generic_guest.reason = reason;
        snapshot_from_state(&state)
    }

    /// Guest: open a page with an address supplied on this device.
    ///
    /// The address is validated here and driven here. It is never stored and
    /// never leaves the device, which is what makes it safe for a page that
    /// cannot be shared — including one on the guest's own network.
    pub fn open_generic_source_locally(&self, url: &str) -> AppSnapshot {
        let destination = match SafeDestination::parse(url) {
            Ok(destination) => destination,
            Err(error) => return self.record_generic_guest_reason(Some(error)),
        };
        // A page on this device may live on a private network or on loopback;
        // that is exactly why the address is supplied here instead of shared.
        let address = destination.shareable_address().unwrap_or(url);
        if self.open_guest_page(address).is_err() {
            return self.record_generic_guest_reason(Some(GenericSourceError::PageNotOpened));
        }
        {
            let mut state = self.lock();
            let host = state.generic_media.source.clone();
            if let Some(host) = host.as_ref() {
                let mut lifecycle = state.generic_guest.clone();
                if lifecycle.phase == GenericSourcePhase::Offered
                    && lifecycle.approve_open(host, OpenIntent::Local).is_ok()
                {
                    state.generic_guest = lifecycle;
                }
            }
        }
        self.observe_guest_generic_source();
        self.snapshot()
    }

    /// Navigate the guest's own managed browser. Consent is the call that got
    /// here; the address was validated before it arrived.
    fn open_guest_page(&self, url: &str) -> Result<(), String> {
        self.with_generic_page(|page| page.navigate(url).map(|_| ()))
    }

    /// Open an address suggested by the host. A literal public host is not
    /// enough: every resolved address must be public, and an unresolvable or
    /// non-public destination is refused without navigating anywhere.
    fn open_shared_guest_page(&self, url: &str) -> Result<(), GenericSourceError> {
        let browser_ready = {
            let mut state = self.lock();
            state
                .chrome_session
                .as_mut()
                .is_some_and(|session| session.is_alive())
        };
        if !browser_ready {
            return Err(GenericSourceError::PageNotOpened);
        }
        crate::providers::destination::verify_remote_url(url)?;
        self.open_guest_page(url)
            .map_err(|_| GenericSourceError::PageNotOpened)
    }

    /// Guest: answer the metadata-match prompt. A known mismatch is refused by
    /// the lifecycle, not merely hidden in the UI.
    pub fn confirm_generic_source(&self, generation: u64) -> AppSnapshot {
        {
            let mut state = self.lock();
            let mut lifecycle = state.generic_guest.clone();
            if lifecycle.generation != generation {
                lifecycle.reason = Some(GenericSourceError::StaleGeneration);
            } else if let Err(error) = lifecycle.confirm_metadata() {
                lifecycle.reason = Some(error);
            }
            state.generic_guest = lifecycle;
        }
        self.snapshot()
    }

    /// Re-measure the guest's own page against the host's descriptor.
    fn observe_guest_generic_source(&self) -> Option<Negotiation> {
        let (host, token, approved) = {
            let state = self.lock();
            (
                state.generic_media.source.clone(),
                state.generic_media.selected.clone(),
                state.generic_guest.opened_by_guest,
            )
        };
        let host = host?;
        if !approved {
            return None;
        }
        let probe =
            self.probe_generic_source(token.as_deref().unwrap_or_default(), host.generation)?;
        let capabilities = token
            .as_deref()
            .and_then(|token| self.probe_generic_capabilities(token))
            .unwrap_or_default();
        let observation = GuestObservation {
            destination: SafeDestination::parse(&probe.facts.url).ok(),
            fingerprint: probe.facts.fingerprint(),
            title: probe.facts.title.clone(),
            duration_ms: probe.facts.duration_ms,
            live: probe.facts.live,
            player: Some(capabilities),
        };
        let mut state = self.lock();
        let mut lifecycle = state.generic_guest.clone();
        let result = lifecycle.observe(&host, &observation).ok();
        state.generic_guest = lifecycle;
        state.generic_media.website = Some(website_support(&probe));
        result
    }

    /// Notice that the guest's own element changed under us, so the next
    /// command cannot land on replacement media.
    fn guest_source_changed(&self) {
        let mut state = self.lock();
        if state.generic_guest.phase == GenericSourcePhase::Idle {
            return;
        }
        let mut lifecycle = state.generic_guest.clone();
        lifecycle.guest_media_changed();
        state.generic_guest = lifecycle;
    }

    fn probe_generic_source(&self, token: &str, generation: u64) -> Option<SourceProbe> {
        let response = self
            .with_generic_page(|page| {
                let command = crate::providers::generic::GenericProviderAdapter
                    .source_facts(page.next_command_id(), token);
                page.execute(&command)
            })
            .ok()?;
        SourceProbe::from_wire(&response["result"]["value"], generation)
    }

    fn probe_generic_capabilities(&self, token: &str) -> Option<MediaCapabilities> {
        self.probe_generic_capabilities_from(token, None)
    }

    fn probe_generic_capabilities_from(
        &self,
        token: &str,
        expected: Option<&ProviderActionOrigin>,
    ) -> Option<MediaCapabilities> {
        let response = self
            .with_generic_page_from(expected, |page| {
                let command = crate::providers::sync::generic_capability_command(
                    page.next_command_id(),
                    token,
                );
                page.execute(&command)
            })
            .ok()?;
        MediaCapabilities::from_wire(&response["result"]["value"])
    }

    /// Run CDP against the current provider page without holding the runtime
    /// lock across the round-trip, and put the session back unless teardown
    /// closed or replaced the browser while the probe was in flight (MP-08).
    fn with_generic_page<T>(
        &self,
        work: impl FnOnce(
            &mut crate::providers::chrome::CdpPageSession,
        ) -> Result<T, crate::providers::chrome::ManagedChromeError>,
    ) -> Result<T, String> {
        self.with_generic_page_from(None, work)
    }

    fn with_generic_page_from<T>(
        &self,
        expected: Option<&ProviderActionOrigin>,
        work: impl FnOnce(
            &mut crate::providers::chrome::CdpPageSession,
        ) -> Result<T, crate::providers::chrome::ManagedChromeError>,
    ) -> Result<T, String> {
        let (mut session, origin) = {
            let mut state = self.lock();
            if state.youtube.return_to_embed.is_some() || state.youtube.handoff {
                return Err("Wait for the current player return.".into());
            }
            if expected.is_some_and(|origin| !origin.owns(&state)) {
                return Err("The browser source changed.".into());
            }
            let origin = ProviderActionOrigin::capture(&state);
            (
                state
                    .chrome_session
                    .take()
                    .ok_or("the managed browser is not open")?,
                origin,
            )
        };
        let result = if session.is_alive() {
            session
                .legacy_page()
                .map_err(|error| error.to_string())
                .and_then(|mut page| work(&mut page).map_err(|error| error.to_string()))
        } else {
            Err("the managed browser is not running".to_string())
        };
        let mut stale = Some(session);
        let current = {
            let mut state = self.lock();
            if chrome_session_may_be_reinserted(&state, origin.browser_generation) {
                state.chrome_session = stale.take();
            }
            origin.owns(&state)
        };
        drop(stale);
        if current {
            result
        } else {
            Err("The browser source changed.".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{
        content::parse_content,
        selection::{ContentEvidence, ContentLoadingState, GuestSelection, SelectionAck},
    };
    fn host() -> AppRuntime {
        let runtime = AppRuntime::new();
        let credentials = RoomCredentials::generate();
        {
            let mut state = runtime.lock();
            state.credentials = Some(credentials.clone());
            state.provider.mode = "PROVIDER_SYNC".into();
            state.provider.provider_id = Some("youtube".into());
            state.provider.readiness = crate::providers::sync::ProviderReadiness::PlaybackReady;
            state
                .provider_room
                .lock()
                .unwrap()
                .publish(
                    &credentials.room_id,
                    &parse_content("youtube", "https://www.youtube.com/watch?v=abcdefghijk")
                        .unwrap(),
                    ContentEvidence {
                        title: "Fixture".into(),
                        duration_ms: 90000,
                        player_content_id: Some("abcdefghijk".into()),
                    },
                )
                .unwrap();
        }
        runtime
    }
    fn begin(runtime: &AppRuntime, action: Action) -> Operation {
        let id = Uuid::now_v7().to_string();
        let event = match action {
            Action::Play => QuicServerEvent::PlayCommit {
                operation_id: id.clone(),
                target_position_ms: 1000,
                execute_at_host_mono_us: 0,
                presentation_epoch: 0,
            },
            Action::Pause => QuicServerEvent::PauseCommit {
                operation_id: id.clone(),
                target_position_ms: 1000,
                execute_at_host_mono_us: 0,
            },
            Action::Seek => QuicServerEvent::SeekCommit {
                operation_id: id.clone(),
                target_position_ms: 1000,
                execute_at_host_mono_us: 0,
                resume_after_seek: false,
            },
        };
        let mut state = runtime.lock();
        AppRuntime::begin_provider_operation(&mut state, &event);
        state.provider_verifying = Some(id);
        state.room_state = RoomState::Playing;
        sync_room_snapshot(&mut state);
        let op = state
            .provider_room
            .lock()
            .unwrap()
            .descriptor
            .playback
            .clone()
            .unwrap();
        op
    }
    fn report(op: &Operation, outcome: Outcome) -> Report {
        Report {
            context: op.context.clone(),
            operation_id: op.operation_id.clone(),
            action: op.action,
            outcome,
            position_ms: 1000,
        }
    }
    fn acknowledge(runtime: &AppRuntime, op: &Operation, outcome: Outcome) {
        let mut state = runtime.lock();
        let mut room = state.provider_room.lock().unwrap();
        let selection = room.descriptor.selection.clone().unwrap();
        let mut ack = SelectionAck::for_selection(
            &selection,
            1,
            ContentLoadingState::PlaybackReady,
            Some(selection.evidence.clone()),
        );
        ack.playback = Some(report(op, outcome));
        room.acknowledge(ack).unwrap();
        drop(room);
        state.local_participant.media_ready = true;
    }
    #[test]
    fn room_never_claims_playing_until_both_players_observe_success() {
        let runtime = host();
        let op = begin(&runtime, Action::Play);
        assert_eq!(runtime.snapshot().room.state, "READYCHECK");
        runtime
            .lock()
            .provider_room
            .lock()
            .unwrap()
            .descriptor
            .playback
            .as_mut()
            .unwrap()
            .record(report(&op, Outcome::Applied), true, false);
        runtime.settle_provider_playback();
        assert_ne!(runtime.snapshot().room.state, "PLAYING");
        acknowledge(&runtime, &op, Outcome::Applied);
        runtime.settle_provider_playback();
        assert_eq!(runtime.snapshot().room.state, "PLAYING");
        let seq = runtime
            .lock()
            .provider_room
            .lock()
            .unwrap()
            .playback_sequence;
        runtime.host_play();
        assert_eq!(
            runtime
                .lock()
                .provider_room
                .lock()
                .unwrap()
                .playback_sequence,
            seq
        );
    }
    /// M5B: manual sync is the labeled limited mode. It must stop every
    /// automated provider command while leaving the room's own position
    /// reporting intact, and it must be host-only.
    #[test]
    fn manual_sync_never_commands_the_provider_player() {
        let runtime = host();
        acknowledge(&runtime, &begin(&runtime, Action::Play), Outcome::Applied);
        runtime.settle_provider_playback();

        let seq_before = runtime
            .lock()
            .provider_room
            .lock()
            .unwrap()
            .playback_sequence;

        let snapshot = runtime.set_provider_manual_sync(true).unwrap();
        assert!(snapshot.provider.manual_sync);
        assert!(snapshot.provider.state.contains("MANUAL SYNC"));

        // Drift would normally emit a correction command; manual sync refuses.
        let decision = {
            let mut state = runtime.lock();
            let position = state.sync.position_ms + 4_000;
            AppRuntime::provider_drift_decision(&mut state, position, runtime.host_time_us())
        };
        assert!(decision.is_none());
        assert_eq!(
            runtime
                .lock()
                .provider_room
                .lock()
                .unwrap()
                .playback_sequence,
            seq_before
        );

        // Leaving the mode restores normal control.
        let snapshot = runtime.set_provider_manual_sync(false).unwrap();
        assert!(!snapshot.provider.manual_sync);
    }

    /// MP-097: the half above cannot prove suppression or restoration because
    /// it never attaches a playback session — `provider_drift_decision` then
    /// returns `None` at the route guard for *every* drift, manual or not.
    /// This drives the real coordinator with a live attached provider session
    /// on a guest that learned the host's flag from the room payload, and
    /// checks that a suppressed correction becomes a delivered command that
    /// settles through the contract once manual mode ends.
    #[test]
    fn manual_mode_gates_a_live_guest_session_and_exiting_it_restores_correction() {
        use crate::playback::contract::{CommandOutcome, PlaybackEventKind};
        use crate::playback::runtime::PlaybackRoute;
        use crate::sync::policy::SyncAction;
        use std::sync::{Arc, Mutex};

        let host = host();
        let host_descriptor = host.lock().provider_room.lock().unwrap().descriptor.clone();
        // The room payload crosses the wire as bytes; the guest must accept
        // exactly the versioned descriptor the host published.
        let wire = serde_json::to_vec(&host_descriptor).unwrap();
        let received: crate::providers::selection::ProviderRoomDescriptor =
            serde_json::from_slice(&wire).unwrap();
        assert_eq!(received.manual_sync, host_descriptor.manual_sync);

        let guest = AppRuntime::new();
        {
            let mut state = guest.lock();
            state.local_participant.role = "Guest".into();
            state.credentials = Some(host.lock().credentials.clone().expect("host credentials"));
        }
        assert!(guest.receive_provider_descriptor(received).unwrap());
        let selection = guest
            .lock()
            .guest_provider
            .selection()
            .cloned()
            .expect("the guest learned the room's selection");
        {
            let mut state = guest.lock();
            state.invite = Some(crate::room::MoviePartyInvite {
                v: 1,
                protocol_major: crate::protocol::ENVELOPE_V_MAJOR,
                protocol_minor: crate::protocol::ENVELOPE_V_MINOR,
                room_id: selection.room_id.clone(),
                join_secret: "test-join-secret".into(),
                host_device_id: "host-device".into(),
                host_ip: "127.0.0.1".into(),
                host_port: 1,
                server_certificate_fingerprint: "fingerprint".into(),
                expires_at_ms: i64::MAX,
            });
        }

        // The host marks the room manual before the guest reaches playing.
        host.set_provider_manual_sync(true).unwrap();
        let mut seq = 10u64;
        let mut apply_manual = |manual_sync: bool| {
            let event = QuicServerEvent::ProviderSelection {
                selection: selection.clone(),
                manual_sync,
            };
            let envelope = EventEnvelope {
                v_major: crate::protocol::ENVELOPE_V_MAJOR,
                v_minor: crate::protocol::ENVELOPE_V_MINOR,
                room_id: selection.room_id.clone(),
                seq,
                sender: "host-device".into(),
                sent_mono_us: 0,
                event: event.clone(),
            };
            seq += 1;
            AppRuntime::apply_peer_event(&guest.inner, &envelope, event);
        };
        apply_manual(
            host.lock()
                .provider_room
                .lock()
                .unwrap()
                .descriptor
                .manual_sync,
        );
        assert!(guest.lock().provider.manual_sync);

        // Establish the playing session the coordinator's ready-check
        // transition produces, then attach the live provider transport on the
        // real playback contract.
        {
            let mut state = guest.lock();
            state.room_state = RoomState::Playing;
            state.sync.strict_sync_paused = false;
            state.sync.position_ms = 40_000;
            state.clock_calibrated = true;
        }
        let delivered = Arc::new(Mutex::new(Vec::new()));
        {
            let sink = delivered.clone();
            guest
                .lock()
                .playback
                .install_remote(PlaybackRoute::YoutubeEmbed, move |envelope| {
                    sink.lock()
                        .unwrap()
                        .push((envelope.id, envelope.command.clone()));
                    CommandOutcome::Accepted
                });
        }
        assert_eq!(
            guest.lock().playback.route(),
            Some(PlaybackRoute::YoutubeEmbed)
        );

        // 4 s ahead of the canonical position: a resync-sized drift.
        let drift_position = 44_000u64;
        let during_manual = {
            let mut state = guest.lock();
            AppRuntime::provider_drift_decision(&mut state, drift_position, guest.host_time_us())
        };
        assert!(
            during_manual.is_none(),
            "manual mode must suppress a correction the session would otherwise issue"
        );
        assert!(delivered.lock().unwrap().is_empty());
        assert_eq!(guest.lock().playback.pending_len(), 0);

        // Leaving the mode permits the same legitimate correction.
        host.set_provider_manual_sync(false).unwrap();
        apply_manual(
            host.lock()
                .provider_room
                .lock()
                .unwrap()
                .descriptor
                .manual_sync,
        );
        assert!(!guest.lock().provider.manual_sync);

        let decision = {
            let mut state = guest.lock();
            AppRuntime::provider_drift_decision(&mut state, drift_position, guest.host_time_us())
                .expect("an attached session with drift must decide")
        };
        assert_eq!(
            decision.action,
            SyncAction::Seek {
                position_ms: 40_000
            }
        );
        {
            let mut state = guest.lock();
            AppRuntime::dispatch_provider_correction(&mut state.playback, decision);
        }
        let sent = delivered.lock().unwrap().clone();
        assert_eq!(sent.len(), 1, "exactly one correction command is delivered");
        assert_eq!(
            sent[0].1,
            crate::playback::contract::PlaybackCommand::Seek {
                position_ms: 40_000
            }
        );
        let command = sent[0].0;
        assert_eq!(guest.lock().playback.pending_len(), 1);

        // The transport's real result settles the canonical command.
        assert!(guest
            .lock()
            .playback
            .finish(command, CommandOutcome::Applied));
        assert_eq!(guest.lock().playback.pending_len(), 0);
        assert!(guest
            .lock()
            .playback
            .recorded_events()
            .iter()
            .any(|event| event.kind
                == PlaybackEventKind::CommandFinished {
                    command,
                    outcome: CommandOutcome::Applied,
                }));
    }

    #[test]
    fn manual_sync_is_host_only() {
        let runtime = host();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".to_string();
        }
        assert!(runtime.set_provider_manual_sync(true).is_err());
    }

    #[test]
    fn failed_seek_and_operation_timeout_pause_without_success() {
        for timeout in [false, true] {
            let runtime = host();
            let op = begin(&runtime, Action::Seek);
            if timeout {
                runtime
                    .lock()
                    .provider_room
                    .lock()
                    .unwrap()
                    .playback_started = Some(Instant::now() - Duration::from_secs(16));
            } else {
                acknowledge(&runtime, &op, Outcome::Rejected);
            }
            runtime.settle_provider_playback();
            assert_eq!(runtime.snapshot().room.state, "BUFFERING");
            assert!(runtime.snapshot().sync.strict_sync_paused);
            assert!(runtime.snapshot().error.is_some());
        }
    }
    #[test]
    fn prepare_timeout_cancels_pending_start_without_waiting_for_a_commit() {
        let runtime = host();
        {
            let mut state = runtime.lock();
            state.pending_operation_id = Some(Uuid::now_v7().to_string());
            state.pending_operation_kind = Some("PLAY".into());
            state.provider_prepare_started = Some(Instant::now() - Duration::from_secs(16));
        }
        runtime.settle_provider_playback();
        assert!(runtime.lock().pending_operation_id.is_none());
        assert_eq!(runtime.snapshot().room.state, "BUFFERING");
        assert!(runtime.snapshot().error.unwrap().contains("timed out"));
    }
    #[test]
    fn late_browser_dispatch_cannot_claim_a_synchronized_start() {
        let deadline = Instant::now();
        assert!(play_deadline_valid(
            Some(deadline),
            deadline + Duration::from_millis(200)
        ));
        assert!(!play_deadline_valid(
            Some(deadline),
            deadline + Duration::from_millis(501)
        ));
        assert!(!play_deadline_valid(None, deadline));
    }
    #[test]
    fn observed_provider_position_updates_snapshot_and_clock_divergence_pauses() {
        let runtime = host();
        let mut t = tab(&runtime, true, false);
        t.player.as_mut().unwrap().position_ms = 12000;
        t.player.as_mut().unwrap().paused = false;
        {
            let mut state = runtime.lock();
            state.room_state = RoomState::Playing;
            state.committed_playback = Some(ScheduledPlayback {
                operation_id: Uuid::now_v7(),
                target_position_ms: 0,
                execute_at_host_mono_us: monotonic_us(),
            });
        }
        assert!(!runtime.observe_provider_health(&[t]));
        let snapshot = runtime.snapshot();
        assert_eq!(snapshot.player.position_ms, 12000);
        assert_eq!(snapshot.player.duration_ms, Some(90000));
        assert_eq!(snapshot.room.state, "BUFFERING");
        assert!(snapshot.sync.strict_sync_paused);
    }
    #[test]
    fn same_selection_is_idempotent_new_selection_retracts_operation() {
        let runtime = host();
        let op = begin(&runtime, Action::Play);
        let selection = AppRuntime::selected_provider(&runtime.lock()).unwrap();
        {
            let state = runtime.lock();
            let mut room = state.provider_room.lock().unwrap();
            let identity = parse_content("youtube", &selection.canonical_url).unwrap();
            room.publish(&selection.room_id, &identity, selection.evidence.clone())
                .unwrap();
            assert_eq!(
                room.descriptor.playback.as_ref().unwrap().operation_id,
                op.operation_id
            );
            let identity =
                parse_content("youtube", "https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap();
            room.publish(
                &selection.room_id,
                &identity,
                ContentEvidence {
                    title: "Other".into(),
                    duration_ms: 90000,
                    player_content_id: Some("dQw4w9WgXcQ".into()),
                },
            )
            .unwrap();
            assert!(room.descriptor.playback.is_none());
            let mut stale = SelectionAck::for_selection(
                &selection,
                2,
                ContentLoadingState::PlaybackReady,
                Some(selection.evidence.clone()),
            );
            stale.playback = Some(report(&op, Outcome::Applied));
            assert!(room.acknowledge(stale).is_err());
        }
        runtime.apply_provider_decision(Operation {
            phase: Phase::Applied,
            ..op
        });
        assert_ne!(runtime.snapshot().room.state, "PLAYING");
    }
    #[test]
    fn late_join_or_reconnect_cannot_reuse_an_old_applied_result() {
        let host = host();
        let mut op = begin(&host, Action::Play);
        op.host = Some(report(&op, Outcome::Applied));
        op.guest = Some(report(&op, Outcome::Applied));
        op.phase = Phase::Applied;
        let guest = AppRuntime::new();
        let descriptor = host.lock().provider_room.lock().unwrap().descriptor.clone();
        {
            let mut state = guest.lock();
            state.credentials = host.lock().credentials.clone();
            state.local_participant.role = "Guest".into();
            state.room_state = RoomState::Lobby;
        }
        guest
            .receive_provider_descriptor(descriptor.clone())
            .unwrap();
        guest.apply_provider_decision(op.clone());
        assert_ne!(guest.snapshot().room.state, "PLAYING");
        {
            let mut state = guest.lock();
            let evidence = state.guest_provider.selection().unwrap().evidence.clone();
            state
                .guest_provider
                .observe(ContentLoadingState::PlaybackReady, Some(evidence))
                .unwrap();
            state.guest_provider.playback_report = op.guest.clone();
        }
        guest.apply_provider_decision(op.clone());
        assert_eq!(guest.snapshot().room.state, "PLAYING");
        {
            let mut state = guest.lock();
            state.guest_provider = GuestSelection::default();
            state.provider_decision_sequence = 0;
            state.room_state = RoomState::Reconnecting;
        }
        guest.receive_provider_descriptor(descriptor).unwrap();
        guest.apply_provider_decision(op);
        assert_ne!(guest.snapshot().room.state, "PLAYING");
    }
    fn tab(
        runtime: &AppRuntime,
        ready: bool,
        ended: bool,
    ) -> crate::providers::content::ContentTab {
        let selection = AppRuntime::selected_provider(&runtime.lock()).unwrap();
        crate::providers::content::ContentTab {
            selection_key: "fixture".into(),
            target_id: "fixture".into(),
            title: selection.title.clone(),
            identity: Some(parse_content("youtube", &selection.canonical_url).unwrap()),
            thumbnail_url: None,
            document_id: "fixture".into(),
            media_epoch: None,
            focused: true,
            visible: true,
            playback_ready: ready,
            evidence: Some(selection.evidence),
            issue: None,
            player: Some(Observation {
                position_ms: 1000,
                duration_ms: 90000,
                buffer_ms: if ready { 10000 } else { 0 },
                ready_state: if ready { 4 } else { 2 },
                paused: !ready,
                ended,
                seeking: false,
            }),
        }
    }
    #[test]
    fn buffering_cancels_pending_start_and_eof_is_not_recoverable_buffering() {
        let runtime = host();
        begin(&runtime, Action::Play);
        runtime.lock().pending_operation_id = Some("pending".into());
        let (room_generation, playback_epoch) = {
            let state = runtime.lock();
            (state.session_generation, state.playback_intent_epoch)
        };
        assert!(!runtime.observe_provider_health(&[tab(&runtime, false, false)]));
        assert_eq!(runtime.snapshot().room.state, "BUFFERING");
        assert!(runtime.lock().pending_operation_id.is_none());
        {
            let state = runtime.lock();
            assert_eq!(
                state.session_generation, room_generation,
                "the room and call keep ownership"
            );
            assert_ne!(
                state.playback_intent_epoch, playback_epoch,
                "stale playback loses ownership"
            );
        }
        assert!(!runtime.observe_provider_health(&[tab(&runtime, true, true)]));
        assert_eq!(runtime.snapshot().room.state, "ENDED");
        assert!(!runtime.snapshot().sync.strict_sync_paused);
        runtime.host_play();
        assert_eq!(runtime.snapshot().room.state, "ENDED");
    }
    #[test]
    fn gesture_recovery_requires_observed_user_playback_not_focus_success() {
        let runtime = host();
        let op = begin(&runtime, Action::Play);
        runtime
            .lock()
            .provider_room
            .lock()
            .unwrap()
            .descriptor
            .playback
            .as_mut()
            .unwrap()
            .host = Some(report(&op, Outcome::GestureRequired));
        runtime.lock().provider_gesture_required = true;
        let mut t = tab(&runtime, true, false);
        t.player.as_mut().unwrap().paused = true;
        assert!(!runtime.observe_provider_health(&[t.clone()]));
        assert!(!AppRuntime::local_media_genuinely_ready(&runtime.lock()));
        assert!(runtime.focus_provider_playback().is_err());
        assert!(runtime.lock().provider_gesture_required);
        t.player.as_mut().unwrap().paused = false;
        assert!(runtime.observe_provider_health(&[t]));
        assert!(!runtime.lock().provider_gesture_required);
        assert!(runtime.snapshot().sync.strict_sync_paused);
    }
}
