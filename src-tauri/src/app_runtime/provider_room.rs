use super::*;
use crate::providers::{
    content::ContentTab,
    selection::{ContentLoadingState, ProviderRoomDescriptor, ProviderSelection},
};

pub(crate) type RoomBrowserLauncher = dyn Fn(
        &str,
        &str,
        Option<super::youtube::ManagedSpawn>,
    ) -> Result<crate::providers::session::OwnedProviderSession, String>
    + Send
    + Sync;

#[cfg(test)]
type TestBrowserLauncher = dyn Fn(&str, &str) -> Result<crate::providers::session::OwnedProviderSession, String>
    + Send
    + Sync;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderContentSnapshot {
    pub selection: Option<ProviderSelection>,
    pub gesture_required: bool,
    #[serde(default)]
    pub browser_open_available: bool,
    pub playback_phase: Option<crate::providers::playback::Phase>,
    /// Display-only evidence for the current room. No grants, URLs, credentials or commands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<super::provider_evidence::EvidenceRows>,
    pub local_state: ContentLoadingState,
    pub peer_state: ContentLoadingState,
}

impl AppRuntime {
    pub(super) fn provider_peer_selection_ready(state: &AppRuntimeState) -> bool {
        let authority = state
            .provider_room
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        authority.descriptor.selection.is_none()
            || authority.guest_ready()
            || state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .guest_is_abandoned()
    }

    #[cfg(test)]
    pub(crate) fn set_room_browser_launcher(&self, launcher: Arc<TestBrowserLauncher>) {
        self.set_scoped_room_browser_launcher(Arc::new(move |provider, url, permit| {
            if let Some(permit) = permit {
                permit.dispatch(|| ())?;
            }
            launcher(provider, url)
        }));
    }
    pub(crate) fn set_scoped_room_browser_launcher(&self, launcher: Arc<RoomBrowserLauncher>) {
        *self
            .inner
            .room_browser_launcher
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(launcher);
    }

    #[cfg(test)]
    pub fn retry_room_provider(&self) -> Result<AppSnapshot, String> {
        let mut state = self.lock();
        let selection = state
            .guest_provider
            .selection()
            .ok_or("Only a guest with selected provider content can open this browser.")?;
        if Self::is_host_role(&state) || state.youtube.enabled || state.privacy_mode {
            return Err("Browser fallback is unavailable here.".into());
        }
        if state.provider_open_consent.is_some()
            || (state.provider_open_attempt.is_some()
                && state.provider_open_started.is_some()
                && state.guest_provider.state == ContentLoadingState::Opening)
        {
            return Err("The selected title is already opening.".into());
        }
        state.provider_open_consent =
            Some((selection.state_epoch.clone(), selection.host_sequence));
        state.provider_open_attempt = None;
        state.provider_open_started = None;
        state
            .guest_provider
            .observe(ContentLoadingState::Opening, None)?;
        state.local_participant.media_ready = false;
        state.error = None;
        state.provider.state = "OPENING · Opening the host's title in your chosen browser".into();
        Ok(snapshot_from_state(&state))
    }

    /// M5B: the explicitly labeled limited mode. Host-only: the host decides
    /// the room stops commanding the provider player. Position keeps being
    /// reported so both views can align by hand. The flag travels to guests in
    /// the room descriptor (`manual_sync`), never inferred from silence.
    pub fn set_provider_manual_sync(&self, enabled: bool) -> Result<AppSnapshot, String> {
        let mut state = self.lock();
        if !Self::is_host_role(&state) {
            return Err("Only the host can change room sync mode.".into());
        }
        if state.provider.mode != "PROVIDER_SYNC"
            || state
                .provider_room
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .descriptor
                .selection
                .is_none()
        {
            return Err(
                "Manual sync is only available in a provider room with confirmed content.".into(),
            );
        }
        state.provider.manual_sync = enabled;
        state.provider_drift = None;
        let selection = {
            let mut authority = state
                .provider_room
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            authority.descriptor.manual_sync = enabled;
            authority.descriptor.selection.clone()
        };
        // §M5B: the mode belongs to the room's authoritative state, so a guest
        // that is already connected learns about the toggle right away instead
        // of waiting for the next content change. Reusing the selection keeps
        // one message shape and one guest apply path.
        if let Some(selection) = selection {
            Self::send_host_event(
                &mut state,
                QuicServerEvent::ProviderSelection {
                    selection,
                    manual_sync: enabled,
                },
            );
        }
        state.provider.state = if enabled {
            "MANUAL SYNC · limited — your provider player is not controlled; match the host's position"
                .into()
        } else {
            "PROVIDER SYNC · Play, pause and seek require player confirmation".into()
        };
        Ok(snapshot_from_state(&state))
    }

    #[cfg(test)]
    pub(super) fn receive_provider_descriptor(
        &self,
        descriptor: ProviderRoomDescriptor,
    ) -> Result<bool, String> {
        self.receive_provider_descriptor_from(descriptor, None)
    }

    pub(super) fn receive_provider_descriptor_from(
        &self,
        descriptor: ProviderRoomDescriptor,
        origin: Option<&super::guest_media_tx::RoomSource>,
    ) -> Result<bool, String> {
        self.receive_provider_descriptor_checked(descriptor, origin, true)
    }

    // Historic adapter fixture tests cover wire ordering and episode identity,
    // but cannot authorize an unsupported provider in the real route.
    #[cfg(test)]
    fn receive_legacy_fixture_descriptor(
        &self,
        descriptor: ProviderRoomDescriptor,
    ) -> Result<bool, String> {
        self.receive_provider_descriptor_checked(descriptor, None, false)
    }

    fn receive_provider_descriptor_checked(
        &self,
        descriptor: ProviderRoomDescriptor,
        origin: Option<&super::guest_media_tx::RoomSource>,
        enforce_product_route: bool,
    ) -> Result<bool, String> {
        let mut state = self.lock();
        if origin.is_some_and(|owner| !owner.owns(&state)) {
            return Ok(false);
        }
        if Self::is_host_role(&state) {
            return Err("Guests cannot choose authoritative room content.".into());
        }
        if state.provider.mode == MANUAL_WEBSITE {
            return Ok(false);
        }
        let room = state
            .credentials
            .as_ref()
            .ok_or("No authenticated room")?
            .room_id
            .clone();
        let manual_sync = descriptor.manual_sync;
        let prior_external = enforce_product_route
            && state.guest_provider.selection().is_some_and(|s| {
                crate::providers::link_capability::authorize_provider(&s.provider, &s.canonical_url)
                    .is_err()
            });
        let changed = match state.guest_provider.apply(descriptor, &room) {
            Err(error) if error == "PROVIDER_SELECTION_STALE" => return Ok(false),
            result => result?,
        };
        let unsupported = enforce_product_route
            .then(|| {
                state.guest_provider.selection().and_then(|s| {
                    crate::providers::link_capability::authorize_provider(
                        &s.provider,
                        &s.canonical_url,
                    )
                    .err()
                })
            })
            .flatten();
        state.provider.manual_sync = manual_sync;
        let mut retired_player = None;
        let mut retired_browser = None;
        if changed {
            if let Some(selection) = state.guest_provider.selection().cloned() {
                state.provider_gesture_required = false;
                if state.room_state == RoomState::Ended {
                    state.room_state = RoomState::ReadyCheck;
                }
                // A change retires consent for the previous title. In-app
                // YouTube rooms always get the official player for the new
                // title; no amount of polling opens the old fallback again.
                if unsupported.is_some()
                    || prior_external
                    || state.provider.provider_id.as_deref() == Some("youtube")
                    || state.youtube.enabled
                {
                    let embed = unsupported.is_none()
                        && selection.provider == "youtube"
                        && (prior_external || state.youtube.chosen || state.youtube.enabled);
                    retired_browser = Self::reset_youtube_source(&mut state, embed);
                }
                state.provider.mode = "PROVIDER_SYNC".into();
                state.provider.provider_id = Some(selection.provider);
                state.provider.url = Some(selection.canonical_url);
                state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
                state.provider.state = if state.youtube.enabled {
                    "OPENING · Preparing the in-app player".into()
                } else {
                    "Open this title in your chosen browser when you are ready.".into()
                };
                state.provider_companion_route = None;
                state.provider_chooser = crate::providers::content::ChooserSnapshot::default();
                state.provider_open_attempt = None;
                state.provider_open_consent = None;
                state.provider_open_started = None;
                Self::invalidate_provider_content(&mut state);
                let route = if state.provider.provider_id.as_deref() == Some("youtube")
                    && state.youtube.enabled
                {
                    crate::playback::runtime::PlaybackRoute::YoutubeEmbed
                } else {
                    crate::playback::runtime::PlaybackRoute::ManagedChromium
                };
                state.playback.stage_route(route);
                if let Some(task) = state.player_event_task.take() {
                    task.abort();
                }
                if let Some(task) = state.player_render_task.take() {
                    task.abort();
                }
                retired_player = state.player.take();
                state.player_snapshot = PlayerSnapshot::default();
                if let Some(range) = state.range_server_handle.take() {
                    range.shutdown();
                }
                // Cancel file transfer when a Local Perfect lobby changes source.
                if let Some(task) = state.transfer_task.take() {
                    task.abort();
                }
                state.guest_cache = None;
                state.media = None;
                state.transfer = None;
                state.guest_source_recovery_required = false;
                state.error = None;
                if let Some(error) = &unsupported {
                    // Retire the old lease and readiness, but keep the room's
                    // chat/call and current descriptor revision. A later valid
                    // public video can recover without another invitation.
                    state
                        .guest_provider
                        .observe(ContentLoadingState::Error, None)
                        .ok();
                    state.provider.readiness =
                        crate::providers::sync::ProviderReadiness::Unavailable;
                    state.provider.state =
                        "External browser only; ask the host to choose a supported source.".into();
                    state.error = Some(error.clone());
                    state.sync.strict_sync_paused = true;
                }
            }
        }
        drop(state);
        if let Some(mut browser) = retired_browser {
            tauri::async_runtime::spawn_blocking(move || browser.close_gracefully());
        }
        if let Some(player) = retired_player {
            tauri::async_runtime::spawn_blocking(move || {
                player.lock().unwrap_or_else(|e| e.into_inner()).close();
            });
        }
        if let Some(error) = unsupported {
            return Err(error);
        }
        Ok(changed)
    }

