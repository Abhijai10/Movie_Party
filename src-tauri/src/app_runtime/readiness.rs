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
) -> bool {
    transfer.media_id == media.media_id
        && transfer.bytes_total == media.file_size
        && transfer.bytes_total > 0
        && transfer.bytes_available == transfer.bytes_total
        && player.presentation.mode
            == crate::media::player::presentation::PlayerPresentationMode::EmbeddedNative
        && matches!(player.state.as_str(), "READY" | "PAUSED" | "PLAYING")
        && player.error_message.is_none()
        && player.duration_ms.is_some_and(|duration| {
            let remaining = duration.saturating_sub(player.position_ms);
            remaining > 0 && headroom_ms > 0 && headroom_ms.saturating_add(100) >= remaining
        })
}

impl AppRuntime {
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
                        complete_sparse_tail(media, transfer, &s.player_snapshot, headroom_ms)
                    });
            return observed;
        }
        if s.direct_video.is_some() {
            return ParticipantReadiness::ready(0);
        }
        ParticipantReadiness::ready(s.local_participant.buffer_ahead_ms)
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
                    s.error=Some("Host did not confirm readiness. Check your connection and try Ready again.".into());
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

    pub(super) fn roster_evidence(s: &AppRuntimeState) -> (Vec<String>, ParticipantReadiness) {
        let source = Self::ballot_source(s);
        let mut blockers = vec![];
        let mut measured = None;
        let mut any = false;
        for m in s.peers.iter().filter(|p| p.connected) {
            any = true;
            let b = s.ballots.get(&m.id).map(|(_, b)| b);
            let current = b.map_or(s.member_control.is_none(), |b| {
                Some(&b.source) == source.as_ref() && b.ready
            });
            let adapter_only =
                b.is_some_and(|b| b.adapter_ready && (b.buffer_ms.is_none() || b.complete_tail));
            if !m.media_ready
                || !current
                || (!adapter_only && m.buffer_ahead_ms < READY_MINIMUM_BUFFER_MS)
            {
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
            if !ready {
                Self::cancel_pending_play(&mut s);
                sync_room_snapshot(&mut s);
                let out = snapshot_from_state(&s);
                drop(s);
                self.inner.emit(out);
                return;
            }
            if s.play_votes.0 != op {
                s.play_votes = (op.to_string(), Default::default());
            }
            s.play_votes.1.insert(sender.to_owned());
            let unanimous = s
                .peers
                .iter()
                .filter(|p| p.connected)
                .all(|p| s.play_votes.1.contains(&p.id));
            unanimous
        };
        if unanimous {
            self.on_guest_play_ready(op, true, pos);
        }
    }
    pub(super) fn cancel_pending_play(s: &mut AppRuntimeState) {
        if s.pending_operation_kind.as_deref() != Some("PLAY") {
            return;
        }
        s.play_votes = Default::default();
        s.pending_operation_id = None;
        s.pending_operation_kind = None;
        s.commit_scheduled_for = None;
        let mut c = s.sync_coordinator.lock().unwrap_or_else(|e| e.into_inner());
        c.retract_readiness();
        s.room_state = c.room_state;
    }
}

#[cfg(test)]
mod sparse_tail_tests {
    use super::*;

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
        assert!(complete_sparse_tail(&media, &transfer, &player, 3_000));
        assert!(!complete_sparse_tail(&media, &transfer, &player, 0));
        assert!(!complete_sparse_tail(&media, &transfer, &player, 2_000));
        transfer.bytes_available = 99;
        assert!(!complete_sparse_tail(&media, &transfer, &player, 3_000));
        transfer.bytes_available = 100;
        transfer.media_id = "other".into();
        assert!(!complete_sparse_tail(&media, &transfer, &player, 3_000));
        transfer.media_id = media.media_id.clone();
        player.presentation = PlayerPresentationStatus::native_render_host_required();
        assert!(!complete_sparse_tail(&media, &transfer, &player, 3_000));
        player.presentation = PlayerPresentationStatus::embedded_native("fixture");
        for state in ["BUFFERING", "ERROR", "SEEKING", "COMPLETED"] {
            player.state = state.into();
            assert!(!complete_sparse_tail(&media, &transfer, &player, 3_000));
        }
        player.state = "PAUSED".into();
        player.duration_ms = None;
        assert!(!complete_sparse_tail(&media, &transfer, &player, 3_000));
        player.duration_ms = Some(3_000);
        player.position_ms = 3_000;
        assert!(!complete_sparse_tail(&media, &transfer, &player, 3_000));
    }
}
