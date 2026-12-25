//! Room-wide rendition switching (M20B follow-up).
//!
//! M20B could switch a rendition only while the host was alone. The host and
//! every guest now run one two-phase transaction instead:
//!
//! 1. **Prepare** — the host offers the prepared rendition *by media id*
//!    while the original keeps serving and playing, announces it to the seated
//!    guests, and each guest fetches that exact rendition and reads its first
//!    chunk before acknowledging. Seeing the same media id on both sides is
//!    the proof they are talking about the same encoded file.
//! 2. **Commit** — only when every seated guest acknowledged does the host
//!    move the served file and reopen its player at the captured playhead;
//!    guests follow with the host's position and play state.
//!
//! A refusal, a guest that never answers, or the deadline aborts the switch.
//! Nothing was torn down during prepare, so the original session is still
//! running — an abort is a no-op for every participant's player.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::guest_media_tx::{GuestMediaClaim, RoomSource};
use super::{
    sync_room_snapshot, AppRuntime, AppRuntimeState, QuicServerEvent, RenditionCommitRecord,
    TRANSFER_HOST_UNAVAILABLE,
};
use crate::media::manifest::MediaManifest;
use crate::network::quic::{self, PreparedRenditionMedia};
use crate::playback::rendition::{
    verify_guest_rendition, AppliedRenditionSwitch, GuestSwitchCheck, RenditionAnnouncement,
    RenditionReply, RenditionVerdict, SwitchCoordinator, FAILURE_GUEST_OPEN_FAILED,
    FAILURE_PREPARE_REJECTED, FAILURE_PREPARE_TIMEOUT, FAILURE_RECONCILE_FAILED,
    FAILURE_STALE_SWITCH, FAILURE_WRONG_RENDITION, MAX_APPLIED_RENDITION_SWITCHES,
    RENDITION_CANCELLED,
};
use crate::sync::consensus::ParticipantReadiness;

const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// M25A: how hard the host tries to deliver a commit to a seat that has not
/// acknowledged it. Four attempts 1.5 s apart covers a transient stall without
/// letting a dead seat hold the room in a retry loop.
const RENDITION_COMMIT_RETRIES: usize = 4;
const RENDITION_COMMIT_RETRY_MS: u64 = 1_500;

impl AppRuntime {
    /// M20B: offer the prepared rendition to the room and decide.
    ///
    /// Returns `Ok(())` only when every seated guest proved it can read this
    /// rendition (or nobody is seated, which is the M20B solo case). An abort
    /// leaves the served file, the host player and every guest player on the
    /// original.
    #[cfg(test)]
    pub(super) fn prepare_room_rendition(
        &self,
        announcement: RenditionAnnouncement,
        rendition_manifest: &MediaManifest,
        rendition_path: &str,
        guests: Vec<String>,
        timeout_ms: u64,
    ) -> Result<(), String> {
        self.prepare_room_rendition_cancellable(
            announcement,
            rendition_manifest,
            rendition_path,
            guests,
            timeout_ms,
            None,
        )
    }