    pub(super) fn invalidate_provider_content(state: &mut AppRuntimeState) {
        state.provider_verifying = None;
        state.playback.cancel_pending();
        state.youtube.command = None;
        state.provider_prepare_started = None;
        if let Some(op) = state
            .provider_room
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .descriptor
            .playback
            .as_mut()
        {
            if op.phase == crate::providers::playback::Phase::Verifying {
                op.phase = crate::providers::playback::Phase::Failed;
            }
        }
        // A player failure or title change invalidates playback, not the
        // room, chat, call, or still-owned browser process.
        state.playback_intent_epoch = state.playback_intent_epoch.wrapping_add(1);
        state.last_committed_operation_id = None;
        state.pending_operation_id = None;
        state.pending_operation_kind = None;
        state.commit_scheduled_for = None;
        state.committed_playback = None;
        state.local_participant.media_ready = false;
        for peer in state.peers.iter_mut() {
            peer.media_ready = false;
        }
        state.sync.strict_sync_paused = true;
        if matches!(
            state.room_state,
            RoomState::Playing | RoomState::Seeking | RoomState::Pausing
        ) {
            state.room_state = RoomState::ReadyCheck;
        }
        let mut coord = state
            .sync_coordinator
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        coord.host_ready(ParticipantReadiness::not_ready(
            "provider selection changed",
        ));
        coord.guest_ready(ParticipantReadiness::not_ready(
            "provider selection changed",
        ));
    }

    pub(super) fn publish_provider_tab(&self, tab: ContentTab) -> Result<(), String> {
        Self::publish_provider_tab_locked(&mut self.lock(), tab)
    }

    pub(super) fn publish_provider_tab_locked(
        state: &mut AppRuntimeState,
        tab: ContentTab,
    ) -> Result<(), String> {
        let identity = tab.identity.as_ref().ok_or("Choose provider content")?;
        let evidence = tab
            .evidence
            .clone()
            .ok_or("Wait for identifiable video metadata")?;
        if tab.issue.is_some()
            || !tab.playback_ready
            || !evidence.valid_for(&identity.provider_id, &identity.content_id)
        {
            return Err(
                "Wait for the selected video's identity and playback to be verified in your browser."
                    .into(),
            );
        }
        if !Self::is_host_role(state) {
            return Err("Only the host selects content".into());
        }
        if tab.target_id.starts_with("companion:")
            && (state.provider_companion_route.is_none()
                || !state
                    .provider_chooser
                    .selected
                    .as_ref()
                    .is_some_and(|active| {
                        active.selection_key() == tab.selection_key() && active.playback_ready
                    }))
        {
            return Err("Your browser document changed; choose the current tab again.".into());
        }
        let room_id = state.credentials.as_ref().ok_or("No room")?.room_id.clone();
        let (selection, changed) = {
            let mut authority = state
                .provider_room
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let previous = authority.descriptor.selection.clone();
            let selection = authority.publish(&room_id, identity, evidence)?;
            let changed = previous.as_ref() != Some(&selection);
            (selection, changed)
        };
        if changed {
            state.youtube.metadata = None;
            state.youtube.error = None;
            if state.room_state == RoomState::Ended {
                state.room_state = RoomState::ReadyCheck;
            }
            state.provider_gesture_required = false;
            Self::invalidate_provider_content(state);
            let route = if selection.provider == "youtube" && state.youtube.enabled {
                crate::playback::runtime::PlaybackRoute::YoutubeEmbed
            } else if let Some(choice) = state.provider_companion_route {
                choice.companion_playback_route()
            } else {
                crate::playback::runtime::PlaybackRoute::ManagedChromium
            };
            state.playback.stage_route(route);
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .provider_context = Some(selection.context());
            state.provider.url = Some(selection.canonical_url.clone());
            state.provider.provider_id = Some(selection.provider.clone());
            state.provider.mode = "PROVIDER_SYNC".into();
            state.provider_chooser.selected = Some(tab.clone());
            state.provider_chooser.confirmed_key = Some(tab.selection_key.clone());
            state.provider_chooser.content_ready = true;
            let manual_sync = state.provider.manual_sync;
            Self::send_host_event(
                state,
                QuicServerEvent::ProviderSelection {
                    selection,
                    manual_sync,
                },
            );
        }
        if state.provider.state.starts_with("ERROR ·") {
            state.error = None;
        }
        state.provider.readiness = crate::providers::sync::ProviderReadiness::PlaybackReady;
        state.provider.state =
            "PLAYBACK_READY · Selected content verified; waiting for both viewers".into();
        Ok(())
    }

    pub(super) fn provider_content_snapshot(
        state: &AppRuntimeState,
    ) -> Option<ProviderContentSnapshot> {
        if Self::is_host_role(state) {
            let authority = state
                .provider_room
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            authority.descriptor.selection.as_ref()?;
            Some(ProviderContentSnapshot {
                evidence: super::provider_evidence::room_evidence(
                    state,
                    &authority.descriptor,
                    Some(&authority),
                ),
                selection: authority.descriptor.selection.clone(),
                gesture_required: state.provider_gesture_required,
                browser_open_available: false,
                playback_phase: authority.descriptor.playback.as_ref().map(|op| op.phase),
                local_state: if state.provider.readiness
                    == crate::providers::sync::ProviderReadiness::PlaybackReady
                {
                    ContentLoadingState::PlaybackReady
                } else {
                    ContentLoadingState::Error
                },
                peer_state: authority.guest_ack.as_ref().map_or(
                    ContentLoadingState::Unselected,
                    |a| {
                        if a.state == ContentLoadingState::PlaybackReady && !authority.guest_ready()
                        {
                            ContentLoadingState::Error
                        } else {
                            a.state
                        }
                    },
                ),
            })
        } else {
            state.guest_provider.selection()?;
            Some(ProviderContentSnapshot {
                evidence: state
                    .guest_provider
                    .descriptor
                    .as_ref()
                    .and_then(|d| super::provider_evidence::room_evidence(state, d, None)),
                selection: state.guest_provider.selection().cloned(),
                gesture_required: state.provider_gesture_required,
                browser_open_available: !state.youtube.enabled
                    && !state.privacy_mode
                    && state.provider_open_consent.is_none()
                    && state.provider_open_started.is_none()
                    && state.guest_provider.state == ContentLoadingState::Opening,
                playback_phase: state
                    .guest_provider
                    .descriptor
                    .as_ref()
                    .and_then(|d| d.playback.as_ref().map(|op| op.phase)),
                local_state: state.guest_provider.state,
                peer_state: if !state.network.connected {
                    ContentLoadingState::Error
                } else if state
                    .peers
                    .iter()
                    .any(|participant| participant.connected && participant.media_ready)
                {
                    ContentLoadingState::PlaybackReady
                } else {
                    ContentLoadingState::ContentConfirmed
                },
            })
        }
    }

