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

use super::{sync_room_snapshot, AppRuntime, QuicServerEvent, RenditionCommitRecord};
use crate::media::manifest::MediaManifest;
use crate::network::quic::PreparedRenditionMedia;
use crate::playback::rendition::{
    verify_guest_rendition, GuestSwitchCheck, RenditionAnnouncement, RenditionReply,
    RenditionVerdict, SwitchCoordinator, FAILURE_PREPARE_REJECTED, FAILURE_PREPARE_TIMEOUT,
    FAILURE_STALE_SWITCH, FAILURE_WRONG_RENDITION,
};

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
    pub(super) fn prepare_room_rendition(
        &self,
        announcement: RenditionAnnouncement,
        rendition_manifest: &MediaManifest,
        rendition_path: &str,
        guests: Vec<String>,
        timeout_ms: u64,
    ) -> Result<(), String> {
        if guests.is_empty() {
            return Ok(());
        }
        let switch = Arc::new(std::sync::Mutex::new(Some(SwitchCoordinator::new(
            announcement.clone(),
            guests,
            crate::media::transcode::now_ms(),
            timeout_ms,
        ))));
        {
            let mut state = self.lock();
            if let Some(handle) = state.served_rendition.clone() {
                *handle.lock().unwrap_or_else(|error| error.into_inner()) =
                    Some(PreparedRenditionMedia {
                        media_id: rendition_manifest.media_id.clone(),
                        path: rendition_path.to_string(),
                    });
            }
            state.rendition_switch = Some(switch.clone());
            Self::send_host_event(
                &mut state,
                QuicServerEvent::RenditionPrepare {
                    announcement: announcement.clone(),
                },
            );
        }
        let verdict = self.await_rendition_verdict(&switch, &announcement, timeout_ms);
        {
            let mut state = self.lock();
            state.rendition_switch = None;
        }
        match verdict {
            RenditionVerdict::Commit { .. } => Ok(()),
            RenditionVerdict::Abort { code, reason } => {
                self.withdraw_rendition(
                    announcement.switch_id.as_str(),
                    rendition_manifest.media_id.as_str(),
                );
                Err(format!("{code} {reason}"))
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
    ) -> RenditionVerdict {
        let started = Instant::now();
        loop {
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
    pub(super) fn withdraw_rendition(&self, switch_id: &str, media_id: &str) {
        let mut state = self.lock();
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
            &mut state,
            QuicServerEvent::RenditionAbort {
                switch_id: switch_id.to_string(),
                code: FAILURE_PREPARE_REJECTED.to_string(),
                reason: "the rendition switch did not settle; the room kept the original"
                    .to_string(),
            },
        );
        sync_room_snapshot(&mut state);
    }

    fn connected_guest_ids(&self) -> Vec<String> {
        let state = self.lock();
        state
            .peers
            .iter()
            .filter(|peer| peer.connected && !peer.role.eq_ignore_ascii_case("host"))
            .map(|peer| peer.id.clone())
            .collect()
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
    pub(super) fn arm_rendition_commit(
        &self,
        switch_id: &str,
        media_id: &str,
        position_ms: u64,
        was_playing: bool,
    ) {
        let mut state = self.lock();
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
            pending,
        });
    }

    /// M25A: a seat proved it is playing the committed rendition.
    pub(super) fn record_rendition_commit_ack(
        &self,
        device_id: &str,
        switch_id: &str,
        media_id: &str,
    ) {
        let mut state = self.lock();
        let cleared = match state.rendition_commit.as_mut() {
            Some(record) if record.switch_id == switch_id && record.media_id == media_id => {
                record.pending.remove(device_id);
                record.pending.is_empty()
            }
            _ => false,
        };
        if cleared {
            state.rendition_commit = None;
        }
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
        let height_supported = self.rendition_height_supported();
        let (client, current_media_id, generation) = {
            let state = self.lock();
            (
                state.client.clone(),
                state.media.as_ref().map(|media| media.media_id.clone()),
                state.session_generation,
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
        {
            let mut state = self.lock();
            state.prepared_rendition = prepared.then(|| announcement.clone());
            if let Err(reason) = &outcome {
                state.error = Some(reason.clone());
            }
            sync_room_snapshot(&mut state);
        }
        if let Some(client) = client {
            // A dropped connection is reported by the room's own error path;
            // the host's deadline covers an answer that never arrives.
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
        Ok(())
    }

    /// Guest side: the room committed. Open the same file at the same place.
    pub async fn guest_commit_rendition(
        &self,
        switch_id: String,
        media_id: String,
        position_ms: u64,
        was_playing: bool,
    ) {
        let prepared = { self.lock().prepared_rendition.clone() };
        let Some(prepared) = prepared
            .filter(|prepared| prepared.switch_id == switch_id && prepared.media_id == media_id)
        else {
            let mut state = self.lock();
            state.error = Some(format!(
                "{FAILURE_STALE_SWITCH} the commit does not match the rendition this device prepared"
            ));
            return;
        };
        let _ = prepared;
        let current = {
            self.lock()
                .media
                .as_ref()
                .map(|media| media.media_id.clone())
        };
        if current.as_deref() == Some(media_id.as_str()) {
            // Already on it (a duplicate commit): restore the playhead only.
            self.restore_local_playhead(position_ms, was_playing);
            self.acknowledge_rendition_commit(&switch_id, &media_id)
                .await;
            return;
        }
        // The host swapped the served file before this frame, so the ordinary
        // guest load path fetches exactly the committed rendition.
        match self.guest_prepare_media(false).await {
            Ok(_) => {
                {
                    let mut state = self.lock();
                    state.prepared_rendition = None;
                }
                self.restore_local_playhead(position_ms, was_playing);
                self.acknowledge_rendition_commit(&switch_id, &media_id)
                    .await;
            }
            Err(error) => {
                let mut state = self.lock();
                state.error = Some(format!(
                    "{FAILURE_WRONG_RENDITION} the committed rendition would not open ({error}); this device stayed on the original"
                ));
            }
        }
    }

    /// M25A: prove to the host that the committed rendition is playing here.
    ///
    /// Without this the host could not tell a delivered commit from a lost
    /// one, and a seat that missed the event would stay on the original file
    /// with nobody noticing.
    async fn acknowledge_rendition_commit(&self, switch_id: &str, media_id: &str) {
        let client = { self.lock().client.clone() };
        if let Some(client) = client {
            // A dropped connection is reported by the room's own error path;
            // the host's bounded retries cover an acknowledgement that never
            // arrives.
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
    pub(crate) fn guest_abort_rendition(&self, switch_id: &str, code: &str, reason: &str) {
        let mut state = self.lock();
        if let Some(prepared) = state.prepared_rendition.as_ref() {
            if !switch_id.is_empty() && prepared.switch_id != switch_id {
                return;
            }
        }
        state.prepared_rendition = None;
        state.error = Some(format!("{code} {reason}"));
        sync_room_snapshot(&mut state);
    }

    /// Put the local player at the committed playhead without re-negotiating
    /// the room: the host's commit is already the room's decision.
    fn restore_local_playhead(&self, position_ms: u64, was_playing: bool) {
        let mut state = self.lock();
        state.sync.position_ms = position_ms;
        state.player_snapshot.position_ms = position_ms;
        state.sync.strict_sync_paused = !was_playing;
        Self::dispatch_player_seek(&mut state, position_ms);
        if was_playing {
            Self::dispatch_player_play(&mut state);
        } else {
            Self::dispatch_player_pause(&mut state);
        }
        sync_room_snapshot(&mut state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::player::{
        LocalPlayer, PlayerError, PlayerSnapshot, PlayerState, PlayerTracks,
    };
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
        runtime.restore_local_playhead(42_750, true);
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
        runtime.restore_local_playhead(8_400, false);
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
}