    pub(super) fn prepare_room_rendition_cancellable(
        &self,
        announcement: RenditionAnnouncement,
        rendition_manifest: &MediaManifest,
        rendition_path: &str,
        guests: Vec<String>,
        timeout_ms: u64,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<(), String> {
        if cancel.is_some_and(|token| token.load(std::sync::atomic::Ordering::Acquire)) {
            return Err(format!(
                "{FAILURE_PREPARE_REJECTED} Sharing was revoked or the rendition was cancelled."
            ));
        }
        if guests.is_empty() {
            return Ok(());
        }
        let (room_generation, source_media_id) = {
            let state = self.lock();
            (
                state.session_generation,
                state.media.as_ref().map(|media| media.media_id.clone()),
            )
        };
        let switch = Arc::new(std::sync::Mutex::new(Some(SwitchCoordinator::new(
            announcement.clone(),
            guests,
            crate::media::transcode::now_ms(),
            timeout_ms,
        ))));
        {
            let mut state = self.lock();
            if cancel.is_some_and(|token| token.load(std::sync::atomic::Ordering::Acquire))
                || !Self::is_host_role(&state)
                || state.session_generation != room_generation
                || state.session_generation != announcement.room_generation
                || state.rendition_switch.is_some()
                || state.media.as_ref().map(|media| &media.media_id) != source_media_id.as_ref()
            {
                return Err(format!(
                    "{FAILURE_STALE_SWITCH} another room or rendition already owns preparation"
                ));
            }
            if let Some(handle) = state.served_rendition.clone() {
                *handle.lock().unwrap_or_else(|error| error.into_inner()) =
                    Some(PreparedRenditionMedia {
                        media_id: rendition_manifest.media_id.clone(),
                        path: rendition_path.to_string(),
                    });
            }
            state.rendition_offer_id = Some(announcement.switch_id.clone());
            state.rendition_switch = Some(switch.clone());
            Self::send_host_event(
                &mut state,
                QuicServerEvent::RenditionPrepare {
                    announcement: announcement.clone(),
                },
            );
        }
        #[cfg(any(test, debug_assertions))]
        self.quality_test_gate("prepare", cancel);
        let verdict = self.await_rendition_verdict(&switch, &announcement, timeout_ms, cancel);
        // M28A §2: only the switch that still owns the coordinator may clear
        // it. A superseded preparation completing late must never tear down a
        // newer switch or write its verdict into the current room.
        let ownership = {
            let mut state = self.lock();
            let same_switch = state
                .rendition_switch
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &switch));
            if same_switch {
                state.rendition_switch = None;
            }
            if !same_switch || state.session_generation != room_generation {
                Err(format!(
                    "{FAILURE_STALE_SWITCH} the room generation changed while preparing rendition {}",
                    announcement.media_id
                ))
            } else if state.media.as_ref().map(|media| media.media_id.clone()) != source_media_id {
                Err(format!(
                    "{FAILURE_STALE_SWITCH} the source media changed while preparing rendition {}",
                    announcement.media_id
                ))
            } else {
                Ok(())
            }
        };
        ownership?;
        match verdict {
            RenditionVerdict::Commit { .. } => Ok(()),
            RenditionVerdict::Abort { code, reason } => {
                let mut state = self.lock();
                if state.session_generation == room_generation && state.rendition_switch.is_none() {
                    Self::withdraw_rendition_locked(
                        &mut state,
                        announcement.switch_id.as_str(),
                        rendition_manifest.media_id.as_str(),
                        &code,
                    );
                }
                Err(format!("{code} {reason}"))
            }
        }
    }

    /// Drop an offered rendition slot without announcing an abort for a switch
    /// that no longer owns the room (M28A §2).
    #[cfg(test)]
    fn clear_served_rendition(&self, media_id: &str) {
        if let Some(handle) = self.lock().served_rendition.clone() {
            let mut slot = handle.lock().unwrap_or_else(|error| error.into_inner());
            if slot
                .as_ref()
                .is_some_and(|prepared| prepared.media_id == media_id)
            {
                *slot = None;
            }
        }
    }

    /// Wait for the prepare phase to resolve.
    ///
    /// Guest replies land in the shared coordinator from the network thread.
    /// A peer that disconnects is dropped from the roster it is being judged
    /// against, so a dead connection cannot hold the room on the original
    /// file for the whole timeout.
    fn await_rendition_verdict(
        &self,
        switch: &Arc<std::sync::Mutex<Option<SwitchCoordinator>>>,
        announcement: &RenditionAnnouncement,
        timeout_ms: u64,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> RenditionVerdict {
        let started = Instant::now();
        loop {
            if cancel.is_some_and(|token| token.load(std::sync::atomic::Ordering::Acquire)) {
                return RenditionVerdict::Abort {
                    code: FAILURE_PREPARE_REJECTED.into(),
                    reason: "Sharing was revoked or the rendition was cancelled.".into(),
                };
            }
            let present: std::collections::BTreeSet<String> =
                self.connected_guest_ids().into_iter().collect();
            let mut guard = switch.lock().unwrap_or_else(|error| error.into_inner());
            let Some(coordinator) = guard.as_mut() else {
                return RenditionVerdict::Abort {
                    code: FAILURE_PREPARE_REJECTED.to_string(),
                    reason: "the switch was cancelled before it settled".to_string(),
                };
            };
            for absent in coordinator
                .pending()
                .into_iter()
                .filter(|device| !present.contains(device))
            {
                if let Some(verdict) = coordinator.forget(&absent) {
                    return verdict;
                }
            }
            if let Some(verdict) = coordinator.verdict_at(crate::media::transcode::now_ms()) {
                return verdict;
            }
            drop(guard);
            if started.elapsed() >= Duration::from_millis(timeout_ms.saturating_add(100)) {
                // The coordinator's own deadline is authoritative; this is a
                // guard against a wall clock that never reaches it.
                return RenditionVerdict::Abort {
                    code: FAILURE_PREPARE_TIMEOUT.to_string(),
                    reason: format!(
                        "the room did not confirm rendition {} in time; the original kept playing",
                        announcement.media_id
                    ),
                };
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    /// Withdraw the offered rendition. The active file was never changed.
    #[cfg(test)]
    pub(super) fn withdraw_rendition(&self, switch_id: &str, media_id: &str) {
        Self::withdraw_rendition_locked(
            &mut self.lock(),
            switch_id,
            media_id,
            FAILURE_PREPARE_REJECTED,
        );
    }

    pub(super) fn withdraw_rendition_locked(
        state: &mut AppRuntimeState,
        switch_id: &str,
        media_id: &str,
        code: &str,
    ) {
        if state.rendition_offer_id.as_deref() != Some(switch_id) {
            return;
        }
        if state.served_rendition.as_ref().is_some_and(|handle| {
            handle
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_ref()
                .is_some_and(|offer| offer.media_id != media_id)
        }) {
            return;
        }
        state.rendition_offer_id = None;
        if let Some(handle) = state.served_rendition.clone() {
            let mut slot = handle.lock().unwrap_or_else(|error| error.into_inner());
            if slot
                .as_ref()
                .is_some_and(|media| media.media_id == media_id)
            {
                *slot = None;
            }
        }
        if switch_id.is_empty() {
            // Solo room or a host-side failure before an announcement went out.
            return;
        }
        Self::send_host_event(
            state,
            QuicServerEvent::RenditionAbort {
                switch_id: switch_id.to_string(),
                code: code.to_string(),
                reason: if code == RENDITION_CANCELLED {
                    "The host cancelled the quality change; the room kept the current movie."
                } else {
                    "The rendition switch did not settle; the room kept the current movie."
                }
                .to_string(),
            },
        );
        sync_room_snapshot(state);
    }

    pub(super) fn quality_seats(
        state: &AppRuntimeState,
    ) -> std::collections::BTreeMap<String, u64> {
        if let Some(control) = &state.member_control {
            return control.current_seats();
        }
        // Existing deterministic coordinator fixture: synthetic seats only.
        state
            .peers
            .iter()
            .filter(|p| p.connected && !p.role.eq_ignore_ascii_case("host"))
            .map(|p| (p.id.clone(), 0))
            .collect()
    }
    fn connected_guest_ids(&self) -> Vec<String> {
        Self::quality_seats(&self.lock()).into_keys().collect()
    }

    /// Host side: one guest answered the announcement.
    pub(crate) fn record_guest_rendition_reply(&self, reply: RenditionReply) {
        let switch = { self.lock().rendition_switch.clone() };
        let Some(switch) = switch else {
            return;
        };
        let mut guard = switch.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(coordinator) = guard.as_mut() {
            let _ = coordinator.record(reply);
        }
    }

    /// M25A: remember a committed switch and which seats still owe proof.
    ///
    /// Called once the room-wide commit is sent. Every seat that was present
    /// at commit time starts unacknowledged, so a single lost event is
    /// retransmitted instead of silently stranding one device.
    #[cfg(test)]
    pub(super) fn arm_rendition_commit(
        &self,
        switch_id: &str,
        media_id: &str,
        position_ms: u64,
        was_playing: bool,
    ) {
        Self::arm_rendition_commit_locked(
            &mut self.lock(),
            switch_id,
            media_id,
            position_ms,
            was_playing,
        );
    }

    pub(super) fn arm_rendition_commit_locked(
        state: &mut AppRuntimeState,
        switch_id: &str,
        media_id: &str,
        position_ms: u64,
        was_playing: bool,
    ) {
        let seated: Vec<String> = match state.member_control.as_ref() {
            Some(control) => control.seated_members(),
            None => Vec::new(),
        };
        let pending: std::collections::BTreeSet<String> = if seated.is_empty() {
            state
                .peers
                .iter()
                .filter(|participant| participant.role == "GUEST" && participant.connected)
                .map(|participant| participant.id.clone())
                .collect()
        } else {
            seated.into_iter().collect()
        };
        state.rendition_commit = Some(RenditionCommitRecord {
            switch_id: switch_id.to_string(),
            media_id: media_id.to_string(),
            position_ms,
            was_playing,
            resume_requested: was_playing,
            pending,
        });
        // M28A §3: keep the canonical commitment after every ack too, so a
        // reconnecting seat can discover what the room settled on.
        state.last_rendition_commit = state.rendition_commit.clone();
    }

    /// M25A: a seat proved it is playing the committed rendition.
    pub(super) fn record_rendition_commit_ack(
        &self,
        device_id: &str,
        switch_id: &str,
        media_id: &str,
    ) {
        let accepted = {
            let mut state = self.lock();
            let Some(record) = state.rendition_commit.as_mut() else {
                return;
            };
            let matched = record.switch_id == switch_id
                && record.media_id == media_id
                && record.pending.remove(device_id);
            if matched && record.pending.is_empty() {
                state.rendition_commit = None;
            }
            matched
        };
        if accepted {
            self.try_resume_rendition();
        }
    }

    pub(super) fn rendition_has_unverified_connected_seats(state: &AppRuntimeState) -> bool {
        state.rendition_commit.as_ref().is_some_and(|record| {
            record
                .pending
                .iter()
                .any(|id| state.peers.get(id).is_some_and(|peer| peer.connected))
        })
    }

    pub(super) fn try_resume_rendition(&self) {
        let pending_resume = {
            let state = self.lock();
            state.last_rendition_commit.as_ref().and_then(|record| {
                record
                    .resume_requested
                    .then(|| (state.session_generation, record.switch_id.clone()))
            })
        };
        if let Some((generation, switch_id)) = pending_resume {
            self.host_play_after_rendition(Some((generation, &switch_id)));
        }
    }

    /// M28A §3: switch to re-send when `device_id` authenticates again, even
    /// after the bounded retry loop exhausted for a disconnected seat.
    pub(super) fn pending_commit_for_device(&self, device_id: &str) -> Option<String> {
        let state = self.lock();
        state
            .rendition_commit
            .as_ref()
            .filter(|record| record.pending.contains(device_id))
            .map(|record| record.switch_id.clone())
    }

    /// The seats that have not yet acknowledged the named commit.
    fn seats_owing_commit_ack(&self, switch_id: &str) -> Vec<String> {
        let state = self.lock();
        match state.rendition_commit.as_ref() {
            Some(record) if record.switch_id == switch_id => {
                record.pending.iter().cloned().collect()
            }
            _ => Vec::new(),
        }
    }

    /// Re-send the commit to every seat that has not acknowledged it.
    ///
    /// Returns whether a retransmission went out. A no-op (and `false`) when
    /// the room moved on or every seat has already acknowledged.
    pub(super) fn resend_unacknowledged_commit(&self, switch_id: &str) -> bool {
        if self.seats_owing_commit_ack(switch_id).is_empty() {
            return false;
        }
        let mut state = self.lock();
        let Some(record) = state.rendition_commit.as_ref() else {
            return false;
        };
        if record.switch_id != switch_id {
            return false;
        }
        let event = QuicServerEvent::RenditionCommit {
            switch_id: switch_id.to_string(),
            media_id: record.media_id.clone(),
            position_ms: record.position_ms,
            was_playing: record.was_playing,
        };
        Self::send_host_event(&mut state, event);
        true
    }

    /// M28A §2: apply a guest preparation outcome only when it still owns the
    /// latest epoch, room generation and source media. Returns whether applied.
    #[cfg(test)]
    fn apply_guest_prepare_result(
        &self,
        generation: u64,
        epoch: u64,
        current_media_id: Option<String>,
        announcement: &RenditionAnnouncement,
        outcome: &Result<(), String>,
    ) -> bool {
        Self::apply_guest_prepare_result_locked(
            &mut self.lock(),
            generation,
            epoch,
            current_media_id,
            announcement,
            outcome,
        )
    }

    fn apply_guest_prepare_result_locked(
        state: &mut AppRuntimeState,
        generation: u64,
        epoch: u64,
        current_media_id: Option<String>,
        announcement: &RenditionAnnouncement,
        outcome: &Result<(), String>,
    ) -> bool {
        if state.session_generation != generation
            || state.rendition_prepare_epoch != epoch
            || state.media.as_ref().map(|media| media.media_id.clone()) != current_media_id
        {
            return false;
        }
        state.prepared_rendition = outcome.is_ok().then(|| announcement.clone());
        // A speculative read can lose its offer while the authenticated
        // cancellation is in flight. Report its outcome to the coordinator;
        // only its terminal refusal can become an error on the current room.
        sync_room_snapshot(state);
        true
    }

    /// M25A: bounded retransmission of a commit until every seat answers.
    ///
    /// Late acknowledgements are harmless: a seat already on the rendition
    /// acknowledges again and the duplicate commit only restores the playhead.
    pub(super) fn spawn_commit_retries(&self, switch_id: String) {
        let runtime = self.clone();
        tauri::async_runtime::spawn(async move {
            for _ in 0..RENDITION_COMMIT_RETRIES {
                tokio::time::sleep(std::time::Duration::from_millis(RENDITION_COMMIT_RETRY_MS))
                    .await;
                if !runtime.resend_unacknowledged_commit(&switch_id) {
                    return;
                }
            }
            let mut state = runtime.lock();
            if state.rendition_commit.as_ref().is_some_and(|commit| {
                commit.switch_id == switch_id
                    && commit
                        .pending
                        .iter()
                        .any(|id| state.peers.get(id).is_some_and(|peer| peer.connected))
            }) && state.error.is_none()
            {
                state.error = Some("MP-RENDITION-008 A guest has not verified the new movie. Ask them to retry before resuming.".into());
                sync_room_snapshot(&mut state);
                let snapshot = super::snapshot_from_state(&state);
                drop(state);
                runtime.inner.emit(snapshot);
            }
        });
    }

    /// Whether this device can play the announced rendition at all.
    ///
    /// A provider page or a device with no local adapter cannot take an
    /// encoded local file; the announcement is refused rather than switching
    /// a player that would not open the file.
    fn rendition_height_supported(&self) -> bool {
        let state = self.lock();
        state.player.is_some()
            && !state.provider_gesture_required
            && Self::selected_provider(&state).is_none()
    }

    /// Guest side: fetch exactly the announced rendition and answer the host.
    ///
    /// An acknowledgement means the guest read a manifest whose media id is
    /// the announced one *and* received its first chunk. A guest that cannot
    /// do that refuses, and the host keeps the original instead of switching.
    pub async fn guest_prepare_rendition(&self, announcement: RenditionAnnouncement) {
        let origin = RoomSource::capture(&self.lock());
        self.guest_prepare_rendition_from(origin, announcement)
            .await;
    }

    pub(super) async fn guest_prepare_rendition_from(
        &self,
        origin: RoomSource,
        announcement: RenditionAnnouncement,
    ) {
        let height_supported = self.rendition_height_supported();
        let (client, current_media_id, generation, epoch) = {
            let mut state = self.lock();
            if !origin.owns(&state) {
                return;
            }
            let epoch = state.rendition_prepare_epoch.wrapping_add(1);
            state.rendition_prepare_epoch = epoch;
            state.active_rendition_offer = Some(announcement.switch_id.clone());
            (
                state.client.clone(),
                state.media.as_ref().map(|media| media.media_id.clone()),
                state.session_generation,
                epoch,
            )
        };
        let outcome = match &client {
            None => Err(format!(
                "{FAILURE_WRONG_RENDITION} this device holds no room connection to read the rendition"
            )),
            Some(client) => {
                self.read_announced_rendition(
                    client,
                    &announcement,
                    current_media_id.as_deref(),
                    generation,
                    height_supported,
                )
                .await
            }
        };
        let prepared = outcome.is_ok();
        let applied = {
            let mut state = self.lock();
            origin.owns(&state)
                && Self::apply_guest_prepare_result_locked(
                    &mut state,
                    generation,
                    epoch,
                    current_media_id,
                    &announcement,
                    &outcome,
                )
        };
        if !applied {
            // M28A §2: the offer or room moved while the network work was in
            // flight; discard the result without touching state or replying.
            return;
        }
        if let Some(client) = client.filter(|_| {
            let state = self.lock();
            origin.owns(&state) && state.rendition_prepare_epoch == epoch
        }) {
            // Reply on the original connection, never one installed by a rejoin.
            let _ = client
                .report_rendition_reply(&announcement.switch_id, prepared, outcome.err())
                .await;
        }
    }

    async fn read_announced_rendition(
        &self,
        client: &crate::network::quic::QuicClient,
        announcement: &RenditionAnnouncement,
        current_media_id: Option<&str>,
        generation: u64,
        height_supported: bool,
    ) -> Result<(), String> {
        let manifest = client
            .fetch_local_media_manifest_for(Some(announcement.media_id.as_str()))
            .await
            .map_err(|error| {
                format!(
                    "{FAILURE_WRONG_RENDITION} the host did not serve rendition {}: {error}",
                    announcement.media_id
                )
            })?;
        verify_guest_rendition(GuestSwitchCheck {
            announced: announcement,
            room_generation: generation,
            current_media_id,
            manifest: &manifest,
            height_supported,
        })?;
        // Reading the first chunk turns the promise into proof: the host really
        // holds these bytes under this media id.
        client
            .fetch_local_media_chunk(&manifest.media_id, 0)
            .await
            .map_err(|error| {
                format!(
                    "{FAILURE_WRONG_RENDITION} rendition {} could not be read: {error}",
                    manifest.media_id
                )
            })?;
        // M28A §4: one readable chunk is capability proof, not playback
        // readiness. Production uses a capability/commit split: prepare proves
        // the bytes exist, and the commit preflight runs the real player
        // check (open/decode/audio/timeline/seek/buffer) after staging the
        // file, before this seat applies the switch or acknowledges it. The
        // hook lets tests inject a player report at prepare time as well.
        let hook = { self.lock().rendition_preflight_hook.clone() };
        if let Some(hook) = hook {
            let report = hook(announcement, &manifest)?;
            crate::playback::rendition::validate_rendition_preflight(
                &report,
                announcement.height,
                announcement.duration_ms,
            )?;
        }
        Ok(())
    }

    /// Guest side: install the committed rendition only after staging and
    /// preflighting it. An unsuccessful stage leaves the original resources
    /// attached and does not acknowledge the switch.
    pub async fn guest_commit_rendition(
        &self,
        switch_id: String,
        media_id: String,
        position_ms: u64,
        was_playing: bool,
    ) {
        let origin = RoomSource::capture(&self.lock());
        self.guest_commit_rendition_from(origin, switch_id, media_id, position_ms, was_playing)
            .await;
    }

    pub(super) async fn guest_commit_rendition_from(
        &self,
        origin: RoomSource,
        switch_id: String,
        media_id: String,
        position_ms: u64,
        was_playing: bool,
    ) {
        let _commit_serial = self.inner.rendition_commit_gate.lock().await;
        let decision = {
            let mut state = self.lock();
            if !origin.owns(&state) {
                return;
            }
            let observed_seq = state.playback_commit_seq;
            let on_media = state
                .media
                .as_ref()
                .is_some_and(|current| current.media_id == media_id);
            if on_media {
                let replay = Self::applied_switch_locked(
                    &state,
                    state.session_generation,
                    &media_id,
                    &switch_id,
                );
                if !replay {
                    if state
                        .prepared_rendition
                        .as_ref()
                        .is_some_and(|offer| offer.switch_id != switch_id)
                    {
                        return;
                    }
                    Self::restore_local_playhead_locked(
                        &mut state,
                        position_ms,
                        was_playing,
                        Some(observed_seq),
                    );
                    Self::record_applied_switch_locked(&mut state, &media_id, &switch_id);
                }
                None
            } else {
                let prepared = state
                    .prepared_rendition
                    .clone()
                    .filter(|offer| offer.switch_id == switch_id && offer.media_id == media_id);
                let Some(prepared) = prepared else {
                    // An outdated commit must not disturb a newer pending or
                    // applied switch. Only report the actionable missing-offer
                    // case on the source that still needs reconciliation.
                    if state.prepared_rendition.is_none()
                        && !state
                            .applied_rendition_switches
                            .as_ref()
                            .is_some_and(|rows| rows.iter().any(|row| row.switch_id == switch_id))
                    {
                        state.local_participant.media_ready = false;
                        state.guest_source_recovery_required = true;
                        state.sync.strict_sync_paused = true;
                        if state.player.is_some() {
                            Self::dispatch_player_pause(&mut state);
                        }
                        state.error = Some(format!(
                            "{FAILURE_STALE_SWITCH} this device has not prepared the new source; use Retry to recover the room's media"
                        ));
                        sync_room_snapshot(&mut state);
                    }
                    return;
                };
                Some((
                    GuestMediaClaim::begin(&mut state, true),
                    prepared,
                    observed_seq,
                ))
            }
        };

        if let Some((claim, prepared, observed_seq)) = decision {
            if let Err(error) = self
                .guest_prepare_media_claimed(
                    claim.clone(),
                    false,
                    position_ms,
                    None,
                    Some(&prepared),
                )
                .await
            {
                let published =
                    self.record_guest_recovery_failure(&claim, FAILURE_GUEST_OPEN_FAILED, &error);
                if published {
                    self.report_unready_recovery(&claim).await;
                }
                return;
            }
            let mut state = self.lock();
            if !claim.owns(&state)
                || state
                    .media
                    .as_ref()
                    .is_none_or(|media| media.media_id != media_id)
            {
                return;
            }
            state.prepared_rendition = None;
            state.active_rendition_offer = None;
            if state.error.as_deref().is_some_and(|value| {
                value.starts_with(FAILURE_GUEST_OPEN_FAILED)
                    || value.starts_with(FAILURE_RECONCILE_FAILED)
                    || value.starts_with(FAILURE_PREPARE_REJECTED)
                    || value.starts_with(FAILURE_PREPARE_TIMEOUT)
            }) {
                state.error = None;
            }
            Self::restore_local_playhead_locked(&mut state, position_ms, false, Some(observed_seq));
            Self::record_applied_switch_locked(&mut state, &media_id, &switch_id);
        }
        self.acknowledge_rendition_commit(&origin, &switch_id, &media_id)
            .await;
    }

    /// Keep the old source intact if staging failed. A verified complete
    /// cache can continue. A sparse cache cannot promise bytes which the host
    /// may no longer serve, so stop this seat and guide an explicit retry.
    fn record_guest_recovery_failure(
        &self,
        claim: &GuestMediaClaim,
        code: &str,
        error: &str,
    ) -> bool {
        let mut state = self.lock();
        if !claim.still_preparing(&state) {
            return false;
        }
        let complete = state
            .guest_cache
            .as_ref()
            .and_then(|cache| cache.try_lock().ok())
            .zip(state.media.as_ref())
            .is_some_and(|(cache, manifest)| {
                cache.bytes_available() == manifest.file_size && cache.data_path().is_file()
            });
        let recovery = if complete {
            "the original cached source is kept; use Retry to recover the room's media"
        } else {
            state.sync.strict_sync_paused = true;
            if state.player.is_some() {
                Self::dispatch_player_pause(&mut state);
            }
            "the original may be missing chunks; playback paused, use Retry to recover the room's media"
        };
        state.guest_source_recovery_required = true;
        state.guest_range_transport = None;
        state.ready_revision = 0;
        state.ready_phase = "invalidated";
        state.ready_source = None;
        state.local_readiness = ParticipantReadiness::not_ready("canonical source recovery");
        state.local_participant.media_ready = false;
        state.error = Some(format!("{code} {error}; {recovery}"));
        sync_room_snapshot(&mut state);
        let snapshot = super::snapshot_from_state(&state);
        drop(state);
        self.inner.emit(snapshot);
        true
    }

    async fn report_unready_recovery(&self, claim: &GuestMediaClaim) {
        let request = {
            let state = self.lock();
            if !claim.still_preparing(&state) {
                return;
            }
            claim
                .origin
                .client
                .as_ref()
                .zip(state.credentials.as_ref())
                .zip(Self::ballot_source(&state))
                .map(|((client, credentials), source)| {
                    (
                        client.clone(),
                        quic::ReadinessBallot {
                            revision: client.reserve_ready_revision(),
                            round: state.guest_ready_round,
                            room: credentials.room_id.clone(),
                            source,
                            ready: false,
                            buffer_ms: Some(0),
                            complete_tail: false,
                            adapter_ready: false,
                            direct: None,
                        },
                    )
                })
        };
        if let Some((client, ballot)) = request {
            let _ = tokio::time::timeout(Duration::from_secs(2), client.send_scoped_ready(&ballot))
                .await;
        }
    }

    /// M28A §4: prove the freshly opened rendition really plays here — open,
    /// decode, audio, timeline, seek and buffer — before acknowledging.
    #[cfg(test)]
    fn preflight_open_rendition(
        &self,
        prepared: Option<&RenditionAnnouncement>,
    ) -> Result<(), String> {
        let Some(announcement) = prepared else {
            return Err(format!(
                "{FAILURE_GUEST_OPEN_FAILED} the committed switch has no prepared announcement to preflight"
            ));
        };
        let hook = { self.lock().rendition_preflight_hook.clone() };
        if let Some(hook) = hook {
            let manifest = self
                .lock()
                .media
                .clone()
                .ok_or_else(|| format!("{FAILURE_GUEST_OPEN_FAILED} no opened media"))?;
            let report = hook(announcement, &manifest)?;
            return crate::playback::rendition::validate_rendition_preflight(
                &report,
                announcement.height,
                announcement.duration_ms,
            );
        }
        let player = self
            .lock()
            .player
            .clone()
            .ok_or_else(|| format!("{FAILURE_GUEST_OPEN_FAILED} no player was created"))?;
        let mut guard = player
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let report = crate::playback::rendition::inspect_open_local_player(
            &mut *guard,
            announcement.duration_ms,
        );
        crate::playback::rendition::validate_rendition_preflight(
            &report,
            announcement.height,
            announcement.duration_ms,
        )
    }

    fn applied_switch_locked(
        state: &AppRuntimeState,
        generation: u64,
        media_id: &str,
        switch_id: &str,
    ) -> bool {
        state.session_generation == generation
            && state
                .media
                .as_ref()
                .is_some_and(|media| media.media_id == media_id)
            && state
                .applied_rendition_switches
                .as_ref()
                .is_some_and(|applied| {
                    applied.iter().any(|row| {
                        row.room_generation == generation
                            && row.media_id == media_id
                            && row.switch_id == switch_id
                    })
                })
    }

    #[cfg(test)]
    fn applied_switch_matches(&self, generation: &u64, media_id: &str, switch_id: &str) -> bool {
        Self::applied_switch_locked(&self.lock(), *generation, media_id, switch_id)
    }

    pub(super) fn record_applied_switch_locked(
        state: &mut AppRuntimeState,
        media_id: &str,
        switch_id: &str,
    ) {
        let generation = state.session_generation;
        let mut applied = state.applied_rendition_switches.take().unwrap_or_default();
        applied.retain(|row| {
            row.room_generation == generation
                && !(row.media_id == media_id && row.switch_id == switch_id)
        });
        applied.push(AppliedRenditionSwitch {
            room_generation: generation,
            media_id: media_id.to_string(),
            switch_id: switch_id.to_string(),
        });
        while applied.len() > MAX_APPLIED_RENDITION_SWITCHES {
            applied.remove(0);
        }
        state.applied_rendition_switches = Some(applied);
    }

    #[cfg(test)]
    fn record_applied_switch(&self, generation: &u64, media_id: &str, switch_id: &str) {
        let mut state = self.lock();
        if state.session_generation == *generation {
            Self::record_applied_switch_locked(&mut state, media_id, switch_id);
        }
    }

    async fn acknowledge_rendition_commit(
        &self,
        origin: &RoomSource,
        switch_id: &str,
        media_id: &str,
    ) {
        let client = {
            let state = self.lock();
            (origin.owns(&state)
                && Self::applied_switch_locked(
                    &state,
                    state.session_generation,
                    media_id,
                    switch_id,
                ))
            .then(|| origin.client.clone())
            .flatten()
        };
        if let Some(client) = client {
            // Never re-read a later connection to deliver an old receipt.
            let _ = client
                .report_rendition_commit_ack(switch_id, media_id)
                .await;
        }
    }

    /// Guest side: the switch will not happen; the session never left the
    /// original, so only the prepared offer is dropped.
    ///
    /// A late abort for a switch this device no longer holds is ignored: it
    /// must not clear a newer rendition the host is already preparing.
    #[cfg(test)]
    pub(crate) fn guest_abort_rendition(&self, switch_id: &str, code: &str, reason: &str) {
        let origin = RoomSource::capture(&self.lock());
        self.guest_abort_rendition_from(origin, switch_id, code, reason);
    }

    pub(super) fn guest_abort_rendition_from(
        &self,
        origin: RoomSource,
        switch_id: &str,
        code: &str,
        reason: &str,
    ) {
        let mut state = self.lock();
        if !origin.owns(&state) {
            return;
        }
        // An abort for a switch this seat already applied is a stale replay:
        // it must not clear the applied proof or raise a switch error.
        if !switch_id.is_empty()
            && state
                .applied_rendition_switches
                .as_ref()
                .is_some_and(|applied| applied.iter().any(|record| record.switch_id == switch_id))
        {
            return;
        }
        if let Some(prepared) = state.prepared_rendition.as_ref() {
            if !switch_id.is_empty() && prepared.switch_id != switch_id {
                return;
            }
        }
        if !switch_id.is_empty()
            && state
                .active_rendition_offer
                .as_ref()
                .is_some_and(|current| current != switch_id)
        {
            return;
        }
        if !switch_id.is_empty()
            && state.active_rendition_offer.is_none()
            && state.prepared_rendition.is_none()
        {
            return;
        }
        state.rendition_prepare_epoch = state.rendition_prepare_epoch.wrapping_add(1);
        state.active_rendition_offer = None;
        state.prepared_rendition = None;
        if code != RENDITION_CANCELLED {
            state.error = Some(format!("{code} {reason}"));
        }
        sync_room_snapshot(&mut state);
    }

    pub(crate) async fn retry_guest_canonical_media(&self) -> Result<super::AppSnapshot, String> {
        {
            let state = self.lock();
            if state.client.is_none()
                || Self::is_host_role(&state)
                || !state.guest_source_recovery_required
            {
                return Err("No guest movie recovery is pending in this room.".into());
            }
        }
        self.reconcile_guest_canonical_media().await?;
        Ok(self.snapshot())
    }

    pub(super) async fn reconcile_guest_canonical_media(&self) -> Result<(), String> {
        let origin = RoomSource::capture(&self.lock());
        self.reconcile_guest_canonical_media_from(origin).await
    }

    pub(super) async fn reconcile_guest_canonical_media_from(
        &self,
        origin: RoomSource,
    ) -> Result<(), String> {
        let (claim, position_ms, was_playing, observed_seq) = {
            let mut state = self.lock();
            if !origin.owns(&state) {
                return Err(Self::stale_transfer_session_error());
            }
            (
                GuestMediaClaim::begin(&mut state, true),
                state.sync.position_ms,
                !state.sync.strict_sync_paused,
                state.playback_commit_seq,
            )
        };
        let fetched = match claim.origin.client.as_ref() {
            Some(client) => match tokio::time::timeout(
                Duration::from_secs(12),
                client.fetch_local_media_manifest(),
            )
            .await
            {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(_) => {
                    Err("timed out verifying the current authenticated movie manifest".into())
                }
            },
            None => Err("no room connection; rejoin to recover the room's media".into()),
        };
        self.finish_canonical_reconciliation(claim, fetched, position_ms, was_playing, observed_seq)
            .await
    }

    pub(super) async fn finish_canonical_reconciliation(
        &self,
        claim: GuestMediaClaim,
        fetched: Result<MediaManifest, String>,
        position_ms: u64,
        was_playing: bool,
        observed_seq: u64,
    ) -> Result<(), String> {
        if !claim.still_preparing(&self.lock()) {
            return Err(Self::stale_transfer_session_error());
        }
        let manifest = match fetched {
            Ok(value) => value,
            Err(error) => {
                if self.record_guest_recovery_failure(&claim, FAILURE_RECONCILE_FAILED, &error) {
                    self.report_unready_recovery(&claim).await;
                }
                return Err(format!("{FAILURE_RECONCILE_FAILED} {error}"));
            }
        };
        let validated = manifest
            .validate_for_guest()
            .map_err(|error| error.to_string());
        let (reuse, contradictory, canonical_offer) = {
            let state = self.lock();
            if !claim.still_preparing(&state) {
                return Err(Self::stale_transfer_session_error());
            }
            let same_id = claim.source_id.as_deref() == Some(&manifest.media_id);
            let same_manifest = same_id && state.media.as_ref() == Some(&manifest);
            let offer = state
                .prepared_rendition
                .clone()
                .filter(|offer| offer.media_id == manifest.media_id);
            (
                same_manifest && Self::reusable_guest_range(&state, &manifest),
                same_id && !same_manifest,
                offer,
            )
        };
        if validated.is_err() || contradictory {
            let error = validated
                .err()
                .unwrap_or_else(|| "same media ID returned a different canonical manifest".into());
            if self.record_guest_recovery_failure(&claim, FAILURE_RECONCILE_FAILED, &error) {
                self.report_unready_recovery(&claim).await;
            }
            return Err(format!("{FAILURE_RECONCILE_FAILED} {error}"));
        }
        let open = !reuse;
        let expected_id = manifest.media_id.clone();
        if open {
            if let Err(error) = self
                .guest_prepare_media_claimed(
                    claim.clone(),
                    false,
                    position_ms,
                    Some(manifest.clone()),
                    canonical_offer.as_ref(),
                )
                .await
            {
                if self.record_guest_recovery_failure(&claim, FAILURE_RECONCILE_FAILED, &error) {
                    self.report_unready_recovery(&claim).await;
                }
                return Err(error);
            }
        }
        let still_current = {
            let mut state = self.lock();
            if !claim.owns(&state)
                || state
                    .media
                    .as_ref()
                    .is_none_or(|media| media.media_id != expected_id)
            {
                return Err(Self::stale_transfer_session_error());
            }
            // A new authenticated seat is not evidence of a new movie.
            // Rebind only the still-current exact manifest/cache/listener and
            // player, without seeking or replacing its actually paused clock.
            if !open
                && (!Self::reusable_guest_range(&state, &manifest)
                    || state.media.as_ref() != Some(&manifest))
            {
                false
            } else {
                if !open {
                    state.guest_range_transport = claim.origin.client.clone();
                }
                if state.error.as_deref().is_some_and(|error| {
                    error.starts_with(FAILURE_RECONCILE_FAILED)
                        || error.starts_with(FAILURE_GUEST_OPEN_FAILED)
                        || error.starts_with(FAILURE_STALE_SWITCH)
                        || error == TRANSFER_HOST_UNAVAILABLE
                }) {
                    state.error = None;
                }
                if open {
                    Self::restore_local_playhead_locked(
                        &mut state,
                        position_ms,
                        was_playing,
                        Some(observed_seq),
                    );
                }
                sync_room_snapshot(&mut state);
                true
            }
        };
        if !still_current {
            let error = "owned local range changed during canonical recovery";
            if self.record_guest_recovery_failure(&claim, FAILURE_RECONCILE_FAILED, error) {
                self.report_unready_recovery(&claim).await;
            }
            return Err(format!("{FAILURE_RECONCILE_FAILED} {error}"));
        }
        Ok(())
    }

    fn reusable_guest_range(state: &AppRuntimeState, manifest: &MediaManifest) -> bool {
        !state.guest_source_recovery_required
            && state.client.is_some()
            && state.player.is_some()
            && state.playback.has_active_adapter()
            && state.player_snapshot.error_message.is_none()
            && Self::native_preflight_satisfied(state)
            && state
                .transfer_task
                .as_ref()
                .is_some_and(|task| !task.is_finished())
            && state
                .guest_cache
                .as_ref()
                .zip(state.range_server_handle.as_ref())
                .is_some_and(|(cache, range)| range.owns_source(manifest, cache))
    }

    #[cfg(test)]
    pub(super) fn restore_local_playhead(
        &self,
        position_ms: u64,
        was_playing: bool,
        observed_commit_seq: Option<u64>,
    ) {
        Self::restore_local_playhead_locked(
            &mut self.lock(),
            position_ms,
            was_playing,
            observed_commit_seq,
        );
    }

    pub(super) fn restore_local_playhead_locked(
        state: &mut AppRuntimeState,
        position_ms: u64,
        was_playing: bool,
        observed_commit_seq: Option<u64>,
    ) {
        // A room play, pause or seek may commit while this seat opens and
        // preflights the new rendition. The announcement's `was_playing` and
        // `position_ms` are then stale; follow the room's newer state instead
        // of pausing or seeking a room that has already moved on.
        let room_moved = observed_commit_seq.is_some_and(|seq| state.playback_commit_seq != seq);
        let (target_position, resume) = if room_moved {
            let canonical =
                Self::projected_host_position_ms(state).unwrap_or(state.sync.position_ms);
            (
                canonical,
                state.room_state == crate::sync::state_machine::RoomState::Playing,
            )
        } else {
            (position_ms, was_playing)
        };
        // Preflight seeks and plays the opened media, so read the live player
        // snapshot rather than the last polled one before deciding whether the
        // playhead still needs restoring. A seek while the file is still
        // loading is refused by libmpv as MP-MEDIA-003.
        let live = state.player.as_ref().map(|player| {
            let guard = player
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            super::PlayerSnapshot::from_player(&*guard)
        });
        if let Some(live) = live {
            state.player_snapshot = live;
        }
        let settled = state.player_snapshot.position_ms.abs_diff(target_position) <= 100;
        let currently_playing = state.player_snapshot.state == "Playing";
        let currently_paused = state.player_snapshot.state == "Paused";
        state.sync.position_ms = target_position;
        state.player_snapshot.position_ms = target_position;
        state.sync.strict_sync_paused = !resume;
        if !settled {
            Self::dispatch_player_seek(state, target_position);
        }
        if resume && !currently_playing {
            Self::dispatch_player_play(state);
        } else if !resume && !currently_paused {
            Self::dispatch_player_pause(state);
        }
        sync_room_snapshot(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::player::{
        LocalPlayer, PlayerError, PlayerSnapshot, PlayerState, PlayerTracks,
    };
    use crate::playback::rendition::RenditionPreflight;
    use crate::sync::state_machine::RoomState;
    use std::path::Path;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Control {
        seeks: Vec<u64>,
        plays: u32,
        pauses: u32,
        position_ms: u64,
    }

    /// The runtime's own `LocalPlayer` seam, recording what the coordinator
    /// asks the real backend to do.
    struct RecordingPlayer {
        control: Arc<Mutex<Control>>,
    }

    impl LocalPlayer for RecordingPlayer {
        fn open(&mut self, _path: &Path) -> Result<(), PlayerError> {
            Ok(())
        }
        fn play(&mut self) -> Result<(), PlayerError> {
            self.control.lock().unwrap().plays += 1;
            Ok(())
        }
        fn pause(&mut self) -> Result<(), PlayerError> {
            self.control.lock().unwrap().pauses += 1;
            Ok(())
        }
        fn seek(&mut self, position_ms: u64) -> Result<(), PlayerError> {
            let mut control = self.control.lock().unwrap();
            control.seeks.push(position_ms);
            control.position_ms = position_ms;
            Ok(())
        }
        fn set_volume(&mut self, _volume: f32) -> Result<(), PlayerError> {
            Ok(())
        }
        fn set_playback_rate(&mut self, _rate: f32) -> Result<(), PlayerError> {
            Ok(())
        }
        fn snapshot(&self) -> PlayerSnapshot {
            PlayerSnapshot {
                state: PlayerState::Playing,
                position_ms: self.control.lock().unwrap().position_ms,
                ..PlayerSnapshot::default()
            }
        }
        fn tracks(&mut self) -> Result<PlayerTracks, PlayerError> {
            Ok(PlayerTracks::default())
        }
        fn duration(&self) -> Option<u64> {
            Some(90_000)
        }
        fn video_height(&self) -> Option<u32> {
            Some(1_080)
        }
        fn buffered_ahead_ms(&self) -> Option<u64> {
            Some(4_000)
        }
        fn error_message(&self) -> Option<String> {
            None
        }
        fn close(&mut self) {}
    }

    fn runtime_with_player() -> (AppRuntime, Arc<Mutex<Control>>) {
        let runtime = AppRuntime::new_without_emitter();
        let control = Arc::new(Mutex::new(Control::default()));
        let player = Arc::new(Mutex::new(RecordingPlayer {
            control: control.clone(),
        }));
        runtime.lock().player = Some(player);
        (runtime, control)
    }

    #[test]
    fn commit_restores_the_committed_playhead_and_resumes() {
        let (runtime, control) = runtime_with_player();
        {
            let mut state = runtime.lock();
            state.room_state = RoomState::Playing;
            state.sync.position_ms = 3_000;
        }
        runtime.restore_local_playhead(42_750, true, None);
        let control = control.lock().unwrap();
        assert_eq!(
            control.seeks,
            vec![42_750],
            "the committed position is the one the room resumes at"
        );
        assert_eq!(control.plays, 1);
        assert_eq!(control.pauses, 0, "the room was playing; it resumes");
        drop(control);
        let state = runtime.lock();
        assert_eq!(state.sync.position_ms, 42_750);
        assert_eq!(state.player_snapshot.position_ms, 42_750);
        assert!(!state.sync.strict_sync_paused);
    }

    #[test]
    fn commit_restores_a_paused_playhead_without_playing() {
        let (runtime, control) = runtime_with_player();
        runtime.lock().room_state = RoomState::Playing;
        runtime.restore_local_playhead(8_400, false, None);
        let control = control.lock().unwrap();
        assert_eq!(control.seeks, vec![8_400]);
        assert_eq!(control.plays, 0);
        assert_eq!(
            control.pauses, 1,
            "a paused room stays paused after the swap"
        );
        drop(control);
        assert!(runtime.lock().sync.strict_sync_paused);
    }

    #[test]
    fn a_room_commit_during_the_switch_wins_over_the_stale_announcement() {
        let (runtime, control) = runtime_with_player();
        {
            let mut state = runtime.lock();
            // The rendition commit began while the room was playing (seq 4).
            // A PauseCommit landed while it was still opening the new media.
            state.room_state = RoomState::Paused;
            state.sync.position_ms = 6_200;
            state.playback_commit_seq = 5;
        }
        runtime.restore_local_playhead(1_000, true, Some(4));
        let control = control.lock().unwrap();
        assert_eq!(
            control.seeks,
            vec![6_200],
            "the restore follows the room's newer pause position, not the stale announcement"
        );
        assert_eq!(control.plays, 0);
        assert_eq!(control.pauses, 1);
        drop(control);
        let state = runtime.lock();
        assert_eq!(state.sync.position_ms, 6_200);
        assert!(state.sync.strict_sync_paused);
    }

    #[test]
    fn the_runtime_measures_playback_with_no_panel_open() {
        let (runtime, _control) = runtime_with_player();
        let dir = std::env::temp_dir().join(format!(
            "mp-live-quality-{}-{}",
            std::process::id(),
            crate::media::transcode::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("movie.mp4");
        std::fs::write(&path, b"local-media").unwrap();
        {
            let mut state = runtime.lock();
            state.local_media_path = Some(path.display().to_string());
            state.media = Some(crate::media::manifest::build_manifest(&path).unwrap());
            state.room_state = RoomState::Playing;
        }

        runtime.record_live_quality_sample();
        let first = runtime.take_quality_samples();
        assert_eq!(
            first.len(),
            1,
            "media playing is enough to measure the pipeline; no panel involved"
        );
        assert!(runtime.take_quality_samples().is_empty());

        // One reading is one sample: a second call in the same moment is not
        // fresh evidence, so the adaptive gate cannot be rushed by callers.
        runtime.record_live_quality_sample();
        assert!(runtime.take_quality_samples().is_empty());
        assert_eq!(
            crate::media::quality::QualityMode::default(),
            crate::media::quality::QualityMode::Original,
            "measuring never enables adaptive quality by itself"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn an_aborted_switch_leaves_the_host_player_untouched() {
        let (runtime, control) = runtime_with_player();
        runtime.lock().room_state = RoomState::Playing;
        runtime.guest_abort_rendition(
            "switch-a",
            "MP-RENDITION-006",
            "the room kept the original file",
        );
        let control = control.lock().unwrap();
        assert!(control.seeks.is_empty(), "no seek was dispatched");
        assert_eq!(control.plays, 0);
        assert_eq!(control.pauses, 0);
    }

    fn announcement(switch_id: &str, media_id: &str) -> RenditionAnnouncement {
        RenditionAnnouncement {
            switch_id: switch_id.to_string(),
            media_id: media_id.to_string(),
            source_media_id: "source-1".to_string(),
            height: 720,
            duration_ms: 7_200_000,
            position_ms: 42_000,
            was_playing: true,
            room_generation: 4,
        }
    }

    #[test]
    fn a_late_abort_cannot_clear_a_newer_prepared_rendition() {
        let (runtime, _control) = runtime_with_player();
        runtime.lock().prepared_rendition = Some(announcement("switch-b", "rendition-b"));
        runtime.lock().error = None;

        // A timeout from the previous switch arrives after the next prepare.
        runtime.guest_abort_rendition(
            "switch-a",
            "MP-RENDITION-005",
            "a guest did not answer in time",
        );
        {
            let state = runtime.lock();
            assert_eq!(
                state
                    .prepared_rendition
                    .as_ref()
                    .map(|p| p.switch_id.as_str()),
                Some("switch-b"),
                "a stale abort must not drop the live offer"
            );
            assert!(
                state.error.is_none(),
                "and must not report a failure for it"
            );
        }

        // The abort for the offer this device holds does drop it.
        runtime.guest_abort_rendition("switch-b", "MP-RENDITION-006", "the room kept the original");
        let state = runtime.lock();
        assert!(state.prepared_rendition.is_none());
        assert!(
            state
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("MP-RENDITION-006")),
            "the failure is surfaced once it concerns this device's switch"
        );
    }

    #[test]
    fn m41d_intentional_cancellation_retires_exact_offer_without_room_error() {
        let (runtime, control) = runtime_with_player();
        {
            let mut state = runtime.lock();
            state.prepared_rendition = Some(announcement("old", "lower"));
            state.active_rendition_offer = Some("old".into());
            state.error = None;
        }
        let (generation, epoch, media) = {
            let s = runtime.lock();
            (
                s.session_generation,
                s.rendition_prepare_epoch,
                s.media.as_ref().map(|m| m.media_id.clone()),
            )
        };
        assert!(runtime.apply_guest_prepare_result(
            generation,
            epoch,
            media,
            &announcement("old", "lower"),
            &Err("MP-RENDITION-003 retired bytes".into())
        ));
        assert!(
            runtime.lock().error.is_none(),
            "speculative failure is not room failure"
        );
        runtime.guest_abort_rendition("old", RENDITION_CANCELLED, "kept current");
        {
            let mut state = runtime.lock();
            assert!(state.prepared_rendition.is_none());
            assert!(state.active_rendition_offer.is_none());
            assert!(state.error.is_none());
            state.prepared_rendition = Some(announcement("new", "lower"));
            state.active_rendition_offer = Some("new".into());
            state.error = Some("unrelated connection warning".into());
        }
        runtime.guest_abort_rendition("old", RENDITION_CANCELLED, "late");
        assert_eq!(
            runtime.lock().active_rendition_offer.as_deref(),
            Some("new")
        );
        runtime.guest_abort_rendition("new", RENDITION_CANCELLED, "kept current");
        assert_eq!(
            runtime.lock().error.as_deref(),
            Some("unrelated connection warning")
        );
        let control = control.lock().unwrap();
        assert!(control.seeks.is_empty());
        assert_eq!(control.plays, 0);
        assert_eq!(control.pauses, 0);
    }

    fn connect_guest(runtime: &AppRuntime, device_id: &str) {
        runtime
            .lock()
            .peers
            .upsert(super::super::ParticipantSnapshot {
                id: device_id.to_string(),
                display_name: device_id.to_string(),
                role: "GUEST".to_string(),
                connected: true,
                media_ready: true,
                camera_enabled: false,
                microphone_enabled: false,
                buffer_ahead_ms: 0,
            });
    }

    // M25A: a commit is a delivery, not a broadcast hope. One lost event must
    // strand nobody: the host tracks who has not yet proved it is playing the
    // committed rendition and re-sends until every seat answers.
    #[test]
    fn a_commit_is_retransmitted_until_every_seated_guest_acknowledges_it() {
        let (runtime, _control) = runtime_with_player();
        connect_guest(&runtime, "guest-1");
        connect_guest(&runtime, "guest-2");
        runtime.arm_rendition_commit("switch-9", "media-9", 12_000, true);

        runtime.record_rendition_commit_ack("guest-1", "switch-9", "media-9");
        assert!(
            runtime.resend_unacknowledged_commit("switch-9"),
            "a seat that has not answered is re-sent the commit"
        );

        runtime.record_rendition_commit_ack("guest-2", "switch-9", "media-9");
        assert!(
            !runtime.resend_unacknowledged_commit("switch-9"),
            "once every seat proved the commit, the room stops retrying"
        );
        assert!(runtime.lock().rendition_commit.is_none());
    }

    #[test]
    fn an_ack_for_the_wrong_media_or_switch_cannot_satisfy_the_commit() {
        let (runtime, _control) = runtime_with_player();
        connect_guest(&runtime, "guest-1");
        runtime.arm_rendition_commit("switch-9", "media-9", 12_000, true);

        // A stale acknowledgement from a previous room's switch.
        runtime.record_rendition_commit_ack("guest-1", "switch-8", "media-9");
        assert!(runtime.resend_unacknowledged_commit("switch-9"));

        // A commit carrying a different media id is not this switch's proof.
        runtime.record_rendition_commit_ack("guest-1", "switch-9", "media-8");
        assert!(runtime.resend_unacknowledged_commit("switch-9"));

        runtime.record_rendition_commit_ack("guest-1", "switch-9", "media-9");
        assert!(!runtime.resend_unacknowledged_commit("switch-9"));
    }

    #[test]
    fn a_newer_commit_supersedes_the_previous_one_and_late_acks_cannot_touch_it() {
        let (runtime, _control) = runtime_with_player();
        connect_guest(&runtime, "guest-1");
        runtime.arm_rendition_commit("switch-9", "media-9", 12_000, true);
        runtime.arm_rendition_commit("switch-10", "media-10", 13_000, true);

        // A late acknowledgement for the superseded switch changes nothing.
        runtime.record_rendition_commit_ack("guest-1", "switch-9", "media-9");
        assert!(
            runtime.resend_unacknowledged_commit("switch-10"),
            "the live switch keeps waiting for its own proof"
        );
        assert!(runtime.seats_owing_commit_ack("switch-9").is_empty());
    }

    // ── M28A regressions ────────────────────────────────────────────────────

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(future)
    }

    fn temp_manifest(tag: &str) -> (MediaManifest, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mp-m28a-{tag}-{}-{}",
            std::process::id(),
            crate::media::transcode::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("movie.mp4");
        std::fs::write(&path, format!("media-bytes-{tag}")).unwrap();
        let mut manifest = crate::media::manifest::build_manifest(&path).unwrap();
        manifest.media_id = format!("media-{tag}");
        (manifest, path)
    }

    #[test]
    fn replayed_applied_commit_acknowledges_without_seeking_or_reloading() {
        let (runtime, control) = runtime_with_player();
        let (manifest, path) = temp_manifest("m28a-replay");
        let (generation, switch_id) = {
            let mut state = runtime.lock();
            state.media = Some(manifest);
            state.room_state = RoomState::Playing;
            state.prepared_rendition = Some(announcement("switch-replay", "media-m28a-replay"));
            let generation = state.session_generation;
            (generation, "switch-replay")
        };
        runtime.record_applied_switch(&generation, "media-m28a-replay", switch_id);
        runtime.lock().error = None;

        block_on(runtime.guest_commit_rendition(
            switch_id.to_string(),
            "media-m28a-replay".to_string(),
            42_000,
            true,
        ));

        let control = control.lock().unwrap();
        assert!(
            control.seeks.is_empty(),
            "a replayed commit must not seek to the historical commit position"
        );
        assert_eq!(control.plays, 0, "and must not restart playback");
        assert_eq!(control.pauses, 0);
        drop(control);
        {
            let state = runtime.lock();
            assert!(
                state
                    .error
                    .as_deref()
                    .is_none_or(|error| !error.contains("MP-RENDITION-001")),
                "a replay must not raise a misleading stale-switch error"
            );
            assert_eq!(
                state.media.as_ref().map(|media| media.media_id.as_str()),
                Some("media-m28a-replay")
            );
        }
        // Second delivery stays idempotent and bounded.
        block_on(runtime.guest_commit_rendition(
            switch_id.to_string(),
            "media-m28a-replay".to_string(),
            42_000,
            true,
        ));
        let applied = runtime
            .lock()
            .applied_rendition_switches
            .clone()
            .unwrap_or_default();
        assert_eq!(
            applied.len(),
            1,
            "deduped switch identity, not appended per replay"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn applied_switch_state_is_bounded_and_scoped_to_generation_and_media() {
        let (runtime, _control) = runtime_with_player();
        let (manifest, path) = temp_manifest("m28a-scope");
        let generation = {
            let mut state = runtime.lock();
            state.media = Some(manifest);
            state.session_generation = 11;
            11
        };
        for index in 0..(MAX_APPLIED_RENDITION_SWITCHES + 5) {
            runtime.record_applied_switch(
                &generation,
                "media-m28a-scope",
                &format!("switch-{index}"),
            );
        }
        {
            let state = runtime.lock();
            let applied = state.applied_rendition_switches.as_ref().unwrap();
            assert_eq!(applied.len(), MAX_APPLIED_RENDITION_SWITCHES);
            assert_eq!(
                applied.last().map(|record| record.switch_id.as_str()),
                Some(format!("switch-{}", MAX_APPLIED_RENDITION_SWITCHES + 4).as_str())
            );
        }
        assert!(runtime.applied_switch_matches(&generation, "media-m28a-scope", "switch-12"));
        assert!(!runtime.applied_switch_matches(&12, "media-m28a-scope", "switch-12"));
        assert!(!runtime.applied_switch_matches(&generation, "other-media", "switch-12"));
        runtime.lock().media = None;
        assert!(!runtime.applied_switch_matches(&generation, "media-m28a-scope", "switch-12"));
        // A generation bump clears replay state entirely.
        let mut state = runtime.lock();
        super::super::bump_session_generation(&mut state);
        assert!(state.applied_rendition_switches.is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn stale_preparation_results_cannot_replace_a_newer_offer_or_write_an_error() {
        let (runtime, _control) = runtime_with_player();
        let (manifest, path) = temp_manifest("m28a-stale");
        let (generation, media_id, current_epoch) = {
            let mut state = runtime.lock();
            state.media = Some(manifest);
            state.prepared_rendition = Some(announcement("switch-new", "rendition-new"));
            state.error = None;
            state.rendition_prepare_epoch = 2;
            (
                state.session_generation,
                state.media.as_ref().unwrap().media_id.clone(),
                state.rendition_prepare_epoch,
            )
        };
        let newer = announcement("switch-new", "rendition-new");
        let old = announcement("switch-old", "rendition-old");
        let applied = runtime.apply_guest_prepare_result(
            generation,
            current_epoch.wrapping_sub(1),
            Some(media_id.clone()),
            &old,
            &Err("MP-RENDITION-999 old preparation failed".to_string()),
        );
        assert!(!applied, "a superseded preparation is discarded");
        {
            let state = runtime.lock();
            assert_eq!(
                state
                    .prepared_rendition
                    .as_ref()
                    .map(|p| p.switch_id.as_str()),
                Some("switch-new"),
                "the newer prepared rendition is untouched"
            );
            assert!(state.error.is_none(), "and no stale error is written");
        }
        // Same epoch but room generation moved: also discarded.
        let applied = runtime.apply_guest_prepare_result(
            generation.wrapping_add(1),
            current_epoch,
            Some(media_id.clone()),
            &newer,
            &Ok(()),
        );
        assert!(!applied);
        assert!(runtime.lock().error.is_none());
        // The owning result applies.
        let applied = runtime.apply_guest_prepare_result(
            generation,
            current_epoch,
            Some(media_id),
            &newer,
            &Ok(()),
        );
        assert!(applied);
        assert_eq!(
            runtime
                .lock()
                .prepared_rendition
                .as_ref()
                .map(|p| p.switch_id.clone()),
            Some("switch-new".to_string())
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn guest_open_failure_keeps_the_original_media_and_surfaces_explicit_error() {
        let (runtime, _control) = runtime_with_player();
        let (original, original_path) = temp_manifest("m28a-original");
        let cache_dir = std::env::temp_dir().join(format!(
            "mp-m28a-cache-{}-{}",
            std::process::id(),
            crate::media::transcode::now_ms()
        ));
        std::fs::create_dir_all(&cache_dir).unwrap();
        {
            let mut state = runtime.lock();
            state.media = Some(original.clone());
            state.cache_root = Some(cache_dir.clone());
            state.room_state = RoomState::Playing;
            state.prepared_rendition = Some(RenditionAnnouncement {
                switch_id: "switch-open-fail".to_string(),
                media_id: "rendition-missing".to_string(),
                source_media_id: original.media_id.clone(),
                height: 720,
                duration_ms: 90_000,
                position_ms: 12_000,
                was_playing: false,
                room_generation: state.session_generation,
            });
            state.error = None;
        }
        // No room connection: opening the committed rendition fails. The
        // original manifest must be kept and the failure explicit.
        block_on(runtime.guest_commit_rendition(
            "switch-open-fail".to_string(),
            "rendition-missing".to_string(),
            12_000,
            false,
        ));
        let state = runtime.lock();
        assert_eq!(
            state.media.as_ref().map(|media| media.media_id.as_str()),
            Some(original.media_id.as_str()),
            "the original media identity is preserved after a failed open"
        );
        assert!(
            state
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with(FAILURE_GUEST_OPEN_FAILED)),
            "the failure is explicit: {:?}",
            state.error
        );
        let _ = std::fs::remove_file(original_path);
        let _ = std::fs::remove_dir_all(cache_dir);
    }

    #[test]
    fn preflight_rejects_a_rendition_that_opened_but_is_not_ready() {
        let (runtime, _control) = runtime_with_player();
        let (manifest, path) = temp_manifest("m28a-preflight");
        runtime.lock().media = Some(manifest);
        let prepared = announcement("switch-pf", "media-m28a-preflight");
        runtime.lock().rendition_preflight_hook = Some(Arc::new(|_announcement, _manifest| {
            let mut report = RenditionPreflight::ready(720, 7_200_000, Some(1));
            report.buffer_ok = false;
            Ok(report)
        }));
        let error = runtime
            .preflight_open_rendition(Some(&prepared))
            .expect_err("one readable chunk is not playback readiness");
        assert!(error.starts_with(FAILURE_GUEST_OPEN_FAILED));
        assert!(error.contains("buffer"));
        runtime.lock().rendition_preflight_hook = Some(Arc::new(|_announcement, _manifest| {
            Ok(RenditionPreflight::ready(720, 7_200_000, Some(1)))
        }));
        runtime
            .preflight_open_rendition(Some(&prepared))
            .expect("a complete preflight passes");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn retry_exhaustion_keeps_canonical_commit_for_reconnect_without_blocking_others() {
        let (runtime, _control) = runtime_with_player();
        connect_guest(&runtime, "guest-1");
        connect_guest(&runtime, "guest-2");
        runtime.arm_rendition_commit("switch-reconnect", "media-canon", 22_000, true);
        runtime.record_rendition_commit_ack("guest-1", "switch-reconnect", "media-canon");
        // Exhaust every bounded retransmission while guest-2 is away.
        for _ in 0..4 {
            assert!(
                runtime.resend_unacknowledged_commit("switch-reconnect"),
                "the missing seat is re-sent the bounded retry"
            );
        }
        assert_eq!(
            runtime.pending_commit_for_device("guest-2").as_deref(),
            Some("switch-reconnect"),
            "the canonical commit is retained for the reconnecting seat"
        );
        runtime.record_rendition_commit_ack("guest-2", "switch-reconnect", "media-canon");
        let state = runtime.lock();
        assert!(
            state.rendition_commit.is_none(),
            "retries stop after the ack"
        );
        let canonical = state
            .last_rendition_commit
            .as_ref()
            .expect("canonical record stays available after all acks");
        assert_eq!(canonical.media_id, "media-canon");
        assert_eq!(canonical.switch_id, "switch-reconnect");
        assert_eq!(
            canonical.position_ms, 22_000,
            "canonical playback position survives exhaustion"
        );
        assert!(
            canonical.was_playing,
            "canonical play/pause state survives exhaustion"
        );
    }

    #[test]
    fn reconnecting_guest_applies_the_canonical_commit_without_a_stale_switch_error() {
        let (runtime, control) = runtime_with_player();
        let (manifest, path) = temp_manifest("m28a-reconnect");
        {
            let mut state = runtime.lock();
            state.media = Some(manifest);
            state.room_state = RoomState::Paused;
            state.error = None;
        }
        // The reconnecting seat already reconciled to the host's canonical
        // media before the resend arrives. No prepared_rendition entry exists
        // for it in this new session, yet the commit must apply cleanly.
        block_on(runtime.guest_commit_rendition(
            "switch-reconnect".to_string(),
            "media-m28a-reconnect".to_string(),
            22_000,
            true,
        ));
        let generation = {
            let state = runtime.lock();
            assert!(
                state
                    .error
                    .as_deref()
                    .is_none_or(|error| !error.contains(FAILURE_STALE_SWITCH)),
                "canonical commit is not a stale switch: {:?}",
                state.error
            );
            state.session_generation
        };
        assert!(runtime.applied_switch_matches(
            &generation,
            "media-m28a-reconnect",
            "switch-reconnect"
        ));
        let control = control.lock().unwrap();
        assert_eq!(
            control.seeks,
            vec![22_000],
            "canonical playhead is restored once"
        );
        assert_eq!(control.plays, 1);
        drop(control);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn failed_canonical_reconciliation_is_explicit_and_preserves_the_original_media() {
        let (runtime, _control) = runtime_with_player();
        let (original, path) = temp_manifest("m28a-reconcile-fail");
        {
            let mut state = runtime.lock();
            state.media = Some(original.clone());
            state.error = None;
        }
        let error = block_on(runtime.reconcile_guest_canonical_media())
            .expect_err("no room connection means no canonical recovery");
        assert!(error.starts_with(FAILURE_RECONCILE_FAILED));
        let state = runtime.lock();
        assert_eq!(
            state.media.as_ref().map(|media| media.media_id.as_str()),
            Some(original.media_id.as_str()),
            "the original media is preserved for safe fallback"
        );
        assert!(
            state
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with(FAILURE_RECONCILE_FAILED)),
            "the recoverable failure is surfaced, not silent: {:?}",
            state.error
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn host_clear_served_rendition_only_clears_the_slot_it_owns() {
        let runtime = AppRuntime::new_without_emitter();
        let handle = Arc::new(Mutex::new(Some(PreparedRenditionMedia {
            media_id: "rendition-a".to_string(),
            path: "/renditions/a.mp4".to_string(),
        })));
        runtime.lock().served_rendition = Some(handle.clone());
        runtime.clear_served_rendition("rendition-b");
        assert!(
            handle.lock().unwrap().is_some(),
            "another switch's slot is not cleared"
        );
        runtime.clear_served_rendition("rendition-a");
        assert!(handle.lock().unwrap().is_none());
    }

    #[test]
    fn mp_118_blocks_ineffective_adaptive_tier_and_allows_manual_decode_choice() {
        let (runtime, _control) = runtime_with_player();
        let (manifest, path) = temp_manifest("m28a-mp118");
        {
            let mut state = runtime.lock();
            let mut source = manifest;
            source.file_size = 1_000_000_000; // 1 GB over 100 s ≈ 80 Mbps
            state.media = Some(source);
            state.player_snapshot.duration_ms = Some(100_000);
        }
        // A 480p rendition that encodes larger than the efficient original.
        let huge = 1_250_000_000u64;
        let error = runtime
            .check_rendition_benefit(
                crate::media::quality::QualityTier::P480,
                crate::media::quality::SwitchJustification::BandwidthSaving,
                huge,
                100_000,
            )
            .expect_err("MP-118 rejects a larger rendition");
        assert!(
            error.contains("MP-QUALITY-118"),
            "error carries the issue code"
        );
        let repeated = runtime
            .check_rendition_benefit(
                crate::media::quality::QualityTier::P480,
                crate::media::quality::SwitchJustification::BandwidthSaving,
                huge,
                100_000,
            )
            .expect_err("a rejected tier is not encoded again");
        assert!(repeated.contains("MP-QUALITY-118"));
        // A manual decode-cost reduction is still allowed, with semantics.
        let manual = runtime
            .check_rendition_benefit(
                crate::media::quality::QualityTier::P480,
                crate::media::quality::SwitchJustification::ManualDecodeCost,
                huge,
                100_000,
            )
            .expect("manual decode-cost reduction allowed");
        assert!(manual
            .user_message
            .as_deref()
            .is_some_and(|message| message.contains("decode-cost")));
        // Oscillation guard: Original→P480→P720→P480 inside cooldown refuses.
        runtime.note_rendition_tier_applied(crate::media::quality::QualityTier::P480);
        runtime.note_rendition_tier_applied(crate::media::quality::QualityTier::P720);
        let oscillating = runtime
            .check_rendition_benefit(
                crate::media::quality::QualityTier::P480,
                crate::media::quality::SwitchJustification::ManualDecodeCost,
                400_000_000,
                100_000,
            )
            .expect_err("oscillation is refused");
        assert!(oscillating.contains("oscillate"));
        let _ = std::fs::remove_file(path);
    }
}