    pub(super) fn spawn_provider_selection_worker(&self) {
        let mut state = self.lock();
        if let Some(task) = state.provider_selection_task.take() {
            task.abort();
        }
        if state.provider.mode == MANUAL_WEBSITE {
            return;
        }
        let Some(room_id) = state.credentials.as_ref().map(|c| c.room_id.clone()) else {
            return;
        };
        if !Self::is_host_role(&state) && state.guest_provider.descriptor.is_none() {
            return;
        }
        let origin = super::guest_media_tx::RoomSource::capture(&state);
        let runtime = self.clone();
        let task = spawn_on_runtime(async move {
            loop {
                if !origin.owns(&runtime.lock()) {
                    break;
                }
                if let Some(client) = origin.client.as_ref() {
                    let result =
                        tokio::time::timeout(Duration::from_secs(5), client.provider_selection())
                            .await;
                    let source_current = {
                        let _events = runtime.inner.room_event_guard();
                        if !origin.owns(&runtime.lock()) {
                            return;
                        }
                        match result {
                            Ok(Ok(descriptor)) => {
                                let operation = descriptor.playback.clone();
                                match runtime
                                    .receive_provider_descriptor_from(descriptor, Some(&origin))
                                {
                                    Ok(_) => {
                                        if let Some(op) = operation {
                                            runtime.apply_provider_decision(op);
                                        }
                                        true
                                    }
                                    Err(error) => {
                                        runtime.provider_selection_error(error);
                                        false
                                    }
                                }
                            }
                            _ => {
                                runtime.provider_selection_error("Provider selection timed out. Retrying the authenticated host; playback remains paused.".into());
                                false
                            }
                        }
                    };
                    let (provider_active, generic_active) = {
                        let state = runtime.lock();
                        if !origin.owns(&state) {
                            return;
                        }
                        (
                            state.guest_provider.selection().is_some(),
                            state.provider.mode == "GENERIC_LINK",
                        )
                    };
                    if source_current && provider_active {
                        runtime
                            .open_guest_provider_if_needed_owned(&room_id, Some(&origin))
                            .await;
                        if !origin.owns(&runtime.lock()) {
                            return;
                        }
                        runtime.observe_room_provider(&room_id, &origin).await;
                    }
                    // A Local Perfect or direct-video source never consumes a
                    // generic page descriptor. Do not ask for it every 2s.
                    if source_current && generic_active {
                        let result =
                            tokio::time::timeout(Duration::from_secs(5), client.generic_source())
                                .await;
                        let _events = runtime.inner.room_event_guard();
                        if !origin.owns(&runtime.lock()) {
                            return;
                        }
                        if let Ok(Ok(Some(descriptor))) = result {
                            runtime.receive_generic_source(descriptor);
                        }
                    }
                    let ack = {
                        let state = runtime.lock();
                        if !origin.owns(&state) {
                            return;
                        }
                        state.guest_provider.current_ack()
                    };
                    if let Some(ack) = ack {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(5),
                            client.acknowledge_provider(ack),
                        )
                        .await;
                    }
                } else {
                    let active = {
                        let state = runtime.lock();
                        origin.owns(&state) && Self::selected_provider(&state).is_some()
                    };
                    if active {
                        runtime.observe_room_provider(&room_id, &origin).await;
                        let _events = runtime.inner.room_event_guard();
                        if !origin.owns(&runtime.lock()) {
                            return;
                        }
                        runtime.settle_provider_playback();
                        let mut state = runtime.lock();
                        let peer_ready = Self::provider_peer_selection_ready(&state);
                        let pause_peer_loss = !peer_ready
                            && (state.room_state == RoomState::Playing
                                || state.provider_verifying.is_some());
                        if !peer_ready {
                            for peer in state.peers.iter_mut() {
                                peer.media_ready = false;
                            }
                        }
                        let position = if pause_peer_loss {
                            Self::invalidate_provider_content(&mut state);
                            Some(state.sync.position_ms)
                        } else {
                            None
                        };
                        drop(state);
                        if let Some(position) = position {
                            runtime.report_buffer_low(position, 0);
                        }
                    }
                }
                let provider_active = {
                    let state = runtime.lock();
                    if !origin.owns(&state) {
                        return;
                    }
                    state.provider.mode == "PROVIDER_SYNC" || state.provider.mode == "GENERIC_LINK"
                };
                if provider_active {
                    runtime.pause_provider_for_recovery().await;
                    if !origin.owns(&runtime.lock()) {
                        return;
                    }
                    runtime.inner.emit(runtime.snapshot());
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
        state.provider_selection_task = Some(task);
    }

    pub(super) fn provider_selection_error(&self, error: String) {
        let mut state = self.lock();
        Self::set_provider_selection_error(&mut state, error);
    }

    pub(super) fn set_provider_selection_error(state: &mut AppRuntimeState, error: String) {
        if Self::is_host_role(state) {
            if state
                .provider_room
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .descriptor
                .selection
                .is_none()
            {
                return;
            }
            let first_failure =
                state.provider.readiness != crate::providers::sync::ProviderReadiness::Error;
            if first_failure {
                Self::invalidate_provider_content(state);
            }
            state.provider.readiness = crate::providers::sync::ProviderReadiness::Error;
            state.provider.state =
                "ERROR · Host content could not be verified. Reopen the selected video in Chrome"
                    .into();
            state.error = Some(error);
            state.local_participant.media_ready = false;
            state.sync.strict_sync_paused = true;
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .host_ready(ParticipantReadiness::not_ready(
                    "provider identity unavailable",
                ));
            if first_failure {
                let position_ms = state.sync.position_ms;
                Self::send_host_event(
                    state,
                    QuicServerEvent::BufferLow {
                        position_ms,
                        buffer_ahead_ms: 0,
                    },
                );
            }
            return;
        }
        if state.guest_provider.selection().is_none() {
            return;
        }
        if state.guest_provider.state != ContentLoadingState::Error {
            Self::invalidate_provider_content(state);
        }
        let _ = state
            .guest_provider
            .observe(ContentLoadingState::Error, None);
        state.provider_open_started = None;
        state.provider.readiness = crate::providers::sync::ProviderReadiness::Unavailable;
        state.provider.state =
            "ERROR · Selected video unavailable. Recheck the player or ask the host for a supported source.".into();
        state.error = Some(error);
        state.local_participant.media_ready = false;
        state.sync.strict_sync_paused = true;
    }

    #[cfg(test)]
    async fn open_guest_provider_if_needed(&self, room_id: &str) {
        self.open_guest_provider_if_needed_owned(room_id, None)
            .await;
    }

    async fn open_guest_provider_if_needed_owned(
        &self,
        room_id: &str,
        origin: Option<&super::guest_media_tx::RoomSource>,
    ) {
        if self.lock().youtube.enabled {
            return;
        }
        let context = {
            let mut state = self.lock();
            if origin.is_some_and(|o| !o.owns(&state))
                || state.youtube.enabled
                || state
                    .credentials
                    .as_ref()
                    .is_none_or(|room| room.room_id != room_id)
            {
                return;
            }
            let Some(selection) = state.guest_provider.selection().cloned() else {
                return;
            };
            let selected = (selection.state_epoch.clone(), selection.host_sequence);
            if state.provider_open_attempt.as_ref() == Some(&selected) || state.privacy_mode {
                return;
            }
            let choice = if selection.provider == "youtube" {
                super::browser_preferences::BrowserChoice::Managed
            } else {
                self.browser_preferences().choice(&selection.provider)
            };
            if choice.existing() {
                // A passive extension choice is not external navigation.
                state.provider_open_attempt = Some(selected);
                // Approval for an existing browser belongs to the explicit
                // command, even if this observer wins the scheduling race.
                state.provider_companion_route = Some(choice);
                state.provider.state = format!("Open the host's title in {}, then choose the tab in the Movie Party extension.", choice.label());
                state.provider_open_started = None;
                state
                    .playback
                    .stage_route(choice.companion_playback_route());
                return;
            }
            if state.provider_open_consent.as_ref() != Some(&selected) {
                return;
            }
            state.provider_open_consent = None;
            state.provider_open_attempt = Some(selected);
            state.provider_companion_route = None;
            state.provider_open_started = Some(Instant::now());
            state
                .guest_provider
                .observe(ContentLoadingState::Opening, None)
                .ok();
            bump_chrome_generation(&mut state);
            (
                selection,
                state.chrome_session.take(),
                state.chrome_generation,
            )
        };
        let (selection, previous, generation) = context;
        let launcher = self
            .inner
            .room_browser_launcher
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let provider = selection.provider.clone();
        let url = selection.canonical_url.clone();
        let launched = tokio::task::spawn_blocking(move || {
            drop(previous); // Flush only our previous managed profile before reuse.
            launcher.ok_or_else(|| {
                "Managed Chrome launcher unavailable. Reopen Movie Party and retry.".to_string()
            })?(&provider, &url, None)
        })
        .await;
        let _events = origin.map(|_| self.inner.room_event_guard());
        let still_current = {
            let state = self.lock();
            !origin.is_some_and(|o| !o.owns(&state))
                && state
                    .credentials
                    .as_ref()
                    .is_some_and(|c| c.room_id == room_id)
                && state.guest_provider.selection() == Some(&selection)
                && state.chrome_generation == generation
        };
        if !still_current {
            drop(launched);
            return;
        }
        let session = match launched {
            Ok(Ok(session)) => session,
            result => {
                let mut state = self.lock();
                if state
                    .credentials
                    .as_ref()
                    .is_some_and(|c| c.room_id == room_id)
                    && state.guest_provider.selection() == Some(&selection)
                    && state.chrome_generation == generation
                {
                    let message = result.err().map_or_else(
                        || "Managed browser could not open the selected content.".into(),
                        |_| "Managed browser launch did not finish.".into(),
                    );
                    Self::set_provider_selection_error(&mut state, message);
                }
                return;
            }
        };
        let mut stale = Some(session);
        {
            let mut state = self.lock();
            if state
                .credentials
                .as_ref()
                .is_some_and(|c| c.room_id == room_id)
                && state.guest_provider.selection() == Some(&selection)
                && chrome_session_may_be_reinserted(&state, generation)
            {
                state.chrome_session = stale.take();
            }
        }
        drop(stale);
        self.spawn_chrome_crash_watcher();
        self.spawn_provider_watch_worker();
    }

    async fn observe_room_provider(
        &self,
        room_id: &str,
        origin: &super::guest_media_tx::RoomSource,
    ) {
        {
            let _events = self.inner.room_event_guard();
            if !origin.owns(&self.lock()) {
                return;
            }
            if self.lock().youtube.enabled {
                self.check_youtube_health();
                return;
            }
        }
        let companion = {
            let state = self.lock();
            state.provider_companion_route.map(|_| {
                (
                    Self::is_host_role(&state),
                    state.provider_chooser.clone(),
                    state.companion.last_report_at,
                )
            })
        };
        if let Some((is_host, chooser, last)) = companion {
            let fresh = last.is_some_and(|seen| seen.elapsed() <= Duration::from_secs(6));
            if is_host {
                if fresh {
                    if let Some(tab) = chooser.selected {
                        if tab.playback_ready
                            && self.observe_provider_health(std::slice::from_ref(&tab))
                        {
                            return;
                        }
                    }
                }
                let expected = { Self::selected_provider(&self.lock()) };
                if let Some(expected) = expected {
                    let mut state = self.lock();
                    if Self::selected_provider(&state).as_ref() == Some(&expected)
                        && state.provider.readiness
                            == crate::providers::sync::ProviderReadiness::PlaybackReady
                    {
                        Self::invalidate_provider_content(&mut state);
                        state.provider.readiness =
                            crate::providers::sync::ProviderReadiness::Navigating;
                        state.provider.state = "The provider tab changed or disconnected. Choose it again in your extension.".into();
                    }
                }
            } else if fresh {
                if let Some(tab) = self.apply_guest_provider_observation(chooser.tabs) {
                    let mut state = self.lock();
                    if state.guest_provider.state == ContentLoadingState::PlaybackReady
                        && state
                            .provider_chooser
                            .tabs
                            .iter()
                            .any(|current| current.selection_key() == tab.selection_key())
                    {
                        state
                            .provider_chooser
                            .confirm(&tab.target_id, &tab.selection_key())
                            .ok();
                    }
                }
            } else {
                self.apply_guest_provider_observation(Vec::new());
            }
            return;
        }
        let failed_without_session = {
            let state = self.lock();
            if !Self::is_host_role(&state) && state.provider_open_attempt.is_none() {
                return;
            }
            state.chrome_session.is_none()
                && matches!(
                    state.provider.readiness,
                    crate::providers::sync::ProviderReadiness::Error
                        | crate::providers::sync::ProviderReadiness::Unavailable
                )
        };
        if failed_without_session {
            self.provider_selection_error(
                "Managed Chrome is unavailable. Reopen the selected content.".into(),
            );
            return;
        }
        let context = {
            let mut state = self.lock();
            // An earlier poll may have started just before an explicit
            // managed-to-embed return. Never borrow its parked old browser.
            if !origin.owns(&state)
                || state.youtube.enabled
                || state.youtube.handoff
                || state.youtube.return_to_embed.is_some()
            {
                return;
            }
            let provider = if Self::is_host_role(&state) {
                state
                    .provider_room
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .descriptor
                    .selection
                    .as_ref()
                    .map(|s| s.provider.clone())
            } else {
                state.guest_provider.selection().map(|s| s.provider.clone())
            };
            let Some(provider) = provider else {
                return;
            };
            let Some(session) = state.chrome_session.take() else {
                return;
            };
            let expected_selection = if Self::is_host_role(&state) {
                state
                    .provider_room
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .descriptor
                    .selection
                    .clone()
            } else {
                state.guest_provider.selection().cloned()
            };
            (
                session,
                state.chrome_generation,
                provider,
                expected_selection,
                state.youtube.managed_fallback,
            )
        };
        let (mut session, generation, provider, expected_selection, managed_youtube) = context;
        let result = tokio::task::spawn_blocking(move || {
            let observed = if session.is_alive() {
                if managed_youtube {
                    session.youtube_fallback_tabs().map_err(|e| e.to_string())
                } else {
                    session.content_tabs(&provider).map_err(|e| e.to_string())
                }
            } else {
                Err("Managed Chrome closed. Retry provider content.".into())
            };
            (session, observed)
        })
        .await;
        if !origin.owns(&self.lock()) {
            return;
        }
        let Ok((session, observed)) = result else {
            let _events = self.inner.room_event_guard();
            if !origin.owns(&self.lock()) {
                return;
            }
            self.provider_selection_error("Managed browser observation failed".into());
            return;
        };
        let mut session = Some(session);
        let current = {
            let state = self.lock();
            state
                .credentials
                .as_ref()
                .is_some_and(|c| c.room_id == room_id)
                && chrome_session_may_be_reinserted(&state, generation)
        };
        if !current {
            drop(session);
            return;
        }
        let selection_current = {
            let state = self.lock();
            let actual = if Self::is_host_role(&state) {
                state
                    .provider_room
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .descriptor
                    .selection
                    .clone()
            } else {
                state.guest_provider.selection().cloned()
            };
            actual == expected_selection
        };
        if !selection_current {
            self.restore_room_browser(session.take(), generation);
            return;
        }
        let tabs = match observed {
            Ok(tabs) => tabs,
            Err(error) => {
                self.restore_room_browser(session.take(), generation);
                self.provider_selection_error(error);
                return;
            }
        };
        if managed_youtube {
            // A fallback choice is for this exact verified video. Seeing a
            // different title in the managed window cannot replace the room
            // source, supply Ready or make it a candidate for any command.
            let current = |state: &AppRuntimeState| {
                state.chrome_generation == generation
                    && state.youtube.managed_fallback
                    && Self::selected_provider(state) == expected_selection
            };
            let verified: Vec<_> = tabs
                .into_iter()
                .filter(|tab| {
                    tab.issue.is_none()
                        && expected_selection.as_ref().is_some_and(|selection| {
                            tab.identity
                                .as_ref()
                                .is_some_and(|id| selection.matches_identity(id))
                                && tab.evidence.as_ref().is_some_and(|seen| {
                                    super::provider_playback::managed_youtube_evidence_matches(
                                        selection, seen,
                                    )
                                })
                        })
                })
                .collect();
            if self.observe_provider_health_if(&verified, current) {
                let is_host = Self::is_host_role(&self.lock());
                let pinned = if is_host {
                    let mut state = self.lock();
                    if !current(&state) {
                        None
                    } else if let [tab] = verified.as_slice() {
                        if Self::publish_provider_tab_locked(&mut state, tab.clone()).is_ok() {
                            Some(tab.clone())
                        } else {
                            None
                        }
                    } else {
                        Self::set_provider_selection_error(
                            &mut state, "The optional browser has not verified the selected video's active player. Return to Cinema or play separately without sync.".into());
                        None
                    }
                } else {
                    self.apply_guest_provider_observation_if(verified, current)
                };
                if let (Some(browser), Some(tab)) = (session.as_ref(), pinned.as_ref()) {
                    browser.pin_content_target(Some(tab));
                }
            }
            self.restore_room_browser(session.take(), generation);
            return; // Managed fallback's recovery pause uses RoomPlayback, not broad legacy polling.
        }
        let pause_targets: Vec<_> = tabs
            .iter()
            .filter(|t| t.identity.is_some() && t.evidence.is_some())
            .map(|t| t.target_id.clone())
            .collect();
        let host = Self::is_host_role(&self.lock());
        let healthy = self.observe_provider_health(&tabs);
        if !healthy {
            // Keep the owned browser so the strict pause below can still run.
        } else if host {
            let selected_target = self
                .lock()
                .provider_chooser
                .selected
                .as_ref()
                .map(|t| t.target_id.clone());
            let candidates: Vec<_> = tabs
                .into_iter()
                .filter(|t| {
                    if let Some(target) = &selected_target {
                        t.target_id == *target
                    } else {
                        t.identity.as_ref().is_some_and(|i| {
                            expected_selection
                                .as_ref()
                                .is_some_and(|s| s.matches_identity(i))
                        })
                    }
                })
                .collect();
            if let [tab] = candidates.as_slice() {
                let tab = tab.clone();
                if self.publish_provider_tab(tab.clone()).is_ok() {
                    session.as_ref().unwrap().pin_content_target(Some(&tab));
                } else {
                    self.provider_selection_error("The host's active video does not expose the selected content identity. Reopen a playable title in Chrome.".into());
                }
            } else {
                self.provider_selection_error("The host's selected provider tab closed. Reopen the selected content in Chrome.".into());
            }
        } else {
            let tab = self.apply_guest_provider_observation(tabs);
            if let Some(tab) = tab {
                session.as_ref().unwrap().pin_content_target(Some(&tab));
            }
        }
        if self.lock().sync.strict_sync_paused {
            let browser = session.take().unwrap();
            let provider = self
                .lock()
                .provider
                .provider_id
                .clone()
                .and_then(|p| crate::providers::sync::provider_id_from_str(&p));
            if let Some(provider) = provider {
                let paused = tokio::task::spawn_blocking(move || {
                    let mut failure = None;
                    for target in pause_targets {
                        let result = browser.legacy_target(&target).and_then(|mut page| {
                            let command = crate::providers::sync::command_for_action(
                                provider,
                                page.next_command_id(),
                                crate::providers::sync::ProviderSyncAction::Pause,
                            );
                            page.execute(&command)
                                .and_then(|r| crate::providers::sync::verify_action_result(&r))
                        });
                        if let Err(error) = result {
                            failure = Some(format!(
                                "Could not pause managed provider playback: {error}"
                            ));
                        }
                    }
                    (browser, failure)
                })
                .await;
                let _events = self.inner.room_event_guard();
                if !origin.owns(&self.lock()) {
                    return;
                }
                match paused {
                    Ok((browser, failure)) => {
                        session = Some(browser);
                        self.restore_room_browser(session.take(), generation);
                        if let Some(error) = failure {
                            self.provider_selection_error(error);
                        }
                        return;
                    }
                    Err(_) => self.provider_selection_error("Managed browser pause failed".into()),
                }
            } else {
                session = Some(browser);
            }
        }
        self.restore_room_browser(session.take(), generation);
    }

    pub(super) fn restore_room_browser(
        &self,
        session: Option<crate::providers::session::OwnedProviderSession>,
        generation: u64,
    ) {
        let mut stale = session;
        {
            let mut state = self.lock();
            if chrome_session_may_be_reinserted(&state, generation) {
                state.chrome_session = stale.take();
            }
        }
        drop(stale);
    }

    pub(super) fn apply_guest_provider_observation(
        &self,
        tabs: Vec<ContentTab>,
    ) -> Option<ContentTab> {
        self.apply_guest_provider_observation_if(tabs, |_| true)
    }

    pub(super) fn apply_guest_provider_observation_if(
        &self,
        tabs: Vec<ContentTab>,
        current: impl FnOnce(&AppRuntimeState) -> bool,
    ) -> Option<ContentTab> {
        let mut state = self.lock();
        if !current(&state) {
            return None;
        }
        let selection = state.guest_provider.selection()?.clone();
        let was_ready = state.guest_provider.state == ContentLoadingState::PlaybackReady;
        let matching: Vec<_> = tabs
            .iter()
            .filter(|t| {
                t.identity
                    .as_ref()
                    .is_some_and(|i| selection.matches_identity(i))
                    && t.issue.is_none()
                    && t.evidence.as_ref().is_some_and(|e| {
                        selection
                            .evidence
                            .matches(e, &selection.provider, &selection.content_id)
                    })
            })
            .collect();
        let selected = if matching.len() == 1 {
            Some(matching[0])
        } else {
            let focused: Vec<_> = matching.into_iter().filter(|t| t.focused).collect();
            if focused.len() == 1 {
                Some(focused[0])
            } else {
                None
            }
        };
        if let Some(tab) = selected {
            let next = if tab.playback_ready
                && matches!(
                    state.guest_provider.state,
                    ContentLoadingState::ContentConfirmed | ContentLoadingState::PlaybackReady
                ) {
                ContentLoadingState::PlaybackReady
            } else {
                ContentLoadingState::ContentConfirmed
            };
            if was_ready && next != ContentLoadingState::PlaybackReady {
                Self::invalidate_provider_content(&mut state);
            }
            if state
                .guest_provider
                .observe(next, tab.evidence.clone())
                .is_ok()
            {
                state.provider.readiness = if next == ContentLoadingState::PlaybackReady {
                    crate::providers::sync::ProviderReadiness::PlaybackReady
                } else {
                    crate::providers::sync::ProviderReadiness::Navigating
                };
                state.provider.state = if next == ContentLoadingState::PlaybackReady {
                    "PLAYBACK_READY · Your player matches the host's selected content"
                } else {
                    "CONTENT_CONFIRMED · Title and player identity match; checking playback"
                }
                .into();
                state.error = None;
                return Some(tab.clone());
            }
        }
        let auth = tabs
            .iter()
            .any(|t| t.issue.as_ref().is_some_and(|s| s.contains("Sign in")));
        let timed_out = state
            .provider_open_started
            .is_some_and(|t| t.elapsed() > Duration::from_secs(45));
        let next = if auth {
            ContentLoadingState::AuthRequired
        } else if timed_out {
            ContentLoadingState::Error
        } else {
            ContentLoadingState::Opening
        };
        if was_ready {
            Self::invalidate_provider_content(&mut state);
        }
        state.guest_provider.observe(next, None).ok();
        state.provider.readiness = if auth {
            crate::providers::sync::ProviderReadiness::LoginRequired
        } else {
            crate::providers::sync::ProviderReadiness::Navigating
        };
        state.provider.state = match next {
            ContentLoadingState::AuthRequired => {
                "AUTH_REQUIRED · Sign in on the provider's page, then open the host's title"
            }
            ContentLoadingState::Error => {
                "ERROR · Content could not be verified. Open the host's title in your chosen browser or retry"
            }
            _ => "OPENING · Waiting for the host's actual video; a homepage is not ready",
        }
        .into();
        state.local_participant.media_ready = false;
        state.sync.strict_sync_paused = true;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{
        content::parse_content,
        selection::{ContentEvidence, ContentLoadingState, ProviderRoomAuthority},
    };
    fn tab(id: &str) -> ContentTab {
        let mut tab = ContentTab {
            player: Some(crate::providers::playback::Observation {
                position_ms: 0,
                duration_ms: 90000,
                buffer_ms: 10000,
                ready_state: 4,
                paused: true,
                ended: false,
                seeking: false,
            }),
            target_id: "selected".into(),
            title: format!("Observed fixture {id}"),
            identity: Some(
                parse_content("youtube", &format!("https://www.youtube.com/watch?v={id}")).unwrap(),
            ),
            thumbnail_url: None,
            document_id: "fixture".into(),
            media_epoch: None,
            focused: true,
            visible: true,
            playback_ready: true,
            evidence: Some(ContentEvidence {
                title: format!("Observed fixture {id}"),
                duration_ms: 90_000,
                player_content_id: Some(id.into()),
            }),
            issue: None,
            selection_key: String::new(),
        };
        tab.selection_key = tab.selection_key();
        tab
    }
    fn descriptor(room: &str, id: &str) -> ProviderRoomDescriptor {
        let t = tab(id);
        let mut authority = ProviderRoomAuthority::default();
        authority
            .publish(room, t.identity.as_ref().unwrap(), t.evidence.unwrap())
            .unwrap();
        authority.descriptor
    }
    fn guest() -> AppRuntime {
        let runtime = AppRuntime::new();
        let credentials = RoomCredentials::generate();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".into();
            state.credentials = Some(credentials.clone());
        }
        runtime
            .receive_provider_descriptor(descriptor(&credentials.room_id, "abcdefghijk"))
            .unwrap();
        runtime
    }
    #[test]
    fn local_perfect_never_requires_provider_ack_and_explicit_abandonment_is_preserved() {
        let runtime = AppRuntime::new();
        assert!(AppRuntime::provider_peer_selection_ready(&runtime.lock()));
        let d = descriptor("room", "abcdefghijk");
        runtime.lock().provider_room.lock().unwrap().descriptor = d;
        assert!(!AppRuntime::provider_peer_selection_ready(&runtime.lock()));
        runtime
            .lock()
            .sync_coordinator
            .lock()
            .unwrap()
            .abandon_guest();
        assert!(AppRuntime::provider_peer_selection_ready(&runtime.lock()));
    }

    #[tokio::test]
    async fn provider_monitor_does_not_pause_local_perfect_playback() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.credentials = Some(RoomCredentials::generate());
            state.room_state = RoomState::Playing;
        }
        runtime.spawn_provider_selection_worker();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(runtime.lock().room_state, RoomState::Playing);
        assert!(runtime.lock().pending_operation_id.is_none());
        runtime.leave_party();
    }

    #[test]
    fn same_series_title_and_duration_do_not_verify_the_wrong_episode() {
        let runtime = AppRuntime::new();
        let credentials = RoomCredentials::generate();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".into();
            state.credentials = Some(credentials.clone());
        }
        let episode = |content| {
            parse_content(
                "netflix",
                &format!("https://www.netflix.com/watch/80181170?ep={content}"),
            )
            .unwrap()
        };
        let chosen = episode("80181171");
        let proof = ContentEvidence {
            title: "Same programme title".into(),
            duration_ms: 900_000,
            player_content_id: None,
        };
        let mut authority = ProviderRoomAuthority::default();
        authority
            .publish(&credentials.room_id, &chosen, proof.clone())
            .unwrap();
        runtime
            .receive_legacy_fixture_descriptor(authority.descriptor)
            .unwrap();
        let mut current = tab("abcdefghijk");
        current.identity = Some(episode("80181172"));
        current.evidence = Some(proof);
        assert!(runtime
            .apply_guest_provider_observation(vec![current.clone()])
            .is_none());
        assert!(!AppRuntime::local_media_genuinely_ready(&runtime.lock()));
        current.identity = Some(chosen);
        assert!(runtime
            .apply_guest_provider_observation(vec![current.clone()])
            .is_some());
        assert!(runtime
            .apply_guest_provider_observation(vec![current])
            .is_some());
        assert!(AppRuntime::local_media_genuinely_ready(&runtime.lock()));
    }

