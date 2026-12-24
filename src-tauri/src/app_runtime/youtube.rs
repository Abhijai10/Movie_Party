use super::*;
use crate::providers::{
    playback::{Action, Observation, Outcome, Report},
    selection::{ContentEvidence, ContentLoadingState, SelectionContext},
    youtube::embed::EmbedServer,
};

pub(super) const PREVIEW_PENDING: &str =
    "Play and pause the YouTube embed to confirm the video first.";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct YoutubeScope {
    pub room_id: String,
    pub generation: u64,
    pub video_id: String,
    pub selection: Option<SelectionContext>,
    pub expected_lease: Option<String>,
}
impl YoutubeScope {
    fn read(state: &AppRuntimeState) -> Option<Self> {
        let room = state.credentials.as_ref()?;
        let selected = AppRuntime::selected_provider(state).filter(|s| s.provider == "youtube");
        let (video_id, selection) = if let Some(v) = &state.youtube.proposed {
            (v.content_id.clone(), None)
        } else {
            let v = selected?;
            (v.content_id.clone(), Some(v.context()))
        };
        Some(Self {
            room_id: room.room_id.clone(),
            generation: state.session_generation,
            video_id,
            selection,
            expected_lease: state.youtube.lease.clone(),
        })
    }
    fn check(&self, state: &AppRuntimeState) -> Result<(), String> {
        if !state.privacy_mode && Self::read(state).as_ref() == Some(self) {
            Ok(())
        } else {
            Err("This YouTube selection or player is no longer current.".into())
        }
    }
}