    #[test]
    fn guest_homepage_same_url_wrong_video_auth_and_timeout_never_become_ready() {
        let runtime = guest();
        assert_eq!(runtime.snapshot().provider.mode, "PROVIDER_SYNC");
        let mut wrong = tab("abcdefghijk");
        wrong.evidence.as_mut().unwrap().player_content_id = Some("dQw4w9WgXcQ".into());
        assert!(runtime
            .apply_guest_provider_observation(vec![wrong])
            .is_none());
        assert!(!AppRuntime::local_media_genuinely_ready(&runtime.lock()));
        let mut home = tab("abcdefghijk");
        home.identity = None;
        home.evidence = None;
        runtime.apply_guest_provider_observation(vec![home]);
        assert!(!runtime.snapshot().participants[0].media_ready);
        let mut login = tab("abcdefghijk");
        login.issue = Some("Sign in on the provider page".into());
        runtime.apply_guest_provider_observation(vec![login]);
        assert_eq!(
            runtime.lock().guest_provider.state,
            ContentLoadingState::AuthRequired
        );
        runtime.lock().provider_open_started = Some(Instant::now() - Duration::from_secs(46));
        runtime.apply_guest_provider_observation(vec![]);
        assert_eq!(
            runtime.lock().guest_provider.state,
            ContentLoadingState::Error
        );
        let snapshot = runtime.retry_room_provider().unwrap();
        assert_eq!(snapshot.provider.mode, "PROVIDER_SYNC");
        assert_eq!(
            runtime.lock().guest_provider.state,
            ContentLoadingState::Opening
        );
    }
    #[test]
    fn guest_confirms_identity_before_video_ready_and_buffer_loss_retracts_readiness() {
        let runtime = guest();
        let x = tab("abcdefghijk");
        runtime.apply_guest_provider_observation(vec![x.clone()]);
        assert_eq!(
            runtime.lock().guest_provider.state,
            ContentLoadingState::ContentConfirmed
        );
        assert!(!AppRuntime::local_media_genuinely_ready(&runtime.lock()));
        runtime.apply_guest_provider_observation(vec![x.clone()]);
        assert!(AppRuntime::local_media_genuinely_ready(&runtime.lock()));
        let (room_generation, playback_epoch) = {
            let state = runtime.lock();
            (state.session_generation, state.playback_intent_epoch)
        };
        runtime.lock().pending_operation_id = Some("scheduled-provider-play".into());
        let mut buffered = x;
        buffered.playback_ready = false;
        runtime.apply_guest_provider_observation(vec![buffered]);
        assert!(!AppRuntime::local_media_genuinely_ready(&runtime.lock()));
        assert!(!runtime.snapshot().participants[0].media_ready);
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
        runtime.apply_guest_provider_observation(vec![tab("abcdefghijk")]);
        let (room_generation, playback_epoch) = {
            let state = runtime.lock();
            (state.session_generation, state.playback_intent_epoch)
        };
        runtime.lock().pending_operation_id = Some("scheduled-before-timeout".into());
        runtime.provider_selection_error("Host selection request timed out".into());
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
    }
    // Use the actual one-host guest roster, provider descriptor application and
    // room event handler. No renderer guesses, real site, dialog or network.
    #[test]
    fn b1_guest_host_ready_does_not_follow_an_old_provider_title_across_replacement() {
        use crate::network::quic::{EventEnvelope, ReadinessRound, ServerEvent};
        let runtime = guest();
        let (room, mut authority) = {
            let mut s = runtime.lock();
            s.network.connected = true;
            s.invite = Some(crate::room::MoviePartyInvite {
                v: 1,
                protocol_major: crate::protocol::ENVELOPE_V_MAJOR,
                protocol_minor: crate::protocol::ENVELOPE_V_MINOR,
                room_id: s.credentials.as_ref().unwrap().room_id.clone(),
                join_secret: "synthetic".into(),
                host_device_id: "host-owned-fixture".into(),
                host_ip: "127.0.0.1".into(),
                host_port: 1,
                server_certificate_fingerprint: "fixture".into(),
                expires_at_ms: i64::MAX,
            });
            s.peers.upsert(ParticipantSnapshot {
                id: "host-owned-fixture".into(),
                display_name: "Host".into(),
                role: "Host".into(),
                connected: true,
                media_ready: false,
                camera_enabled: false,
                microphone_enabled: false,
                buffer_ahead_ms: 8000,
            });
            let a = ProviderRoomAuthority {
                descriptor: s.guest_provider.descriptor.clone().unwrap(),
                ..Default::default()
            };
            (s.credentials.as_ref().unwrap().room_id.clone(), a)
        };
        let update = |seq: u64,
                      n: u64,
                      context: Option<crate::providers::selection::SelectionContext>,
                      source: Option<String>,
                      host_ready: bool| {
            let event = ServerEvent::CoordinatorStateUpdate {
                host_ready,
                guest_ready: false,
                coordinator_play_state: "READYCHECK".into(),
                buffer_ahead_ms: 8000,
                readiness_round: Some(ReadinessRound { number: n, source }),
            };
            let event = match context {
                Some(context) => ServerEvent::ProviderPlayback {
                    context,
                    event: Box::new(event),
                },
                None => event,
            };
            let envelope = EventEnvelope {
                v_major: crate::protocol::ENVELOPE_V_MAJOR,
                v_minor: crate::protocol::ENVELOPE_V_MINOR,
                room_id: room.clone(),
                seq,
                sender: "host-owned-fixture".into(),
                sent_mono_us: n + 1,
                event,
            };
            AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());
        };
        let shown = || {
            AppRuntime::provider_content_snapshot(&runtime.lock())
                .unwrap()
                .peer_state
        };
        let old = AppRuntime::ballot_source(&runtime.lock()).unwrap();
        let old_context = runtime.lock().guest_provider.selection().unwrap().context();
        update(100, 3, None, Some(old.clone()), true);
        assert_ne!(
            shown(),
            ContentLoadingState::PlaybackReady,
            "an unwrapped coordinator event cannot mark an authorized title ready"
        );
        update(101, 3, Some(old_context.clone()), Some(old.clone()), true);
        assert_eq!(shown(), ContentLoadingState::PlaybackReady);
        let next = tab("zyxwvutsrqp");
        authority
            .publish(
                &room,
                next.identity.as_ref().unwrap(),
                next.evidence.unwrap(),
            )
            .unwrap();
        assert!(runtime
            .receive_provider_descriptor(authority.descriptor)
            .unwrap());
        let current = AppRuntime::ballot_source(&runtime.lock()).unwrap();
        assert_ne!(old, current);
        assert_ne!(shown(), ContentLoadingState::PlaybackReady);
        update(102, 3, Some(old_context.clone()), Some(old.clone()), true);
        assert_ne!(
            shown(),
            ContentLoadingState::PlaybackReady,
            "a queued heartbeat for the first title must not mark the second title ready"
        );
        let current_context = runtime.lock().guest_provider.selection().unwrap().context();
        update(
            103,
            4,
            Some(current_context.clone()),
            Some(current.clone()),
            true,
        );
        assert_eq!(shown(), ContentLoadingState::PlaybackReady);
        update(104, 5, Some(old_context), Some(old), false);
        assert_eq!(
            shown(),
            ContentLoadingState::PlaybackReady,
            "a delayed old context cannot clear current readiness"
        );
        update(105, 4, Some(current_context), Some(current), false);
        assert_ne!(shown(), ContentLoadingState::PlaybackReady);
    }
    #[test]
    fn stale_selection_preserves_newer_verified_runtime_state() {
        let runtime = guest();
        let old = runtime.lock().guest_provider.descriptor.clone().unwrap();
        let mut newer = old.clone();
        let selected = newer.selection.as_mut().unwrap();
        selected.host_sequence += 1;
        selected.content_revision += 1;
        runtime.receive_provider_descriptor(newer).unwrap();
        runtime.apply_guest_provider_observation(vec![tab("abcdefghijk")]);
        runtime.apply_guest_provider_observation(vec![tab("abcdefghijk")]);
        assert!(!runtime.receive_provider_descriptor(old).unwrap());
        assert_eq!(
            runtime.lock().guest_provider.state,
            ContentLoadingState::PlaybackReady
        );
    }

    #[test]
    fn duplicate_delivery_does_not_reopen_or_reset_confirmed_content() {
        let runtime = guest();
        let x = tab("abcdefghijk");
        runtime.apply_guest_provider_observation(vec![x.clone()]);
        runtime.apply_guest_provider_observation(vec![x]);
        let descriptor = runtime.lock().guest_provider.descriptor.clone().unwrap();
        runtime.lock().provider_open_attempt = Some((descriptor.state_epoch.clone(), 1));
        assert!(!runtime
            .receive_provider_descriptor(descriptor.clone())
            .unwrap());
        assert_eq!(
            runtime.lock().guest_provider.state,
            ContentLoadingState::PlaybackReady
        );
        assert_eq!(
            runtime.lock().provider_open_attempt,
            Some((descriptor.state_epoch, 1))
        );
    }
    #[test]
    fn host_authority_cannot_be_forged_by_guest_or_conflicting_room_event() {
        let runtime = guest();
        let current = runtime.lock().guest_provider.selection().cloned().unwrap();
        let mut forged = current.clone();
        forged.host_sequence += 1;
        forged.content_revision += 1;
        let event = QuicServerEvent::ProviderSelection {
            selection: forged,
            manual_sync: false,
        };

        let envelope = EventEnvelope {
            v_major: 1,
            v_minor: 0,
            room_id: current.room_id,
            seq: 9999,
            sender: "guest-forged-host".into(),
            sent_mono_us: 0,
            event: event.clone(),
        };
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, event);
        assert_eq!(
            runtime
                .lock()
                .guest_provider
                .selection()
                .unwrap()
                .host_sequence,
            1
        );
        assert!(runtime.publish_provider_tab(tab("dQw4w9WgXcQ")).is_err());
        let host = AppRuntime::new();
        assert!(host.retry_room_provider().is_err());
    }
    /// M5B: limited (manual) mode belongs to the room, not to each device. The
    /// guest used to read its own local flag while rebuilding the descriptor, so
    /// a host toggle never reached it and both screens disagreed about who was
    /// driving playback. The mode now travels with the selection event.
    #[test]
    fn guest_learns_the_hosts_manual_sync_mode_from_the_room_event() {
        let runtime = guest();
        let current = runtime.lock().guest_provider.selection().cloned().unwrap();
        {
            let mut state = runtime.lock();
            state.invite = Some(crate::room::MoviePartyInvite {
                v: 1,
                protocol_major: crate::protocol::ENVELOPE_V_MAJOR,
                protocol_minor: crate::protocol::ENVELOPE_V_MINOR,
                room_id: current.room_id.clone(),
                join_secret: "test-join-secret".into(),
                host_device_id: "host-device".into(),
                host_ip: "127.0.0.1".into(),
                host_port: 1,
                server_certificate_fingerprint: "fingerprint".into(),
                expires_at_ms: i64::MAX,
            });
        }
        assert!(!runtime.snapshot().provider.manual_sync);
        for (seq, manual_sync) in [(10u64, true), (11, false), (12, true)] {
            let event = QuicServerEvent::ProviderSelection {
                selection: current.clone(),
                manual_sync,
            };
            let envelope = EventEnvelope {
                v_major: crate::protocol::ENVELOPE_V_MAJOR,
                v_minor: crate::protocol::ENVELOPE_V_MINOR,
                room_id: current.room_id.clone(),
                seq,
                sender: "host-device".into(),
                sent_mono_us: 0,
                event: event.clone(),
            };
            AppRuntime::apply_peer_event(&runtime.inner, &envelope, event);
            assert_eq!(runtime.snapshot().provider.manual_sync, manual_sync);
        }
    }
    #[test]
    fn stale_provider_playback_cannot_set_a_new_pending_operation() {
        let runtime = guest();
        let selected = runtime.lock().guest_provider.selection().cloned().unwrap();
        let event = QuicServerEvent::PlayPrepare {
            operation_id: "old-op".into(),
            target_position_ms: 0,
            minimum_buffer_ms: 5000,
        };
        let envelope = EventEnvelope {
            v_major: 1,
            v_minor: 0,
            room_id: selected.room_id.clone(),
            seq: 1000,
            sender: "unauthorized".into(),
            sent_mono_us: 0,
            event: event.clone(),
        };
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, event.clone());
        assert!(runtime.lock().pending_operation_id.is_none());
        let mut context = selected.context();
        context.host_sequence += 1;
        let wrapped = QuicServerEvent::ProviderPlayback {
            context,
            event: Box::new(event),
        };
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, wrapped);
        assert!(runtime.lock().pending_operation_id.is_none());
    }
    #[test]
    fn m38_late_protected_selection_retires_prior_player_and_allows_supported_recovery() {
        let runtime = guest();
        let current = runtime.lock().guest_provider.descriptor.clone().unwrap();
        {
            let mut state = runtime.lock();
            state.youtube.enabled = true;
            state.youtube.chosen = true;
            state.youtube.lease = Some("old-player".into());
        }
        runtime.apply_guest_provider_observation(vec![tab("abcdefghijk")]);
        runtime.apply_guest_provider_observation(vec![tab("abcdefghijk")]);
        assert_eq!(
            runtime.lock().guest_provider.state,
            ContentLoadingState::PlaybackReady
        );
        let mut authority = ProviderRoomAuthority {
            descriptor: current,
            ..Default::default()
        };
        let room = runtime.lock().credentials.as_ref().unwrap().room_id.clone();
        authority
            .publish(
                &room,
                &parse_content("netflix", "https://www.netflix.com/watch/12345678").unwrap(),
                ContentEvidence {
                    title: "Legacy fixture".into(),
                    duration_ms: 10_000,
                    player_content_id: Some("12345678".into()),
                },
            )
            .unwrap();
        let blocked = authority.descriptor.clone();
        assert!(runtime
            .receive_provider_descriptor(blocked.clone())
            .is_err());
        {
            let state = runtime.lock();
            assert!(state.youtube.lease.is_none());
            assert!(!state.youtube.enabled);
            assert!(state.provider_open_consent.is_none());
            assert_eq!(state.guest_provider.state, ContentLoadingState::Error);
            assert!(!state.local_participant.media_ready);
            assert_eq!(state.credentials.as_ref().unwrap().room_id, room);
        }
        let valid = tab("dQw4w9WgXcQ");
        authority
            .publish(
                &room,
                valid.identity.as_ref().unwrap(),
                valid.evidence.clone().unwrap(),
            )
            .unwrap();
        assert!(runtime
            .receive_provider_descriptor(authority.descriptor)
            .unwrap());
        assert!(runtime.lock().youtube.enabled);
        assert!(
            !runtime.receive_provider_descriptor(blocked).unwrap(),
            "late old protected revision cannot invalidate newer source"
        );
        runtime.apply_guest_provider_observation(vec![valid.clone()]);
        runtime.apply_guest_provider_observation(vec![valid]);
        assert_eq!(
            runtime.lock().guest_provider.state,
            ContentLoadingState::PlaybackReady
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn m38_legacy_protected_room_is_rejected_at_authenticated_join() {
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        let host = AppRuntime::new();
        let mut legacy = tab("abcdefghijk");
        legacy.identity =
            Some(parse_content("netflix", "https://www.netflix.com/watch/12345678").unwrap());
        legacy.evidence.as_mut().unwrap().player_content_id = Some("12345678".into());
        {
            let mut state = host.lock();
            state.provider.mode = "PROVIDER_SYNC".into();
            state.provider.provider_id = Some("netflix".into());
            state.provider.url = legacy.identity.as_ref().map(|i| i.allowed_url.clone());
            state.provider.readiness = crate::providers::sync::ProviderReadiness::PlaybackReady;
            state.provider_chooser.selected = Some(legacy);
        }
        // A fixture simulates an older peer. No provider browser/account is opened.
        let hosted = host.create_local_party(None, true).await.unwrap();
        let guest = AppRuntime::new();
        guest.set_room_browser_launcher(Arc::new(|_, _| {
            panic!("legacy protected service must not launch")
        }));
        let error = guest
            .join_party(hosted.room.invite_code.unwrap())
            .await
            .unwrap_err();
        assert!(error.contains("browser only"), "{error}");
        assert!(guest.lock().client.is_none());
        assert!(guest.lock().guest_provider.selection().is_none());
        assert!(!guest.snapshot().participants[0].media_ready);
        host.leave_party();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn actual_join_preserves_provider_sync_and_propagates_new_host_content() {
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        let host = AppRuntime::new();
        let first = tab("dQw4w9WgXcQ");
        {
            let mut state = host.lock();
            state.provider.mode = "PROVIDER_SYNC".into();
            state.provider.provider_id = Some("youtube".into());
            state.provider.url = first.identity.as_ref().map(|i| i.allowed_url.clone());
            state.provider.readiness = crate::providers::sync::ProviderReadiness::PlaybackReady;
            state.provider_chooser.selected = Some(first);
        }
        let hosted = host.create_local_party(None, true).await.unwrap();
        let guest = AppRuntime::new();
        let joined = guest
            .join_party(hosted.room.invite_code.unwrap())
            .await
            .unwrap();
        // This is a simulated player-observation test over real QUIC; do not
        // open Chrome or claim a functional provider desktop test.
        if let Some(task) = guest.lock().provider_selection_task.take() {
            task.abort();
        }
        assert_eq!(joined.provider.mode, "PROVIDER_SYNC");
        assert_eq!(
            joined
                .provider_content
                .unwrap()
                .selection
                .unwrap()
                .content_id,
            "dQw4w9WgXcQ"
        );
        let old_context = guest.lock().guest_provider.selection().unwrap().context();
        host.publish_provider_tab(tab("abcdefghijk")).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while guest.lock().guest_provider.selection().unwrap().content_id != "abcdefghijk" {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // A delayed command from the authenticated host must still be rejected
        // when it belongs to the previous content revision.
        let stale_play = QuicServerEvent::ProviderPlayback {
            context: old_context,
            event: Box::new(QuicServerEvent::PlayPrepare {
                operation_id: "delayed-old-content".into(),
                target_position_ms: 0,
                minimum_buffer_ms: 5000,
            }),
        };
        let envelope = {
            let state = guest.lock();
            EventEnvelope {
                v_major: 1,
                v_minor: 0,
                room_id: state.credentials.as_ref().unwrap().room_id.clone(),
                seq: 999_999,
                sender: state.invite.as_ref().unwrap().host_device_id.clone(),
                sent_mono_us: 0,
                event: stale_play.clone(),
            }
        };
        AppRuntime::apply_peer_event(&guest.inner, &envelope, stale_play);
        assert!(guest.lock().pending_operation_id.is_none());
        guest.apply_guest_provider_observation(vec![tab("abcdefghijk")]);
        guest.apply_guest_provider_observation(vec![tab("abcdefghijk")]);
        let (client, ack) = {
            let state = guest.lock();
            (
                state.client.clone().unwrap(),
                state.guest_provider.current_ack().unwrap(),
            )
        };
        assert!(client.acknowledge_provider(ack).await.unwrap());
        assert!(host.lock().provider_room.lock().unwrap().guest_ready());
        use super::super::provider_evidence::{Axis, Fact};
        let facts = || host.snapshot().provider_content.unwrap().evidence.unwrap();
        assert!(facts().contains(&(Axis::Title, Fact::Selected, Fact::Matched)));
        assert_eq!(
            facts().iter().find(|r| r.0 == Axis::Player).unwrap().2,
            Fact::Ready
        );
        // Same title, same device id, retired seat generation: no attribution.
        let authority = host.lock().provider_room.clone();
        let (id, seat) = authority.lock().unwrap().ack_seat.clone().unwrap();
        authority.lock().unwrap().ack_seat = Some((id, seat.wrapping_add(1)));
        assert!(facts().contains(&(Axis::Title, Fact::Selected, Fact::Unknown)));
        assert_eq!(
            facts().iter().find(|r| r.0 == Axis::Player).unwrap().2,
            Fact::Unknown
        );
        assert_eq!(guest.snapshot().provider.mode, "PROVIDER_SYNC");
        guest.leave_party();
        host.leave_party();
        assert!(guest.lock().provider_selection_task.is_none());
    }
    #[tokio::test]
    async fn p2_companion_observer_does_not_consume_the_explicit_handoff() {
        use crate::app_runtime::browser_preferences::{BrowserChoice, BrowserPreferences};
        let runtime = AppRuntime::new();
        let credentials = RoomCredentials::generate();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".into();
            state.credentials = Some(credentials.clone());
            state.invite = Some(room::MoviePartyInvite {
                v: 1,
                protocol_major: crate::protocol::ENVELOPE_V_MAJOR,
                protocol_minor: crate::protocol::ENVELOPE_V_MINOR,
                room_id: credentials.room_id.clone(),
                join_secret: credentials.join_secret.clone(),
                host_device_id: "fixture-host".into(),
                host_ip: "127.0.0.1".into(),
                host_port: 1,
                server_certificate_fingerprint: String::new(),
                expires_at_ms: i64::MAX,
            });
        }
        let path = std::env::temp_dir().join(format!("mp-p2-browser-{}.json", Uuid::now_v7()));
        runtime.load_browser_preferences(path.clone());
        runtime
            .save_browser_preferences(BrowserPreferences {
                preferred: BrowserChoice::Chrome,
                ..BrowserPreferences::default()
            })
            .unwrap();
        std::fs::remove_file(path).unwrap();
        let identity = parse_content("netflix", "https://www.netflix.com/watch/12345678").unwrap();
        let mut authority = ProviderRoomAuthority::default();
        authority
            .publish(
                &credentials.room_id,
                &identity,
                ContentEvidence {
                    title: "Synthetic chosen title".into(),
                    duration_ms: 10_000,
                    player_content_id: Some(identity.content_id.clone()),
                },
            )
            .unwrap();
        runtime
            .receive_legacy_fixture_descriptor(authority.descriptor)
            .unwrap();
        runtime
            .open_guest_provider_if_needed(&credentials.room_id)
            .await;
        runtime
            .open_existing_guest_destination(|_, _, _| panic!("no action approved"))
            .unwrap();
        runtime.retry_room_provider().unwrap();
        runtime
            .open_guest_provider_if_needed(&credentials.room_id)
            .await;
        let mut opens = 0;
        runtime
            .open_existing_guest_destination(|choice, provider, url| {
                assert_eq!(choice, BrowserChoice::Chrome);
                assert_eq!(provider, "netflix");
                assert_eq!(url, identity.allowed_url);
                opens += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(opens, 1);
        runtime
            .open_existing_guest_destination(|_, _, _| panic!("approval was one-shot"))
            .unwrap();
    }

    #[tokio::test]
    async fn p2_managed_browser_requires_explicit_guest_approval_and_leave_retires_it() {
        let runtime = guest();
        let launches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = launches.clone();
        runtime.set_room_browser_launcher(Arc::new(move |_, _| {
            observed.fetch_add(1, Ordering::Relaxed);
            Err("fixture has no installed browser".into())
        }));
        let room = runtime.lock().credentials.as_ref().unwrap().room_id.clone();
        runtime.open_guest_provider_if_needed(&room).await;
        assert_eq!(
            runtime.lock().guest_provider.state,
            ContentLoadingState::Opening
        );
        assert!(
            runtime.lock().provider_open_attempt.is_none(),
            "joining does not launch"
        );
        assert_eq!(launches.load(Ordering::Relaxed), 0);
        runtime.retry_room_provider().unwrap();
        let mut authority = ProviderRoomAuthority {
            descriptor: runtime.lock().guest_provider.descriptor.clone().unwrap(),
            ..ProviderRoomAuthority::default()
        };
        let next = tab("dQw4w9WgXcQ");
        authority
            .publish(
                &room,
                next.identity.as_ref().unwrap(),
                next.evidence.unwrap(),
            )
            .unwrap();
        runtime
            .receive_provider_descriptor(authority.descriptor)
            .unwrap();
        runtime.open_guest_provider_if_needed(&room).await;
        assert_eq!(
            launches.load(Ordering::Relaxed),
            0,
            "new content needs fresh approval"
        );
        runtime.retry_room_provider().unwrap();
        runtime.open_guest_provider_if_needed(&room).await;
        assert_eq!(
            runtime.lock().guest_provider.state,
            ContentLoadingState::Error
        );
        assert!(runtime.snapshot().error.is_some());
        assert_eq!(runtime.snapshot().provider.mode, "PROVIDER_SYNC");
        runtime.open_guest_provider_if_needed(&room).await;
        assert_eq!(
            launches.load(Ordering::Relaxed),
            1,
            "polling does not repeat failed launch"
        );
        runtime.leave_party();
        assert!(runtime.snapshot().provider_content.is_none());
    }

    fn current_test_scope(state: &AppRuntimeState) -> super::super::youtube::YoutubeScope {
        let selected = AppRuntime::selected_provider(state).unwrap();
        super::super::youtube::YoutubeScope {
            room_id: state.credentials.as_ref().unwrap().room_id.clone(),
            generation: state.session_generation,
            video_id: selected.content_id.clone(),
            selection: Some(selected.context()),
            expected_lease: state.youtube.lease.clone(),
        }
    }

    #[tokio::test]
    async fn b1_room_official_fixture_requires_actual_live_room() {
        let runtime = guest();
        assert!(!AppRuntime::has_live_room(&runtime.lock()));
        let expected = current_test_scope(&runtime.lock());
        assert!(runtime
            .open_confirmed_official(
                super::super::youtube::OfficialRequest::Room(&expected),
                |_| async { panic!("credentials alone cannot prompt") },
                |_| panic!("detached room")
            )
            .await
            .is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn b1_room_official_fixture_current_scope_consent_canonical_only() {
        use super::super::youtube::{OfficialRequest, YoutubeScope};
        let _network = super::super::tests::loopback_env_lock().lock().await;
        struct B1Fixture {
            path: PathBuf,
            old_loopback: Option<std::ffi::OsString>,
        }
        impl Drop for B1Fixture {
            fn drop(&mut self) {
                if let Some(old) = self.old_loopback.take() {
                    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", old);
                } else {
                    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
                }
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }
        let fixture = B1Fixture {
            path: std::env::temp_dir().join(format!("mp-b1-room-scope-{}", Uuid::now_v7())),
            old_loopback: std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK"),
        };
        std::fs::create_dir_all(&fixture.path).unwrap();
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        let runtime = |role: &str| {
            let r = AppRuntime::new_with_key_store_for_test(Arc::new(
                crate::secure::FakeKeyStore::new(),
            ));
            r.init_db_at_path(&fixture.path.join(format!("{role}.sqlite3")));
            r.init_cache_root_for_test(fixture.path.join(role));
            r.set_room_browser_launcher(Arc::new(|_, _| {
                panic!("B1 candidate fixture must never open a browser")
            }));
            r
        };
        let host = runtime("host");
        let guest = runtime("guest");
        let first = tab("abcdefghijk");
        {
            let mut state = host.lock();
            state.provider.mode = "PROVIDER_SYNC".into();
            state.provider.provider_id = Some("youtube".into());
            state.provider.url = first.identity.as_ref().map(|i| i.allowed_url.clone());
            state.provider.readiness = crate::providers::sync::ProviderReadiness::PlaybackReady;
            state.provider_chooser.selected = Some(first);
        }
        let hosted = host.create_local_party(None, true).await.unwrap();
        guest
            .join_party(hosted.room.invite_code.unwrap())
            .await
            .unwrap();
        if let Some(task) = guest.lock().provider_selection_task.take() {
            task.abort();
        }
        let host_scope = current_test_scope(&host.lock());
        let guest_scope = current_test_scope(&guest.lock());
        assert!(AppRuntime::is_host_role(&host.lock()));
        assert!(!AppRuntime::is_host_role(&guest.lock()));
        assert_eq!(host_scope.room_id, guest_scope.room_id);
        assert_eq!(host_scope.selection, guest_scope.selection);
        let expected = AppRuntime::selected_provider(&host.lock())
            .unwrap()
            .canonical_url;
        let no_prompt = |_| async { panic!("stale or disabled request must not prompt") };
        let no_open =
            |_: &str| -> Result<(), String> { panic!("stale or unapproved request must not open") };
        for (runtime, scope, label) in [
            (&host, &host_scope, "host"),
            (&guest, &guest_scope, "guest"),
        ] {
            runtime.load_browser_preferences(fixture.path.join(format!("{label}-window.json")));
            let request = OfficialRequest::Room(scope);
            assert!(runtime
                .open_confirmed_official(request, no_prompt, no_open)
                .await
                .is_err());
            let mut settings = runtime.browser_preferences();
            settings.allow_official_window = true;
            runtime.save_browser_preferences(settings).unwrap();
            runtime
                .open_confirmed_official(request, |_| async { false }, no_open)
                .await
                .unwrap();
            let calls = std::cell::Cell::new(0);
            runtime
                .open_confirmed_official(
                    request,
                    |url| {
                        assert_eq!(url, expected);
                        async { true }
                    },
                    |url| {
                        assert_eq!(url, expected);
                        calls.set(calls.get() + 1);
                        Ok(())
                    },
                )
                .await
                .unwrap();
            assert_eq!(calls.get(), 1);
        }
        let context = guest_scope.selection.clone().unwrap();
        let mut wrong_epoch = context.clone();
        wrong_epoch.state_epoch = Uuid::now_v7().to_string();
        let mut wrong_seq = context.clone();
        wrong_seq.host_sequence += 1;
        let mut wrong_rev = context;
        wrong_rev.content_revision += 1;
        for wrong in [
            YoutubeScope {
                room_id: "other-local-room".into(),
                ..guest_scope.clone()
            },
            YoutubeScope {
                generation: guest_scope.generation.wrapping_add(1),
                ..guest_scope.clone()
            },
            YoutubeScope {
                video_id: "different-id".into(),
                ..guest_scope.clone()
            },
            YoutubeScope {
                selection: None,
                ..guest_scope.clone()
            },
            YoutubeScope {
                expected_lease: Some("retired-lease".into()),
                ..guest_scope.clone()
            },
            YoutubeScope {
                selection: Some(wrong_epoch),
                ..guest_scope.clone()
            },
            YoutubeScope {
                selection: Some(wrong_seq),
                ..guest_scope.clone()
            },
            YoutubeScope {
                selection: Some(wrong_rev),
                ..guest_scope.clone()
            },
        ] {
            assert!(guest
                .open_confirmed_official(OfficialRequest::Room(&wrong), no_prompt, no_open)
                .await
                .is_err());
        }
        // Test-only accepted descriptor update on the actual joined guest.
        // Same provider and same canonical URL, new authoritative revision.
        let mut newer = guest.lock().guest_provider.descriptor.clone().unwrap();
        let selection = newer.selection.as_mut().unwrap();
        selection.host_sequence += 1;
        selection.content_revision += 1;
        assert!(guest.receive_provider_descriptor(newer).unwrap());
        let new_scope = current_test_scope(&guest.lock());
        assert_eq!(new_scope.video_id, guest_scope.video_id);
        assert_ne!(new_scope.selection, guest_scope.selection);
        assert!(guest
            .open_confirmed_official(OfficialRequest::Room(&guest_scope), no_prompt, no_open)
            .await
            .is_err());
        guest
            .open_confirmed_official(
                OfficialRequest::Room(&new_scope),
                |_| async { true },
                |url| {
                    assert_eq!(url, expected);
                    Ok(())
                },
            )
            .await
            .unwrap();
        assert!(guest
            .open_confirmed_official(
                OfficialRequest::Room(&new_scope),
                |_| async {
                    guest.set_privacy_mode(true);
                    guest.set_privacy_mode(false);
                    true
                },
                no_open
            )
            .await
            .is_err());
        guest.leave_party();
        assert!(guest
            .open_confirmed_official(OfficialRequest::Room(&new_scope), no_prompt, no_open)
            .await
            .is_err());
        host.leave_party();
    }
}