#[derive(Default)]
pub(super) struct YoutubeState {
    pub enabled: bool,
    pub handoff: bool,
    pub chosen: bool,
    pub lease: Option<String>,
    pub server: Option<Arc<EmbedServer>>,
    pub seq: u64,
    pub serial: u64,
    pub last_seen: Option<Instant>,
    pub command: Option<EmbedCommand>,
    pub metadata: Option<YoutubeMetadata>,
    pub error: Option<u16>,
    pub proposed: Option<crate::providers::content::ContentIdentity>,
    // Local player evidence, never inferred from another participant's report
    // or a URL. Retained across a layout detachment of the same room source.
    verified_embed: Option<SelectionContext>,
    pub(super) managed_fallback: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct YoutubeMetadata {
    pub title: String,
    pub channel: String,
    pub thumbnail: String,
}
impl YoutubeMetadata {
    fn valid(&self) -> bool {
        !self.title.trim().is_empty()
            && self.title.len() <= 1200
            && self.channel.len() <= 500
            && !self.channel.chars().any(char::is_control)
            && url::Url::parse(&self.thumbnail).is_ok_and(|u| {
                u.scheme() == "https"
                    && u.host_str() == Some("i.ytimg.com")
                    && u.username().is_empty()
                    && u.password().is_none()
                    && self.thumbnail.len() < 2048
            })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmbedCommand {
    pub serial: u64,
    pub command_id: String,
    pub context: SelectionContext,
    pub operation_id: Option<String>,
    pub action: Action,
    pub target_ms: u64,
    pub generation: u64,
    pub expires_at_ms: u64,
    #[serde(skip)]
    pub(super) receipt: Option<crate::playback::runtime::AdapterReceipt>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YoutubeSnapshot {
    pub enabled: bool,
    pub chosen: bool,
    pub lease: Option<String>,
    pub command: Option<EmbedCommand>,
    pub metadata: Option<YoutubeMetadata>,
    pub error: Option<u16>,
    pub can_open_managed_fallback: bool,
    pub managed_fallback: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_video_id: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbedAttachment {
    pub url: String,
    pub origin: String,
    pub lease: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmbedEvent {
    pub lease: String,
    pub seq: u64,
    pub video_id: Option<String>,
    pub observed_at_ms: u64,
    pub player: Observation,
    pub playable: bool,
    pub metadata: Option<YoutubeMetadata>,
    pub error: Option<u16>,
    pub result: Option<EmbedResult>,
}
impl EmbedEvent {
    fn fresh(&self) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        self.observed_at_ms <= now.saturating_add(250)
            && now.saturating_sub(self.observed_at_ms) < 4000
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmbedResult {
    pub serial: u64,
    pub command_id: String,
    pub outcome: Outcome,
}

impl AppRuntime {
    fn invalidate_youtube_content(state: &mut AppRuntimeState) {
        let pause_peer = Self::is_host_role(state)
            && (matches!(
                state.room_state,
                RoomState::Playing | RoomState::Seeking | RoomState::Pausing
            ) || state.pending_operation_id.is_some()
                || state.provider_verifying.is_some());
        Self::invalidate_provider_content(state);
        if pause_peer {
            let position_ms = state.sync.position_ms;
            Self::send_host_event(
                state,
                QuicServerEvent::BufferLow {
                    position_ms,
                    buffer_ahead_ms: 0,
                },
            );
        }
    }
    pub(super) fn youtube_snapshot(state: &AppRuntimeState) -> Option<YoutubeSnapshot> {
        if state.youtube.proposed.is_none() {
            Self::selected_provider(state).filter(|s| s.provider == "youtube")?;
        }
        Some(YoutubeSnapshot {
            enabled: state.youtube.enabled
                && (!state.youtube.handoff || state.youtube.lease.is_some()),
            chosen: state.youtube.chosen,
            lease: state.youtube.lease.clone(),
            command: state.youtube.command.clone(),
            metadata: state.youtube.metadata.clone(),
            error: state.youtube.error,
            can_open_managed_fallback: Self::can_open_managed_youtube_fallback(state),
            managed_fallback: state.youtube.managed_fallback,
            preview_video_id: state
                .youtube
                .proposed
                .as_ref()
                .map(|identity| identity.content_id.clone()),
        })
    }
    fn can_open_managed_youtube_fallback(state: &AppRuntimeState) -> bool {
        !state.privacy_mode
            && !state.youtube.handoff
            && !state.youtube.managed_fallback
            && state.youtube.proposed.is_none()
            && state.provider.mode == "PROVIDER_SYNC"
            && Self::has_live_room(state)
            && matches!(state.youtube.error, Some(5 | 1001))
            && Self::selected_provider(state).is_some_and(|selection| {
                selection.provider == "youtube"
                    && state.youtube.verified_embed.as_ref() == Some(&selection.context())
            })
    }

    #[cfg(test)]
    pub fn youtube_driver(&self) -> Result<AppSnapshot, String> {
        let scope = YoutubeScope::read(&self.lock()).ok_or("No active video")?;
        self.switch_youtube_player(&scope, false)
    }
    pub fn youtube_driver_for(&self, scope: &YoutubeScope) -> Result<AppSnapshot, String> {
        self.switch_youtube_player(scope, false)
    }
    pub fn managed_youtube_for(&self, scope: &YoutubeScope) -> Result<AppSnapshot, String> {
        self.switch_youtube_player(scope, true)
    }

    #[cfg(test)]
    pub fn open_managed_youtube_fallback(
        &self,
        expected: &SelectionContext,
    ) -> Result<AppSnapshot, String> {
        let scope = YoutubeScope::read(&self.lock()).ok_or("No active video")?;
        if scope.selection.as_ref() != Some(expected) {
            return Err("The selected video changed.".into());
        }
        self.switch_youtube_player(&scope, true)
    }

    // This is never called as recovery or by a background observer to launch
    // Chromium. The external path requires a separate explicit local command.
    fn switch_youtube_player(
        &self,
        scope: &YoutubeScope,
        managed: bool,
    ) -> Result<AppSnapshot, String> {
        let enabled = !managed;
        let (selection, chrome, generation) = {
            let mut state = self.lock();
            scope.check(&state)?;
            let selection = Self::selected_provider(&state)
                .filter(|s| s.provider == "youtube")
                .ok_or("Choose a YouTube video first")?;
            if state.privacy_mode || state.youtube.handoff {
                return Err("The YouTube player cannot switch right now.".into());
            }
            if managed && !Self::can_open_managed_youtube_fallback(&state) {
                return Err("Managed Chromium is unavailable for this selection. Use the in-app player or open YouTube separately without sync.".into());
            }
            Self::invalidate_youtube_content(&mut state);
            if enabled {
                state
                    .playback
                    .stage_route(crate::playback::runtime::PlaybackRoute::YoutubeEmbed);
                state.youtube.enabled = true;
                state.youtube.lease = None;
                state.youtube.last_seen = None;
            }
            state.youtube.managed_fallback = false;
            state.youtube.handoff = true;
            state.youtube.chosen = true;
            state.youtube.command = None;
            if enabled {
                state.youtube.error = None;
            }
            bump_chrome_generation(&mut state);
            state.provider_companion_route = None;
            state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
            state.provider.state = if enabled {
                "OPENING · Preparing the in-app YouTube player".into()
            } else {
                "OPENING · Starting the optional managed Chromium window".into()
            };
            state.provider_open_attempt = if enabled {
                None
            } else {
                Some((selection.state_epoch.clone(), selection.host_sequence))
            };
            if !Self::is_host_role(&state) {
                state
                    .guest_provider
                    .observe(ContentLoadingState::Opening, None)
                    .ok();
            }
            (
                selection,
                state.chrome_session.take(),
                state.chrome_generation,
            )
        };
        // Intentional handoff, limited to the tracked Movie Party process tree.
        if let Some(mut chrome) = chrome {
            chrome.close_gracefully();
        }
        if !crate::providers::chrome::wait_for_session_shutdown(Duration::from_secs(8)) {
            self.youtube_handoff_failed(generation);
            return Err(
                "The managed browser is still stopping. Retry before opening another player."
                    .into(),
            );
        }
        if !enabled {
            {
                let state = self.lock();
                if state.chrome_generation != generation
                    || state.privacy_mode
                    || Self::selected_provider(&state).as_ref() != Some(&selection)
                {
                    drop(state);
                    self.youtube_handoff_failed(generation);
                    return Err("The room selection changed during fallback.".into());
                }
            }
            let launched = self
                .inner
                .room_browser_launcher
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .ok_or_else(|| "Managed Chrome launcher is unavailable".to_string())
                .and_then(|launcher| launcher("youtube", &selection.canonical_url));
            let session = match launched {
                Ok(session) => session,
                Err(error) => {
                    self.youtube_handoff_failed(generation);
                    return Err(error);
                }
            };
            let mut state = self.lock();
            if state.chrome_generation != generation
                || scope.check(&state).is_err()
                || Self::selected_provider(&state).as_ref() != Some(&selection)
            {
                drop(state);
                drop(session);
                self.youtube_handoff_failed(generation);
                return Err("The room selection changed during fallback.".into());
            }
            // Only retire the existing embed once the replacement browser exists and still belongs to this scope.
            state
                .playback
                .stage_route(crate::playback::runtime::PlaybackRoute::ManagedChromium);
            state.youtube.enabled = false;
            state.youtube.lease = None;
            state.youtube.last_seen = None;
            state.chrome_session = Some(session);
            state.youtube.managed_fallback = true;
            state.provider.state =
                "OPENING · Managed Chromium is open. Waiting for the current video to be verified."
                    .into();
        }
        let mut state = self.lock();
        if state.chrome_generation != generation
            || Self::selected_provider(&state).as_ref() != Some(&selection)
        {
            return Err("The selected content changed".into());
        }
        state.youtube.handoff = false;
        state.error = None;
        sync_room_snapshot(&mut state);
        drop(state);
        if !enabled {
            self.spawn_chrome_crash_watcher();
        }
        let snapshot = self.snapshot();
        self.inner.emit(snapshot.clone());
        Ok(snapshot)
    }
    fn youtube_handoff_failed(&self, generation: u64) {
        let mut state = self.lock();
        if state.chrome_generation != generation {
            return;
        }
        state.youtube.enabled = state.youtube.lease.is_some();
        state.youtube.managed_fallback = false;
        state.youtube.handoff = false;
        state.provider.readiness = crate::providers::sync::ProviderReadiness::Error;
        state.error=Some("Could not prepare the YouTube player. Retry the in-app player or open YouTube separately.".into());
        drop(state);
        self.inner.emit(self.snapshot());
    }
    pub(crate) async fn create_owned_youtube(
        &self,
        attempt: &creation_tx::OwnedPartyCreation,
        url: &str,
    ) -> Result<AppSnapshot, String> {
        let identity = crate::providers::content::parse_content("youtube", url)?;
        self.create_local_party_checked(
            None,
            false,
            None,
            None,
            Some(attempt),
            None,
            SupplementalRoomSource::Youtube(identity),
        )
        .await
    }

    /// The expected ID is not evidence. Only the current, paused public player
    /// with verified observations can publish through the existing authority.
    /// Optional oEmbed metadata is descriptive, not a prerequisite for playback.
    pub fn youtube_preflight_event(&self, event: EmbedEvent) -> Result<AppSnapshot, String> {
        let mut state = self.lock();
        if !event.fresh() {
            return Err("YouTube preview observation expired.".into());
        }
        let identity = state.youtube.proposed.clone().ok_or("No YouTube preview")?;
        if !Self::is_host_role(&state)
            || !Self::has_live_room(&state)
            || !state.youtube.enabled
            || state.youtube.lease.as_deref() != Some(&event.lease)
            || event.seq <= state.youtube.seq
        {
            return Err("Stale YouTube preview".into());
        }
        state.youtube.seq = event.seq;
        state.youtube.last_seen = Some(Instant::now());
        if let Some(error) = event.error {
            if ![2, 5, 100, 101, 150, 153, 1000, 1001].contains(&error) {
                return Err("Unknown YouTube error".into());
            }
            state.youtube.error = Some(error);
            return Ok(snapshot_from_state(&state));
        }
        if event.video_id.as_deref() != Some(&identity.content_id)
            || !event.playable
            || !event.player.ready()
            || !event.player.paused
            || event.player.ended
            || event.player.seeking
            || event.player.duration_ms == 0
            || event.player.position_ms > event.player.duration_ms
        {
            return Ok(snapshot_from_state(&state));
        }
        let meta = event.metadata.filter(YoutubeMetadata::valid);
        let evidence = ContentEvidence {
            title: meta
                .as_ref()
                .map_or_else(|| "YouTube video".to_string(), |meta| meta.title.clone()),
            duration_ms: event.player.duration_ms,
            player_content_id: event.video_id,
        };
        let tab = crate::providers::content::ContentTab {
            player: Some(event.player),
            selection_key: "youtube-preview".into(),
            target_id: "youtube-iframe".into(),
            title: evidence.title.clone(),
            identity: Some(identity),
            thumbnail_url: meta.as_ref().map(|meta| meta.thumbnail.clone()),
            document_id: event.lease,
            focused: true,
            visible: true,
            playback_ready: true,
            evidence: Some(evidence),
            issue: None,
        };
        Self::publish_provider_tab_locked(&mut state, tab)?;
        state.youtube.proposed = None;
        state.youtube.error = None;
        state.youtube.verified_embed = Self::selected_provider(&state).map(|entry| entry.context());
        state.youtube.metadata = meta;
        state.error = None;
        Ok(snapshot_from_state(&state))
    }

    pub(super) fn reset_youtube_source(
        state: &mut AppRuntimeState,
        enable_embed: bool,
    ) -> Option<crate::providers::session::OwnedProviderSession> {
        state.youtube.verified_embed = None;
        state.youtube.managed_fallback = false;
        state.youtube.handoff = false;
        state.youtube.enabled = enable_embed;
        state.youtube.chosen = enable_embed;
        state.youtube.lease = None;
        state.youtube.last_seen = None;
        state.youtube.metadata = None;
        state.youtube.error = None;
        bump_chrome_generation(state);
        state.chrome_session.take()
    }

    #[cfg(test)]
    pub fn youtube_attach(&self) -> Result<EmbedAttachment, String> {
        let scope = YoutubeScope::read(&self.lock()).ok_or("No selected video")?;
        self.youtube_attach_for(&scope)
    }
    pub fn youtube_attach_for(&self, scope: &YoutubeScope) -> Result<EmbedAttachment, String> {
        let mut state = self.lock();
        scope.check(&state)?;
        let video_id = state
            .youtube
            .proposed
            .as_ref()
            .map(|identity| identity.content_id.clone())
            .or_else(|| {
                Self::selected_provider(&state)
                    .filter(|s| s.provider == "youtube")
                    .map(|s| s.content_id)
            })
            .ok_or("No selected YouTube content")?;
        if !state.youtube.enabled || state.youtube.handoff {
            return Err("The in-app player is not active".into());
        }
        if state.youtube.server.is_none() {
            state.youtube.server = Some(Arc::new(EmbedServer::start()?));
        }
        Self::invalidate_youtube_content(&mut state);
        state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
        if !Self::is_host_role(&state) {
            state
                .guest_provider
                .observe(ContentLoadingState::Opening, None)
                .ok();
        }
        let lease = Uuid::now_v7().to_string();
        state.youtube.lease = Some(lease.clone());
        state.youtube.seq = 0;
        state.youtube.last_seen = Some(Instant::now());
        state.youtube.command = None;
        state.youtube.metadata = None;
        state.youtube.error = None;
        let server = state.youtube.server.as_ref().unwrap();
        let mut url = url::Url::parse(&server.page).map_err(|_| "Invalid local player origin")?;
        url.set_fragment(Some(&format!("video={}&lease={}", video_id, lease)));
        Ok(EmbedAttachment {
            url: url.to_string(),
            origin: server.origin.clone(),
            lease,
        })
    }
    pub fn youtube_detach(&self, lease: &str) -> Result<(), String> {
        let mut state = self.lock();
        if state.youtube.lease.as_deref() != Some(lease) {
            return Ok(());
        }
        state.youtube.lease = None;
        state.youtube.last_seen = None;
        Self::invalidate_youtube_content(&mut state);
        state.provider.readiness = crate::providers::sync::ProviderReadiness::Unavailable;
        if !Self::is_host_role(&state) {
            state
                .guest_provider
                .observe(ContentLoadingState::Opening, None)
                .ok();
        }
        Ok(())
    }
    pub(super) fn queue_youtube_command(
        &self,
        action: Action,
        target_ms: u64,
        operation_id: Option<String>,
    ) -> bool {
        self.queue_youtube_command_with_receipt(action, target_ms, operation_id, None)
    }

    pub(super) fn queue_youtube_command_with_receipt(
        &self,
        action: Action,
        target_ms: u64,
        operation_id: Option<String>,
        receipt: Option<crate::playback::runtime::AdapterReceipt>,
    ) -> bool {
        let mut state = self.lock();
        if !state.youtube.enabled
            || receipt.is_some_and(|receipt| {
                !state.playback.is_pending(receipt)
                    || state.last_committed_operation_id.as_ref() != operation_id.as_ref()
            })
        {
            return false;
        }
        let Some(selection) = Self::selected_provider(&state) else {
            return false;
        };
        if operation_id.is_none()
            && state
                .youtube
                .command
                .as_ref()
                .is_some_and(|c| c.action == Action::Pause && c.operation_id.is_none())
        {
            return true;
        }
        if let Some(old) = state
            .youtube
            .command
            .as_ref()
            .and_then(|command| command.receipt)
        {
            state
                .playback
                .finish_receipt(old, crate::playback::contract::CommandOutcome::Superseded);
        }
        state.youtube.serial = state.youtube.serial.saturating_add(1);
        state.youtube.command = Some(EmbedCommand {
            command_id: Uuid::now_v7().to_string(),
            serial: state.youtube.serial,
            context: selection.context(),
            operation_id,
            action,
            target_ms,
            generation: state.session_generation,
            receipt,
            expires_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64
                + 500,
        });
        drop(state);
        self.inner.emit(self.snapshot());
        true
    }
    pub(super) fn check_youtube_health(&self) {
        let snapshot = {
            let mut state = self.lock();
            let expired = state.youtube.command.as_ref().is_some_and(|command| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis();
                now > u128::from(command.expires_at_ms)
            });
            if expired {
                if let Some(command) = state.youtube.command.take() {
                    if let Some(receipt) = command.receipt {
                        state.playback.finish_receipt(
                            receipt,
                            crate::playback::contract::CommandOutcome::TimedOut,
                        );
                    }
                }
                Self::invalidate_youtube_content(&mut state);
                Self::set_provider_selection_error(&mut state, "Could not confirm the in-app player command in time. Recheck playback before resuming.".into());
            }
            if !expired
                && (!state.youtube.enabled
                    || state
                        .youtube
                        .last_seen
                        .is_none_or(|t| t.elapsed() <= Duration::from_secs(4)))
            {
                return;
            }
            if !expired {
                state.youtube.last_seen = None;
                // A stalled/disconnected iframe does not erase an explicit
                // provider denial. Those failures must remain manual-only.
                if matches!(state.youtube.error, None | Some(5 | 1001)) {
                    state.youtube.error = Some(1001);
                }
                state.playback.cancel_pending();
                state.youtube.command = None;
                Self::set_provider_selection_error(
                &mut state,
                "The in-app player stopped responding. Retry the player or open YouTube separately."
                    .into(),
            );
            }
            snapshot_from_state(&state)
        };
        self.inner.emit(snapshot);
    }

    fn embed_event_is_current(
        state: &AppRuntimeState,
        lease: &str,
        seq: u64,
        context: &SelectionContext,
    ) -> bool {
        state.youtube.enabled
            && !state.youtube.handoff
            && state.youtube.lease.as_deref() == Some(lease)
            && state.youtube.seq == seq
            && Self::selected_provider(state)
                .is_some_and(|selection| selection.context() == *context)
    }

    pub fn youtube_event(
        &self,
        context: SelectionContext,
        event: EmbedEvent,
    ) -> Result<AppSnapshot, String> {
        if !event.fresh() {
            return Err("YouTube observation expired; waiting for a new measurement.".into());
        }
        if event.result.is_some() {
            // A renderer may return after suspension before the periodic health tick.
            // Never convert an expired native ticket into a successful receipt.
            let late = {
                let s = self.lock();
                s.youtube.lease.as_deref() == Some(&event.lease)
                    && s.youtube.command.as_ref().is_some_and(|c| {
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis()
                            > u128::from(c.expires_at_ms)
                    })
            };
            if late {
                self.check_youtube_health();
                return Err("The YouTube playback command expired.".into());
            }
        }
        let (selection, command) = {
            let mut state = self.lock();
            let selection = Self::selected_provider(&state).ok_or("No selected content")?;
            if !state.youtube.enabled
                || state.youtube.handoff
                || state.youtube.lease.as_deref() != Some(&event.lease)
                || selection.context() != context
                || event.seq <= state.youtube.seq
            {
                return Err("Stale YouTube player event".into());
            }
            state.youtube.seq = event.seq;
            state.youtube.last_seen = Some(Instant::now());
            if let Some(error) = event.error {
                if ![2, 5, 100, 101, 150, 153, 1000, 1001].contains(&error) {
                    return Err("Unknown YouTube error".into());
                }
                state.youtube.error = Some(error);
                if matches!(error, 2 | 100 | 101 | 150 | 153) {
                    state.youtube.verified_embed = None;
                }
                state.provider_gesture_required = error == 1000;
                state.error=Some(if error==1000 {"Click the YouTube play button to enable playback, then retry Ready."}else if error==100 {"This video is unavailable: it may be private, removed, age-restricted or not available in this region. Open YouTube separately or choose another video."}else{"YouTube could not play this embed. Open YouTube separately or choose another video."}.into());
                state.provider.readiness = crate::providers::sync::ProviderReadiness::Error;
                Self::invalidate_youtube_content(&mut state);
                state.room_state = RoomState::Buffering;
                if !Self::is_host_role(&state) {
                    state
                        .guest_provider
                        .observe(ContentLoadingState::Error, None)
                        .ok();
                }
                return Ok(snapshot_from_state(&state));
            }
            if event.video_id.as_deref() != Some(&selection.content_id)
                || !selection.evidence.matches(
                    &ContentEvidence {
                        title: selection.title.clone(),
                        duration_ms: event.player.duration_ms,
                        player_content_id: event.video_id.clone(),
                    },
                    "youtube",
                    &selection.content_id,
                )
            {
                Self::invalidate_youtube_content(&mut state);
                state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
                if !Self::is_host_role(&state) {
                    state
                        .guest_provider
                        .observe(ContentLoadingState::Opening, None)
                        .ok();
                }
                return Err("The IFrame player has not confirmed the selected video yet".into());
            }
            if let Some(metadata) = event.metadata.clone().filter(YoutubeMetadata::valid) {
                state.youtube.metadata = Some(metadata);
            }
            if event.playable && event.player.ready() {
                state.youtube.error = None;
            }
            (selection, state.youtube.command.clone())
        };
        let identity =
            crate::providers::content::parse_content("youtube", &selection.canonical_url)?;
        let tab = crate::providers::content::ContentTab {
            player: Some(event.player.clone()),
            selection_key: "iframe".into(),
            target_id: "youtube-iframe".into(),
            title: selection.title.clone(),
            identity: Some(identity),
            thumbnail_url: None,
            document_id: event.lease.clone(),
            focused: true,
            visible: true,
            playback_ready: event.playable && event.player.ready(),
            evidence: Some(selection.evidence.clone()),
            issue: None,
        };
        let current = |state: &AppRuntimeState| {
            Self::embed_event_is_current(state, &event.lease, event.seq, &context)
        };
        let healthy = self.observe_provider_health_if(std::slice::from_ref(&tab), current);
        if healthy {
            let mut state = self.lock();
            if !current(&state) {
                return Err("Stale YouTube player event".into());
            }
            if tab.playback_ready {
                state.youtube.verified_embed = Some(context.clone());
            }
            if Self::is_host_role(&state) {
                state.provider.readiness = if tab.playback_ready {
                    crate::providers::sync::ProviderReadiness::PlaybackReady
                } else {
                    crate::providers::sync::ProviderReadiness::Navigating
                };
                state.provider.state=if tab.playback_ready {"PLAYBACK_READY · YouTube video confirmed"}else{"CONTENT_CONFIRMED · Click play on YouTube once to prepare, then pause and mark Ready"}.into();
            } else {
                drop(state);
                self.apply_guest_provider_observation_if(vec![tab], current);
            }
        }
        if let (Some(result), Some(command)) = (event.result, command) {
            let matched = {
                let mut state = self.lock();
                let matched = current(&state)
                    && result.serial == command.serial
                    && result.command_id == command.command_id
                    && command.context == selection.context()
                    && command.generation == state.session_generation
                    && state.youtube.lease.as_deref() == Some(&event.lease)
                    && state
                        .youtube
                        .command
                        .as_ref()
                        .is_some_and(|active| active.serial == command.serial)
                    && Self::selected_provider(&state).as_ref() == Some(&selection);
                if matched {
                    state.youtube.command = None;
                    if command.operation_id.is_none()
                        && (result.outcome != Outcome::Applied || !event.player.paused)
                    {
                        state.error=Some("Movie Party could not confirm a pause in YouTube. Pause the video manually before continuing.".into());
                        state.provider.readiness = crate::providers::sync::ProviderReadiness::Error;
                    }
                }
                matched
            };
            if matched {
                if let Some(id) = command.operation_id {
                    let outcome = if result.outcome == Outcome::Applied
                        && !event.player.verifies(command.action, command.target_ms)
                    {
                        Outcome::Rejected
                    } else {
                        result.outcome
                    };
                    self.complete_provider_report(
                        &selection,
                        command.generation,
                        command.receipt.map(|adapter| {
                            super::provider_playback::SelectedPlaybackReceipt {
                                adapter,
                                browser_generation: None,
                            }
                        }),
                        Report {
                            context: selection.context(),
                            operation_id: id,
                            action: command.action,
                            outcome,
                            position_ms: event.player.position_ms,
                        },
                    )?;
                }
            }
        }
        let snapshot = self.snapshot();
        self.inner.emit(snapshot.clone());
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn host() -> AppRuntime {
        host_with_duration(90_000)
    }
    fn host_with_duration(duration_ms: u64) -> AppRuntime {
        let runtime = AppRuntime::new();
        let credentials = RoomCredentials::generate();
        {
            let mut s = runtime.lock();
            s.credentials = Some(credentials.clone());
            s.provider.mode = "PROVIDER_SYNC".into();
            s.provider.provider_id = Some("youtube".into());
            s.youtube.enabled = true;
            s.youtube.chosen = true;
            s.provider_room
                .lock()
                .unwrap()
                .publish(
                    &credentials.room_id,
                    &crate::providers::content::parse_content(
                        "youtube",
                        "https://www.youtube.com/watch?v=abcdefghijk",
                    )
                    .unwrap(),
                    ContentEvidence {
                        title: "Fixture".into(),
                        duration_ms,
                        player_content_id: Some("abcdefghijk".into()),
                    },
                )
                .unwrap();
        }
        runtime
    }
    fn event(lease: &str, seq: u64) -> EmbedEvent {
        EmbedEvent {
            lease: lease.into(),
            observed_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            seq,
            video_id: Some("abcdefghijk".into()),
            player: Observation {
                position_ms: 1000,
                duration_ms: 90000,
                buffer_ms: 30000,
                ready_state: 4,
                paused: true,
                ended: false,
                seeking: false,
            },
            playable: true,
            metadata: None,
            error: None,
            result: None,
        }
    }
    fn context(r: &AppRuntime) -> SelectionContext {
        AppRuntime::selected_provider(&r.lock()).unwrap().context()
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn p3_public_youtube_link_publishes_only_observed_embed_without_browser() {
        let _network = super::super::tests::loopback_env_lock().lock().await;
        struct Fixture {
            root: PathBuf,
            old_loopback: Option<std::ffi::OsString>,
        }
        impl Drop for Fixture {
            fn drop(&mut self) {
                if let Some(prior) = self.old_loopback.take() {
                    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", prior);
                } else {
                    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
                }
                let _ = std::fs::remove_dir_all(&self.root);
            }
        }
        let fixture = Fixture {
            root: std::env::temp_dir().join(format!("mp-p3-youtube-{}", Uuid::now_v7())),
            old_loopback: std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK"),
        };
        std::fs::create_dir_all(&fixture.root).unwrap();
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        let runtime = |role: &str| {
            let runtime = AppRuntime::new_with_key_store_for_test(Arc::new(
                crate::secure::FakeKeyStore::new(),
            ));
            runtime.init_db_at_path(&fixture.root.join(format!("{role}.sqlite3")));
            runtime.init_cache_root_for_test(fixture.root.join(role));
            runtime.set_room_browser_launcher(Arc::new(|_, _| {
                panic!("Public in-app creation must not launch a browser")
            }));
            runtime
        };
        let host = runtime("host");
        let guest = runtime("guest");
        let attempt = host
            .begin_owned_creation("123451234512345123451234512345ab")
            .unwrap();
        assert!(host
            .create_owned_youtube(&attempt, "https://www.netflix.com/watch/12345678")
            .await
            .is_err());
        let draft = host
            .create_owned_youtube(&attempt, "https://youtu.be/abcdefghijk")
            .await
            .unwrap();
        assert!(draft.room.invite_code.is_some());
        let draft = host
            .complete_owned_creation("123451234512345123451234512345ab")
            .unwrap();
        assert_eq!(draft.screen, "LOBBY");
        assert_eq!(
            draft.youtube.unwrap().preview_video_id.as_deref(),
            Some("abcdefghijk")
        );
        assert!(draft.provider_content.is_none());
        assert_eq!(host.set_ready().screen, "LOBBY");
        assert_eq!(host.enter_cinema().screen, "LOBBY");
        assert!(host.host_play().sync.pending_operation.is_none());
        guest
            .join_party(draft.room.invite_code.unwrap())
            .await
            .unwrap();
        assert!(
            guest.snapshot().provider_content.is_none()
                && !guest.snapshot().participants[0].media_ready
        );
        host.send_chat_message("Waiting for the exact public video".into())
            .await
            .unwrap();

        let old_lease = host.youtube_attach().unwrap();
        let preview = host.youtube_attach().unwrap();
        assert!(preview.origin.starts_with("http://127.0.0.1:"));
        assert!(host
            .youtube_preflight_event(event(&old_lease.lease, 1))
            .is_err());
        let mut unavailable = event(&preview.lease, 1);
        unavailable.error = Some(153);
        let unavailable = host.youtube_preflight_event(unavailable).unwrap();
        assert_eq!(unavailable.youtube.unwrap().error, Some(153));
        assert!(unavailable.provider_content.is_none());

        let evidence = |seq| {
            let mut e = event(&preview.lease, seq);
            e.metadata = Some(YoutubeMetadata {
                title: "Observed public fixture".into(),
                channel: "Movie Party fixture".into(),
                thumbnail: "https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg".into(),
            });
            e
        };
        let mut wrong = evidence(2);
        wrong.video_id = Some("dQw4w9WgXcQ".into());
        assert!(host
            .youtube_preflight_event(wrong)
            .unwrap()
            .provider_content
            .is_none());
        let mut playing = evidence(3);
        playing.player.paused = false;
        assert!(host
            .youtube_preflight_event(playing)
            .unwrap()
            .provider_content
            .is_none());
        let mut live = evidence(4);
        live.player.duration_ms = 0;
        assert!(host
            .youtube_preflight_event(live)
            .unwrap()
            .provider_content
            .is_none());
        // oEmbed is optional for display. Only the real player's current,
        // exact, playable, paused observation may settle without it.
        let settled = host
            .youtube_preflight_event(event(&preview.lease, 5))
            .unwrap();
        assert_eq!(settled.screen, "LOBBY");
        assert!(settled.youtube.unwrap().preview_video_id.is_none());
        let chosen = settled.provider_content.unwrap().selection.unwrap();
        assert_eq!(chosen.content_id, "abcdefghijk");
        assert_eq!(chosen.title, "YouTube video");
        assert!(host.youtube_preflight_event(evidence(6)).is_err());

        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                let peer = guest.snapshot();
                if peer
                    .provider_content
                    .as_ref()
                    .and_then(|p| p.selection.as_ref())
                    == Some(&chosen)
                    && peer
                        .chat
                        .iter()
                        .any(|line| line.body == "Waiting for the exact public video")
                {
                    assert!(!peer.participants[0].media_ready);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        guest.leave_party();
        host.leave_party();
        assert!(host.youtube_preflight_event(evidence(6)).is_err());
    }

    #[test]
    fn disabled_player_and_local_room_cannot_attach() {
        let r = AppRuntime::new();
        assert!(r.youtube_attach().is_err());
        assert!(r.youtube_driver().is_err());
        let r = host();
        r.lock().youtube.enabled = false;
        assert!(r.youtube_attach().is_err());
    }
    #[test]
    fn replacement_lease_rejects_old_events_and_detach() {
        let r = host();
        let first = r.youtube_attach().unwrap();
        let second = r.youtube_attach().unwrap();
        assert_ne!(first.lease, second.lease);
        r.youtube_detach(&first.lease).unwrap();
        assert_eq!(
            r.lock().youtube.lease.as_deref(),
            Some(second.lease.as_str())
        );
        assert!(r
            .youtube_event(context(&r), event(&first.lease, 1))
            .is_err());
        r.youtube_detach(&second.lease).unwrap();
        assert!(r.lock().youtube.lease.is_none());
    }
    #[test]
    fn content_identity_epoch_and_sequence_are_required() {
        let r = host();
        let a = r.youtube_attach().unwrap();
        let c = context(&r);
        let mut wrong = event(&a.lease, 1);
        wrong.video_id = Some("wrongwrong1".into());
        assert!(r.youtube_event(c.clone(), wrong).is_err());
        let mut stale = c.clone();
        stale.content_revision += 1;
        assert!(r.youtube_event(stale, event(&a.lease, 2)).is_err());
        assert!(r.youtube_event(c.clone(), event(&a.lease, 2)).is_ok());
        assert!(r.youtube_event(c, event(&a.lease, 2)).is_err());
    }
    #[test]
    fn homepage_or_cued_only_player_is_never_ready() {
        let r = host();
        let a = r.youtube_attach().unwrap();
        let mut e = event(&a.lease, 1);
        e.playable = false;
        e.player.ready_state = 2;
        let s = r.youtube_event(context(&r), e).unwrap();
        assert_ne!(
            s.provider.readiness,
            crate::providers::sync::ProviderReadiness::PlaybackReady
        );
    }
    #[test]
    fn live_edge_reaches_playback_ready_without_a_duration() {
        // The official player reports elapsed-stream time and no duration for
        // a live edge. It is the confirmed video, so the route becomes ready,
        // and a play command is applied without seeking a live position.
        let r = host_with_duration(0);
        let a = r.youtube_attach().unwrap();
        let mut e = event(&a.lease, 1);
        e.player.duration_ms = 0;
        e.player.position_ms = 42_000;
        e.player.buffer_ms = 0;
        let s = r.youtube_event(context(&r), e).unwrap();
        assert_eq!(
            s.provider.readiness,
            crate::providers::sync::ProviderReadiness::PlaybackReady
        );
        assert!(r.lock().youtube.error.is_none());
        assert!(r.queue_youtube_command(Action::Play, 42_500, None));
    }
    #[test]
    fn an_advertisement_on_the_same_video_does_not_lose_the_room() {
        // An ad shortens the reported duration. The player still confirms the
        // selected id, so the room keeps its readiness instead of treating the
        // ad as a different film.
        let r = host();
        let a = r.youtube_attach().unwrap();
        r.youtube_event(context(&r), event(&a.lease, 1)).unwrap();
        let mut ad = event(&a.lease, 2);
        ad.player.duration_ms = 30_000;
        ad.playable = false;
        ad.player.ready_state = 2;
        r.youtube_event(context(&r), ad).unwrap();
        assert!(r.lock().youtube.error.is_none());
        assert_eq!(
            r.lock().provider.readiness,
            crate::providers::sync::ProviderReadiness::Navigating
        );
        let mut back = event(&a.lease, 3);
        back.player.position_ms = 2000;
        let s = r.youtube_event(context(&r), back).unwrap();
        assert_eq!(
            s.provider.readiness,
            crate::providers::sync::ProviderReadiness::PlaybackReady
        );
    }
    #[test]
    fn embed_errors_are_explicit_and_retry_clears_them() {
        for code in [2, 5, 100, 101, 150, 153, 1000, 1001] {
            let r = host();
            let a = r.youtube_attach().unwrap();
            let mut e = event(&a.lease, 1);
            e.error = Some(code);
            r.youtube_event(context(&r), e).unwrap();
            assert_eq!(r.lock().youtube.error, Some(code));
            r.youtube_attach().unwrap();
            assert_eq!(r.lock().youtube.error, None);
        }
    }
    #[test]
    fn rejected_recovery_pause_is_visible() {
        let r = host();
        let a = r.youtube_attach().unwrap();
        assert!(r.queue_youtube_command(Action::Pause, 1000, None));
        let serial = r.lock().youtube.command.as_ref().unwrap().serial;
        let mut e = event(&a.lease, 1);
        e.result = Some(EmbedResult {
            serial,
            command_id: r
                .lock()
                .youtube
                .command
                .as_ref()
                .unwrap()
                .command_id
                .clone(),
            outcome: Outcome::Rejected,
        });
        r.youtube_event(context(&r), e).unwrap();
        assert!(r.lock().error.as_ref().unwrap().contains("pause"));
    }
    #[test]
    fn stale_result_cannot_clear_current_command() {
        let r = host();
        let a = r.youtube_attach().unwrap();
        r.queue_youtube_command(Action::Seek, 5000, None);
        let serial = r.lock().youtube.command.as_ref().unwrap().serial;
        let mut e = event(&a.lease, 1);
        e.result = Some(EmbedResult {
            serial: serial + 1,
            command_id: "unknown".into(),
            outcome: Outcome::Applied,
        });
        r.youtube_event(context(&r), e).unwrap();
        assert_eq!(r.lock().youtube.command.as_ref().unwrap().serial, serial);
    }
    fn bind_fixture_invitation(r: &AppRuntime) {
        let mut state = r.lock();
        if state.invite.is_some() || state.host_session.is_some() || state.client.is_some() {
            return;
        }
        let creds = state.credentials.as_ref().unwrap();
        state.invite = Some(room::MoviePartyInvite {
            v: 1,
            protocol_major: crate::protocol::ENVELOPE_V_MAJOR,
            protocol_minor: crate::protocol::ENVELOPE_V_MINOR,
            room_id: creds.room_id.clone(),
            join_secret: creds.join_secret.clone(),
            host_device_id: "fallback-fixture".into(),
            host_ip: "127.0.0.1".into(),
            host_port: 1,
            server_certificate_fingerprint: String::new(),
            expires_at_ms: i64::MAX,
        });
    }

    fn ready_then_lost(r: &AppRuntime) -> SelectionContext {
        bind_fixture_invitation(r);
        let selection = context(r);
        let a = r.youtube_attach().unwrap();
        r.youtube_event(selection.clone(), event(&a.lease, 1))
            .unwrap();
        assert!(!r.snapshot().youtube.unwrap().can_open_managed_fallback);
        let mut lost = event(&a.lease, 2);
        lost.error = Some(5);
        r.youtube_event(selection.clone(), lost).unwrap();
        assert!(r.snapshot().youtube.unwrap().can_open_managed_fallback);
        selection
    }

    #[test]
    fn p15_fallback_refuses_stale_room_privacy_and_provider_denial_without_opening() {
        let r = host();
        bind_fixture_invitation(&r);
        r.set_room_browser_launcher(Arc::new(|_, _| panic!("no user-approved live fallback")));
        let selection = context(&r);
        let frame = r.youtube_attach().unwrap();
        let mut first = event(&frame.lease, 1);
        first.error = Some(5);
        r.youtube_event(selection.clone(), first).unwrap();
        assert!(
            r.open_managed_youtube_fallback(&selection).is_err(),
            "host evidence alone does not prove playable on this device"
        );
        assert!(r.lock().youtube.enabled);

        let selection = ready_then_lost(&r);
        let mut stale = selection.clone();
        stale.content_revision += 1;
        assert!(r.open_managed_youtube_fallback(&stale).is_err());
        r.lock().privacy_mode = true;
        assert!(r.open_managed_youtube_fallback(&selection).is_err());
        r.lock().privacy_mode = false;
        let lease = r.lock().youtube.lease.clone().unwrap();
        let mut denial = event(&lease, 3);
        denial.error = Some(150);
        r.youtube_event(selection.clone(), denial).unwrap();
        r.lock().youtube.last_seen = Some(Instant::now() - Duration::from_secs(5));
        r.check_youtube_health();
        assert_eq!(r.snapshot().youtube.unwrap().error, Some(150));
        assert!(r.open_managed_youtube_fallback(&selection).is_err());
        let replacement = r.youtube_attach().unwrap();
        let mut lost = event(&replacement.lease, 1);
        lost.error = Some(5);
        r.youtube_event(selection.clone(), lost).unwrap();
        assert!(
            r.open_managed_youtube_fallback(&selection).is_err(),
            "retrying the embed does not turn a previous denial into compatibility consent"
        );
        r.leave_party();
        assert!(r.open_managed_youtube_fallback(&selection).is_err());
    }

    #[derive(Debug)]
    struct OwnedFixturePlayer(Arc<std::sync::atomic::AtomicUsize>);
    impl crate::providers::session::ProviderSession for OwnedFixturePlayer {
        fn is_alive(&mut self) -> bool {
            true
        }
        fn close_gracefully(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        fn content_tabs(
            &self,
            _: &str,
        ) -> Result<
            Vec<crate::providers::content::ContentTab>,
            crate::providers::chrome::ManagedChromeError,
        > {
            Ok(Vec::new())
        }
        fn pin_content_target(&self, _: Option<&crate::providers::content::ContentTab>) {}
        fn focus_content(
            &self,
            _: &str,
        ) -> Result<(), crate::providers::chrome::ManagedChromeError> {
            panic!("no unverified fixture player can be focused");
        }
        fn open_destination(&self, _: &str, _: &str, _: bool) -> Result<(), String> {
            panic!("the existing fallback cannot navigate to a newer selection");
        }
        fn execute_playback(
            &self,
            _: Option<crate::providers::sync::ProviderId>,
            _: Option<&str>,
            _: crate::providers::sync::ProviderSyncAction,
        ) -> Result<(), crate::providers::sync::ProviderRuntimeError> {
            panic!("opening a browser is not a playback acknowledgement");
        }
        fn legacy_page(
            &self,
        ) -> Result<
            crate::providers::chrome::CdpPageSession,
            crate::providers::chrome::ManagedChromeError,
        > {
            panic!("no live browser");
        }
        fn legacy_target(
            &self,
            _: &str,
        ) -> Result<
            crate::providers::chrome::CdpPageSession,
            crate::providers::chrome::ManagedChromeError,
        > {
            panic!("no live browser");
        }
    }

    #[test]
    fn p15_owned_window_switch_preserves_room_and_chat_without_faking_browser_ready() {
        let r = host();
        let selection = ready_then_lost(&r);
        let room = r.snapshot().room.room_id.clone();
        r.host_send_chat("Keep this message during playback recovery".into())
            .unwrap();
        let closes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let launches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let opens = launches.clone();
        let retires = closes.clone();
        r.set_room_browser_launcher(Arc::new(move |provider, url| {
            assert_eq!(provider, "youtube");
            assert_eq!(url, "https://www.youtube.com/watch?v=abcdefghijk");
            opens.fetch_add(1, Ordering::Relaxed);
            Ok(Box::new(OwnedFixturePlayer(retires.clone())))
        }));
        let out = r.open_managed_youtube_fallback(&selection).unwrap();
        assert_eq!(out.room.room_id, room);
        assert_eq!(
            out.chat.last().unwrap().body,
            "Keep this message during playback recovery"
        );
        assert!(!out.participants[0].media_ready);
        assert!(out
            .provider_content
            .as_ref()
            .unwrap()
            .playback_phase
            .is_none());
        assert_eq!(
            r.lock().playback.route(),
            Some(crate::playback::runtime::PlaybackRoute::ManagedChromium)
        );
        assert!(out.youtube.unwrap().managed_fallback);
        assert!(r.open_managed_youtube_fallback(&selection).is_err());
        assert_eq!(launches.load(Ordering::Relaxed), 1);
        let restored = r.youtube_driver().unwrap();
        assert_eq!(restored.room.room_id, room);
        assert_eq!(restored.chat.len(), 1);
        assert!(restored.youtube.unwrap().enabled);
        assert_eq!(
            r.lock().playback.route(),
            Some(crate::playback::runtime::PlaybackRoute::YoutubeEmbed)
        );
        assert_eq!(closes.load(Ordering::Relaxed), 1);
        assert!(!r.snapshot().youtube.unwrap().can_open_managed_fallback);
        r.leave_party();
    }

    #[tokio::test]
    async fn p15_guest_title_replacement_retires_fallback_without_opening_or_reusing_it() {
        use crate::providers::{content::parse_content, selection::ProviderRoomAuthority};
        let g = AppRuntime::new();
        let room = RoomCredentials::generate();
        {
            let mut s = g.lock();
            s.local_participant.role = "Guest".into();
            s.credentials = Some(room.clone());
        }
        let mut authority = ProviderRoomAuthority::default();
        let publish = |authority: &mut ProviderRoomAuthority, id: &str| {
            let media =
                parse_content("youtube", &format!("https://www.youtube.com/watch?v={id}")).unwrap();
            authority
                .publish(
                    &room.room_id,
                    &media,
                    ContentEvidence {
                        title: "Fixture".into(),
                        duration_ms: 90_000,
                        player_content_id: Some(id.into()),
                    },
                )
                .unwrap()
        };
        let one = publish(&mut authority, "abcdefghijk");
        g.receive_provider_descriptor(authority.descriptor.clone())
            .unwrap();
        g.youtube_driver().unwrap();
        let chosen = ready_then_lost(&g);
        assert_eq!(chosen, one.context());
        let closed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let launches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let opened = launches.clone();
        let closing = closed.clone();
        g.set_room_browser_launcher(Arc::new(move |_, _| {
            opened.fetch_add(1, Ordering::Relaxed);
            Ok(Box::new(OwnedFixturePlayer(closing.clone())))
        }));
        g.open_managed_youtube_fallback(&chosen).unwrap();
        assert!(g.snapshot().youtube.unwrap().managed_fallback);
        let two = publish(&mut authority, "zyxwvutsrqp");
        assert!(g.receive_provider_descriptor(authority.descriptor).unwrap());
        assert_eq!(context(&g), two.context());
        assert!(g.open_managed_youtube_fallback(&chosen).is_err());
        assert!(g.open_managed_youtube_fallback(&two.context()).is_err());
        let current = g.snapshot().youtube.unwrap();
        assert!(current.enabled && !current.managed_fallback && !current.can_open_managed_fallback);
        assert_eq!(
            launches.load(Ordering::Relaxed),
            1,
            "the new title never opens a browser"
        );
        tokio::time::timeout(Duration::from_secs(2), async {
            while closed.load(Ordering::Relaxed) != 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the previous owned browser closed asynchronously");
        assert!(g.lock().chrome_session.is_none());
        g.leave_party();
    }

    #[test]
    fn p15_managed_commands_require_a_player_bound_identity_and_same_vod_timeline() {
        use crate::app_runtime::provider_playback::managed_youtube_evidence_matches;
        let r = host();
        let expected = AppRuntime::selected_provider(&r.lock()).unwrap();
        let mut observed = expected.evidence.clone();
        assert!(managed_youtube_evidence_matches(&expected, &observed));
        observed.duration_ms = 20_000;
        assert!(
            expected
                .evidence
                .matches(&observed, "youtube", &expected.content_id),
            "ordinary in-app observation can tolerate a temporary duration change"
        );
        assert!(!managed_youtube_evidence_matches(&expected, &observed));
        observed.duration_ms = expected.evidence.duration_ms;
        observed.player_content_id = None;
        assert!(!managed_youtube_evidence_matches(&expected, &observed));
        observed.player_content_id = Some("zyxwvutsrqp".into());
        assert!(!managed_youtube_evidence_matches(&expected, &observed));
        let live = AppRuntime::selected_provider(&host_with_duration(0).lock()).unwrap();
        assert!(!managed_youtube_evidence_matches(&live, &live.evidence));
    }

    #[test]
    fn m36c_expired_exact_receipt_cannot_apply_before_next_health_tick() {
        let r = host();
        let frame = r.youtube_attach().unwrap();
        assert!(r.queue_youtube_command(Action::Seek, 0, None));
        let c = {
            let mut s = r.lock();
            let c = s.youtube.command.as_mut().unwrap();
            c.expires_at_ms = 0;
            c.clone()
        };
        let mut ev = event(&frame.lease, 3);
        ev.result = Some(EmbedResult {
            serial: c.serial,
            command_id: c.command_id,
            outcome: Outcome::Applied,
        });
        assert!(r.youtube_event(context(&r), ev).is_err());
        assert!(r.lock().youtube.command.is_none());
        assert_ne!(
            r.snapshot().provider.readiness,
            crate::providers::sync::ProviderReadiness::PlaybackReady
        );
    }

    #[test]
    fn m36c_late_driver_attach_detach_and_sleep_observation_preserve_replacement() {
        let r = host();
        let _selected = ready_then_lost(&r);
        let old = YoutubeScope::read(&r.lock()).unwrap();
        let old_lease = old.expected_lease.clone().unwrap();
        r.youtube_detach(&old_lease).unwrap();
        let new_scope = YoutubeScope::read(&r.lock()).unwrap();
        let fresh = r.youtube_attach_for(&new_scope).unwrap().lease;
        assert_ne!(old_lease, fresh);
        assert!(r.youtube_attach_for(&old).is_err());
        assert!(r.youtube_driver_for(&old).is_err());
        assert!(r.managed_youtube_for(&old).is_err());
        r.youtube_detach(&old_lease).unwrap();
        assert_eq!(r.lock().youtube.lease.as_deref(), Some(fresh.as_str()));
        let mut stale = event(&fresh, 20);
        stale.observed_at_ms -= 5000;
        assert!(r.youtube_event(context(&r), stale).is_err());
        assert!(r.youtube_event(context(&r), event(&fresh, 21)).is_ok());
    }

    #[test]
    fn m36c_failed_optional_handoff_keeps_same_room_selected_binding_and_lease() {
        let r = host();
        let selection = ready_then_lost(&r);
        let previous = r.snapshot();
        let lease = previous
            .youtube
            .unwrap()
            .lease
            .expect("original embed lease");
        assert!(r.open_managed_youtube_fallback(&selection).is_err());
        let next = r.snapshot();
        assert_eq!(next.room.room_id, previous.room.room_id);
        let yt = next.youtube.unwrap();
        assert_eq!(yt.lease.as_deref(), Some(lease.as_str()));
        assert!(yt.enabled && !yt.managed_fallback);
        assert_eq!(context(&r), selection);
    }
    #[test]
    fn missing_fallback_launcher_is_a_real_failure() {
        let r = host();
        let selection = ready_then_lost(&r);
        assert!(r
            .open_managed_youtube_fallback(&selection)
            .unwrap_err()
            .contains("launcher"));
        assert!(r.lock().youtube.enabled);
        assert!(r.lock().youtube.chosen);
        assert!(r.lock().youtube.lease.is_some());
    }
    #[test]
    fn metadata_rejects_remote_tracking_and_credentials() {
        let mut m = YoutubeMetadata {
            title: "Actual title".into(),
            channel: "Actual channel".into(),
            thumbnail: "https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg".into(),
        };
        assert!(m.valid());
        for bad in [
            "https://evil.test/image",
            "file:///private/image",
            "https://user:secret@i.ytimg.com/image",
        ] {
            m.thumbnail = bad.into();
            assert!(!m.valid());
        }
    }
    #[test]
    fn a1_iframe_observation_settles_only_the_current_committed_ticket() {
        use crate::playback::{
            contract::{CommandOutcome, PlaybackCommand},
            runtime::PlaybackRoute,
        };
        let r = host();
        let attachment = r.youtube_attach().unwrap();
        r.youtube_event(context(&r), event(&attachment.lease, 1))
            .unwrap();
        let first = {
            let mut state = r.lock();
            state.last_committed_operation_id = Some("pause-one".into());
            state
                .playback
                .install_remote(PlaybackRoute::YoutubeEmbed, |_| CommandOutcome::Accepted);
            state
                .playback
                .dispatch_with_receipt(PlaybackCommand::Pause)
                .unwrap()
                .1
                .unwrap()
        };
        assert!(r.queue_youtube_command_with_receipt(
            Action::Pause,
            1_000,
            Some("pause-one".into()),
            Some(first)
        ));
        let old_serial = r.lock().youtube.command.as_ref().unwrap().serial;
        let second = {
            let mut state = r.lock();
            state.last_committed_operation_id = Some("pause-two".into());
            state
                .playback
                .dispatch_with_receipt(PlaybackCommand::Pause)
                .unwrap()
                .1
                .unwrap()
        };
        assert!(r.queue_youtube_command_with_receipt(
            Action::Pause,
            1_000,
            Some("pause-two".into()),
            Some(second)
        ));
        let current_serial = r.lock().youtube.command.as_ref().unwrap().serial;
        let mut reply = event(&attachment.lease, 2);
        reply.result = Some(EmbedResult {
            serial: old_serial,
            command_id: "old".into(),
            outcome: Outcome::Applied,
        });
        r.youtube_event(context(&r), reply).unwrap();
        {
            let state = r.lock();
            assert!(!state.playback.is_pending(first));
            assert!(state.playback.is_pending(second));
            assert_eq!(
                state.youtube.command.as_ref().unwrap().serial,
                current_serial
            );
        }
        let mut reply = event(&attachment.lease, 3);
        reply.result = Some(EmbedResult {
            serial: current_serial,
            command_id: r
                .lock()
                .youtube
                .command
                .as_ref()
                .unwrap()
                .command_id
                .clone(),
            outcome: Outcome::Applied,
        });
        r.youtube_event(context(&r), reply).unwrap();
        let state = r.lock();
        assert_eq!(state.playback.pending_len(), 0);
        assert_eq!(state.playback.last_outcome(), Some(CommandOutcome::Applied));
        assert!(state.youtube.command.is_none());
    }

    #[test]
    fn a1_embed_failure_with_a_live_receipt_preserves_selected_room_and_call() {
        use crate::playback::{
            contract::{CommandOutcome, PlaybackCommand},
            runtime::PlaybackRoute,
        };
        let r = host();
        let attached = r.youtube_attach().unwrap();
        let (generation, ticket) = {
            let mut state = r.lock();
            state.call.connected = true;
            state.call.status = CallRuntimeStatus::Connected;
            state.last_committed_operation_id = Some("a1-fixture".into());
            state
                .playback
                .install_remote(PlaybackRoute::YoutubeEmbed, |_| CommandOutcome::Accepted);
            let ticket = state
                .playback
                .dispatch_with_receipt(PlaybackCommand::Pause)
                .unwrap()
                .1
                .unwrap();
            (state.session_generation, ticket)
        };
        assert!(r.queue_youtube_command_with_receipt(
            Action::Pause,
            1_000,
            Some("a1-fixture".into()),
            Some(ticket),
        ));
        let mut unavailable = event(&attached.lease, 1);
        unavailable.error = Some(100);
        let selected = context(&r);
        r.youtube_event(selected.clone(), unavailable).unwrap();
        let state = r.lock();
        assert_eq!(state.session_generation, generation);
        assert_eq!(
            AppRuntime::selected_provider(&state).unwrap().context(),
            selected
        );
        assert!(state.call.connected);
        assert!(state.youtube.command.is_none());
        assert_eq!(
            state.playback.last_outcome(),
            Some(CommandOutcome::Cancelled)
        );
    }

    #[test]
    fn lost_player_heartbeat_invalidates_readiness() {
        let r = host();
        r.youtube_attach().unwrap();
        r.lock().youtube.last_seen = Some(Instant::now() - Duration::from_secs(5));
        r.check_youtube_health();
        assert_ne!(
            r.lock().provider.readiness,
            crate::providers::sync::ProviderReadiness::PlaybackReady
        );
    }
    #[test]
    fn two_peer_iframe_observations_confirm_same_revision_and_stale_events_cannot_restore_ready() {
        let host = host();
        let guest = AppRuntime::new();
        let descriptor = host.lock().provider_room.lock().unwrap().descriptor.clone();
        {
            let mut state = guest.lock();
            state.local_participant.role = "Guest".into();
            state.credentials = host.lock().credentials.clone();
        }
        guest
            .receive_provider_descriptor(descriptor.clone())
            .unwrap();
        {
            let mut state = guest.lock();
            state.youtube.enabled = true;
            state.youtube.chosen = true;
        }
        let h = host.youtube_attach().unwrap();
        let g = guest.youtube_attach().unwrap();
        host.youtube_event(context(&host), event(&h.lease, 1))
            .unwrap();
        guest
            .youtube_event(context(&guest), event(&g.lease, 1))
            .unwrap();
        guest
            .youtube_event(context(&guest), event(&g.lease, 2))
            .unwrap();
        assert_eq!(context(&host), context(&guest));
        let ack = guest.lock().guest_provider.current_ack().unwrap();
        host.lock()
            .provider_room
            .lock()
            .unwrap()
            .acknowledge(ack)
            .unwrap();
        assert!(AppRuntime::provider_peer_selection_ready(&host.lock()));
        let old = context(&guest);
        let mut newer = descriptor;
        let selection = newer.selection.as_mut().unwrap();
        selection.host_sequence += 1;
        selection.content_revision += 1;
        guest.receive_provider_descriptor(newer).unwrap();
        assert!(guest.youtube_event(old, event(&g.lease, 3)).is_err());
        assert_ne!(
            guest.lock().guest_provider.state,
            ContentLoadingState::PlaybackReady
        );
    }
    #[test]
    fn handoff_cannot_expose_or_attach_a_second_player() {
        let r = host();
        r.lock().youtube.handoff = true;
        assert!(!AppRuntime::youtube_snapshot(&r.lock()).unwrap().enabled);
        assert!(r.youtube_attach().is_err());
        let generation = r.lock().chrome_generation;
        r.youtube_handoff_failed(generation);
        assert!(!r.lock().youtube.enabled);
        assert!(!r.lock().youtube.handoff);
    }
    #[test]
    fn actual_iframe_eof_enters_ended_state() {
        let r = host();
        let a = r.youtube_attach().unwrap();
        let mut e = event(&a.lease, 1);
        e.player.ended = true;
        e.player.position_ms = 90000;
        e.playable = false;
        r.youtube_event(context(&r), e).unwrap();
        assert_eq!(r.lock().room_state, RoomState::Ended);
    }
    #[test]
    #[ignore = "opens a real visible managed Chrome window using a disposable profile"]
    fn real_managed_chrome_fallback_hands_back_to_single_iframe_driver() {
        assert!(
            std::env::var_os("MOVIE_PARTY_ALLOW_VISIBLE_CHROME").is_some(),
            "Explicit visible Chrome opt-in is required"
        );
        use crate::providers::chrome;
        let root =
            std::env::temp_dir().join(format!("movie-party-youtube-handoff-{}", Uuid::now_v7()));
        let profile = root.clone();
        let r = host();
        r.set_room_browser_launcher(Arc::new(move |provider, url| {
            let executable = chrome::find_chrome(&chrome::default_chrome_candidates())
                .map_err(|e| e.to_string())?;
            let plan = chrome::build_launch_plan(executable, &profile, provider, url)
                .map_err(|e| e.to_string())?;
            chrome::launch_managed_chrome(plan)
                .map(crate::providers::session::managed)
                .map_err(|e| e.to_string())
        }));
        // The selected public ID is a test fixture; this checks actual process
        // ownership and handoff, not provider-content playback readiness.
        let selection = ready_then_lost(&r);
        r.open_managed_youtube_fallback(&selection).unwrap();
        {
            let mut s = r.lock();
            assert!(s.chrome_session.as_mut().unwrap().is_alive());
            assert!(!s.youtube.enabled);
        }
        r.youtube_driver().unwrap();
        {
            let s = r.lock();
            assert!(s.chrome_session.is_none());
            assert!(s.youtube.enabled);
            assert!(!s.youtube.handoff);
        }
        assert!(chrome::wait_for_session_shutdown(Duration::from_secs(2)));
        r.youtube_attach().unwrap();
        drop(r);
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn host_player_loss_notifies_peer_and_cancels_scheduled_start() {
        let r = host();
        let (tx, mut rx) = broadcast::channel(8);
        {
            let mut state = r.lock();
            state.host_event_tx = Some(Arc::new(tx));
            state.room_state = RoomState::Playing;
            state.pending_operation_id = Some("old-start".into());
            AppRuntime::invalidate_youtube_content(&mut state);
            assert!(state.pending_operation_id.is_none());
            assert!(state.sync.strict_sync_paused);
        }
        let envelope = rx.try_recv().unwrap();
        assert!(matches!(envelope.event, QuicServerEvent::BufferLow { .. }));
    }
}
