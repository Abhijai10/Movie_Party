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
/// Private one-use snapshot for a native confirmation. No renderer or peer can
/// manufacture the acknowledgement, or obtain reusable authority from it.
#[derive(Clone, PartialEq, Eq)]
struct OfficialOffer {
    generation: u64,
    canonical: String,
    local_host: bool,
    privacy_epoch: u64,
    preference_generation: u64,
}
// Navigation only, process-local, one outstanding ticket. This isn't a
// provider callback, an account token or access to a title. Store only the
// native canonical public destination or an existing local history ID.
#[derive(Clone)]
enum ReturnRoute {
    Discovery {
        provider: String,
        title: Option<String>,
    },
    Saved(String),
}
#[derive(Clone)]
pub(super) struct ManualProviderReturn {
    id: String,
    opened: Instant,
    route: ReturnRoute,
    offer: OfficialOffer,
}
/// Native origin of one explicit local playback request. A saved item is
/// resolved from this device, not from renderer-supplied history metadata.
#[derive(Clone, Copy)]
pub(crate) enum OfficialRequest<'a> {
    Room(&'a YoutubeScope),
    Discovery {
        provider: &'a str,
        title: Option<&'a str>,
    },
    Saved(&'a str),
}

struct ManagedApproval {
    scope: YoutubeScope,
    offer: OfficialOffer,
    started: Instant,
}

/// Native-only, scoped to one explicit local confirmation and one process spawn.
/// Never hold a runtime or preference lock while preparing a profile or waiting for startup.
pub(crate) struct ManagedSpawn {
    runtime: AppRuntime,
    approval: ManagedApproval,
    generation: u64,
}
impl ManagedSpawn {
    pub(crate) fn dispatch<T>(self, spawn: impl FnOnce() -> T) -> Result<T, String> {
        let state = self.runtime.lock();
        if !state.youtube.handoff || state.chrome_generation != self.generation {
            return Err("The requested browser switch was retired.".into());
        }
        self.approval.check(&self.runtime, &state, spawn)
    }
}
impl ManagedApproval {
    fn check<T>(
        &self,
        runtime: &AppRuntime,
        state: &AppRuntimeState,
        action: impl FnOnce() -> T,
    ) -> Result<T, String> {
        self.scope.check(state)?;
        if self.started.elapsed() >= Duration::from_secs(60)
            || state.shutting_down
            || !AppRuntime::has_live_room(state)
            || self.offer.local_host != AppRuntime::is_host_role(state)
            || self.offer.privacy_epoch != state.manual_website_privacy_epoch
            || !AppRuntime::managed_youtube_content_eligible(state)
            || AppRuntime::selected_provider(state)
                .as_ref()
                .is_none_or(|s| s.canonical_url != self.offer.canonical)
        {
            return Err("The requested title, room or playback permission changed.".into());
        }
        runtime.with_official_window(|epoch| {
            if self.offer.preference_generation != epoch {
                return Err("The browser preference changed. Choose again.".into());
            }
            Ok(action())
        })
    }
}

impl AppRuntime {
    pub(crate) fn finish_manual_provider_return(&self, ticket: &str) -> Result<(), String> {
        const STALE: &str = "This step expired or changed. Choose the current title again.";
        // Prevent an older return from completing while a new explicit native
        // confirmation is in flight. This does not hold a source lock over UI.
        let _prompt = self
            .inner
            .official_dialog
            .try_acquire()
            .map_err(|_| STALE)?;
        let task = self
            .inner
            .manual_provider_return
            .lock()
            .map_err(|_| STALE)?
            .take_if(|t| t.id == ticket)
            .ok_or(STALE)?;
        if task.opened.elapsed() >= Duration::from_secs(600) {
            return Err(STALE.into());
        }
        let request = match &task.route {
            ReturnRoute::Discovery { provider, title } => OfficialRequest::Discovery {
                provider,
                title: title.as_deref(),
            },
            ReturnRoute::Saved(id) => OfficialRequest::Saved(id),
        };
        self.with_official_offer(request, |now| {
            if now == task.offer {
                Ok(())
            } else {
                Err(STALE.into())
            }
        })
    }
    /// A local status read never contacts a provider or opens anything. Match
    /// an exact task and re-check the same native room/privacy/preferences and
    /// saved-title authority as completion. Never expose its URL to IPC.
    pub(crate) fn manual_provider_connection_status(
        &self,
        ticket: &str,
    ) -> provider_connection::ManualConnectionView {
        use provider_connection::ManualConnectionView as View;
        let task = match self.inner.manual_provider_return.lock() {
            Ok(state) => state.as_ref().filter(|t| t.id == ticket).cloned(),
            Err(_) => None,
        };
        let Some(task) = task else {
            return View::unavailable();
        };
        let ttl = Duration::from_secs(600);
        if task.opened.elapsed() >= ttl {
            let _ = self.cancel_manual_provider_connection(ticket);
            return View::expired();
        }
        let request = match &task.route {
            ReturnRoute::Discovery { provider, title } => OfficialRequest::Discovery {
                provider,
                title: title.as_deref(),
            },
            ReturnRoute::Saved(id) => OfficialRequest::Saved(id),
        };
        let checked = self.with_official_offer(request, |now| {
            if now != task.offer {
                return Err("Continuation retired.".into());
            }
            // Recheck exact task under the same lock order as opening. A stale
            // read cannot restore a superseded or cancelled task.
            let state = self
                .inner
                .manual_provider_return
                .lock()
                .map_err(|_| "Continuation unavailable.")?;
            let current = state
                .as_ref()
                .filter(|t| t.id == ticket)
                .ok_or("Continuation retired.")?;
            let remaining = ttl.saturating_sub(current.opened.elapsed());
            if remaining.is_zero() {
                return Ok(View::expired());
            }
            Ok(View::pending(
                current.id.clone(),
                remaining.as_millis().max(1) as u64,
            ))
        });
        match checked {
            Ok(view)
                if view.phase
                    == provider_connection::ManualConnectionPhase::WebsiteSessionUnverified =>
            {
                view
            }
            Ok(view) => {
                let _ = self.cancel_manual_provider_connection(ticket);
                view
            }
            Err(_) => {
                let _ = self.cancel_manual_provider_connection(ticket);
                View::unavailable()
            }
        }
    }

    /// Exact cancellation never consumes another task, contacts a provider,
    /// requests focus or grants any room access.
    pub(crate) fn cancel_manual_provider_connection(
        &self,
        ticket: &str,
    ) -> provider_connection::ManualConnectionView {
        use provider_connection::ManualConnectionView as View;
        match self.inner.manual_provider_return.lock() {
            Ok(mut state) => {
                if state.take_if(|t| t.id == ticket).is_some() {
                    View::cancelled()
                } else {
                    View::unavailable()
                }
            }
            Err(_) => View::unavailable(),
        }
    }

    pub(crate) fn complete_manual_provider_connection(
        &self,
        ticket: &str,
    ) -> provider_connection::ManualConnectionView {
        use provider_connection::{ManualConnectionPhase, ManualConnectionView as View};
        let status = self.manual_provider_connection_status(ticket);
        if status.phase != ManualConnectionPhase::WebsiteSessionUnverified {
            return status;
        }
        // The existing native one-use operation is still the sole authority.
        match self.finish_manual_provider_return(ticket) {
            Ok(()) => View::confirmed(),
            Err(_) => {
                let _ = self.cancel_manual_provider_connection(ticket);
                View::unavailable()
            }
        }
    }

    /// The generic discovery and history controls cannot substitute for room
    /// playback. Account setup accepts an official home page only.
    pub(crate) fn with_official_browsing<T>(
        &self,
        title: bool,
        action: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let state = self.lock();
        if state.privacy_mode || state.shutting_down || (title && Self::has_live_room(&state)) {
            return Err("Use the current room's title control, or stay in Cinema.".into());
        }
        action()
    }

    fn room_official_destination(
        state: &AppRuntimeState,
        expected: &YoutubeScope,
    ) -> Result<String, String> {
        use crate::providers::{
            content::parse_content,
            link_capability::{decide, LinkAction, LinkIntent},
            sync::{official_provider_destination, require_authorized_provider_session},
        };
        if state.shutting_down
            || !Self::has_live_room(state)
            || state.provider.mode != "PROVIDER_SYNC"
        {
            return Err("This room has changed.".into());
        }
        expected.check(state)?;
        let identity = if let Some(proposed) = state.youtube.proposed.as_ref() {
            if !Self::is_host_role(state) {
                return Err("This preview is not on this device.".into());
            }
            let parsed = parse_content("youtube", &proposed.allowed_url)?;
            if parsed != *proposed {
                return Err("The preview identity has changed.".into());
            }
            parsed
        } else {
            let selected = Self::selected_provider(state).ok_or("No selected title.")?;
            selected.validate(&expected.room_id, &selected.state_epoch)?
        };
        if identity.provider_id != "youtube" || identity.content_id != expected.video_id {
            return Err("The title has changed.".into());
        }
        require_authorized_provider_session(&identity.provider_id)?;
        let canonical =
            official_provider_destination(&identity.provider_id, Some(&identity.allowed_url))?;
        decide(&canonical, LinkIntent::OfficialExternal, None).require(LinkAction::OpenExternal)?;
        Ok(canonical)
    }

    fn with_room_official_offer<T>(
        &self,
        expected: &YoutubeScope,
        action: impl FnOnce(OfficialOffer) -> Result<T, String>,
    ) -> Result<T, String> {
        let state = self.lock();
        let canonical = Self::room_official_destination(&state, expected)?;
        self.with_official_window(|preference_generation| {
            action(OfficialOffer {
                generation: state.session_generation,
                canonical,
                local_host: Self::is_host_role(&state),
                privacy_epoch: state.manual_website_privacy_epoch,
                preference_generation,
            })
        })
    }

    fn with_official_offer<T>(
        &self,
        request: OfficialRequest<'_>,
        action: impl FnOnce(OfficialOffer) -> Result<T, String>,
    ) -> Result<T, String> {
        use crate::providers::{
            link_capability::{decide, LinkAction, LinkIntent},
            sync::official_provider_destination,
        };
        if let OfficialRequest::Room(expected) = request {
            return self.with_room_official_offer(expected, action);
        }
        // Match the existing history writer lock order; never hold a lock
        // across a dialog. Deleted or substituted history cannot be opened.
        let _history = matches!(request, OfficialRequest::Saved(_)).then(|| {
            self.inner
                .history_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
        });
        let canonical = match request {
            OfficialRequest::Discovery { provider, title } => {
                official_provider_destination(provider, title)?
            }
            OfficialRequest::Saved(id) => self.provider_resume_candidate(id)?.url,
            OfficialRequest::Room(_) => unreachable!(),
        };
        decide(&canonical, LinkIntent::OfficialExternal, None).require(LinkAction::OpenExternal)?;
        let state = self.lock();
        if state.privacy_mode || state.shutting_down || Self::has_live_room(&state) {
            return Err("Use the current room's title control, or stay in Cinema.".into());
        }
        self.with_official_window(|preference_generation| {
            action(OfficialOffer {
                canonical,
                generation: state.session_generation,
                local_host: false,
                privacy_epoch: state.manual_website_privacy_epoch,
                preference_generation,
            })
        })
    }

    pub(crate) async fn open_confirmed_official<F, C, O>(
        &self,
        request: OfficialRequest<'_>,
        confirm: C,
        open: O,
    ) -> Result<(), String>
    where
        F: std::future::Future<Output = bool>,
        C: FnOnce(String) -> F,
        O: FnOnce(&str) -> Result<(), String>,
    {
        self.open_official_with_return(request, false, confirm, open)
            .await
            .map(|_| ())
    }
    pub(crate) async fn open_official_with_return<F, C, O>(
        &self,
        request: OfficialRequest<'_>,
        request_return: bool,
        confirm: C,
        open: O,
    ) -> Result<Option<String>, String>
    where
        F: std::future::Future<Output = bool>,
        C: FnOnce(String) -> F,
        O: FnOnce(&str) -> Result<(), String>,
    {
        // No source lock is held across the modal; never stack prompts.
        let _prompt = self
            .inner
            .official_dialog
            .try_acquire()
            .map_err(|_| "Another title confirmation is open.".to_owned())?;
        // A second explicit request supersedes any previous return, even if
        // the new dialog is declined. No callback or focus event consumes it.
        self.inner
            .manual_provider_return
            .lock()
            .map_err(|_| "Return unavailable.")?
            .take();
        let offered = self.with_official_offer(request, Ok)?;
        let started = Instant::now();
        if !confirm(offered.canonical.clone()).await {
            return Ok(None);
        }
        self.with_official_offer(request, |current| {
            if current != offered || started.elapsed() >= Duration::from_secs(60) {
                return Err("The title or settings changed. Choose the title again.".into());
            }
            // Both source and preference locks cover the nonblocking OS spawn only.
            open(&current.canonical)?;
            if !request_return {
                return Ok(None);
            }
            let route = match request {
                OfficialRequest::Discovery { provider, title } => ReturnRoute::Discovery {
                    provider: provider.to_owned(),
                    title: title.map(|_| current.canonical.clone()),
                },
                OfficialRequest::Saved(id) => ReturnRoute::Saved(id.to_owned()),
                // Room-specific controls retain their existing lease and never arm
                // a setup-screen return or grant another action.
                OfficialRequest::Room(_) => return Ok(None),
            };
            let id = Uuid::now_v7().to_string();
            *self
                .inner
                .manual_provider_return
                .lock()
                .map_err(|_| "Return unavailable.")? = Some(ManualProviderReturn {
                id: id.clone(),
                route,
                offer: current,
                opened: Instant::now(),
            });
            Ok(Some(id))
        })
    }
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
    pub(super) return_to_embed: Option<ManagedReturn>,
}

#[derive(Clone)]
pub(super) struct ManagedReturn {
    token: String,
    scope: YoutubeScope,
    browser_generation: u64,
    position_ms: u64,
    duration_ms: u64,
    deadline: Instant,
    retired: bool,
    retired_at_ms: Option<u64>,
    // A private preparation seek is scoped to the candidate embed only;
    // its receipt never enters the canonical room command channel.
    seek: Option<(u64, String)>,
}
impl ManagedReturn {
    fn owns(&self, state: &AppRuntimeState) -> bool {
        !state.privacy_mode
            && !state.shutting_down
            && state.chrome_generation == self.browser_generation
            && state.chrome_session.is_none() == self.retired
            && state.youtube.enabled
            && !state.youtube.managed_fallback
            && YoutubeScope::read(state).is_some_and(|now| {
                now.room_id == self.scope.room_id
                    && now.generation == self.scope.generation
                    && now.video_id == self.scope.video_id
                    && now.selection == self.scope.selection
            })
    }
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
    pub can_open_official_window: bool,
    pub managed_fallback: bool,
    #[serde(default)]
    pub returning_from_managed: bool,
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
    #[serde(default, deserialize_with = "deserialize_embed_error")]
    pub error: Option<u16>,
    pub result: Option<EmbedResult>,
}

// Provider codes documented by the IFrame API plus local, distinct wrapper
// diagnostics. A missing error (the normal observation) is not a refusal.
// Malformed, out-of-range or new codes must revoke readiness, not leave the
// last playable observation authoritative because IPC rejected the field.
fn normalize_embed_error(error: u16) -> u16 {
    match error {
        2 | 5 | 100 | 101 | 150 | 153 | 1000 | 1001 | 1002 => error,
        _ => 1002,
    }
}
fn terminal_embed_error(error: u16) -> bool {
    !matches!(normalize_embed_error(error), 5 | 1000 | 1001)
}
fn deserialize_embed_error<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u16>, D::Error> {
    Ok(Option::<serde_json::Value>::deserialize(d)?.map(|v| {
        v.as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .map_or(1002, normalize_embed_error)
    }))
}
fn embed_error_message(error: u16) -> &'static str {
    match normalize_embed_error(error) {
        2 => "YouTube rejected this video ID. Choose another supported video.",
        100 => "This video is unavailable: it may be private, removed, age-restricted or not available in this region. Choose another video.",
        101 | 150 => "The publisher does not allow this video to play in an embedded player. Choose another video or open YouTube separately.",
        153 => "YouTube could not identify this embedded desktop player. Choose another video or open YouTube separately.",
        1000 => "Click the YouTube play button to enable playback, then retry Ready.",
        1001 => "The in-app YouTube player did not load. Check your connection and retry.",
        5 => "YouTube could not play this embed. Choose another video or retry the player.",
        _ => "YouTube reported an unrecognized playback error. Choose another video or open YouTube separately.",
    }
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
            can_open_official_window: Self::local_window_allowed(state)
                && YoutubeScope::read(state)
                    .is_some_and(|scope| Self::room_official_destination(state, &scope).is_ok()),
            managed_fallback: state.youtube.managed_fallback,
            returning_from_managed: state.youtube.return_to_embed.is_some(),
            preview_video_id: state
                .youtube
                .proposed
                .as_ref()
                .map(|identity| identity.content_id.clone()),
        })
    }
    /// Presentation only: existing scoped public-player proof plus a recent live
    /// observation, never an account, entitlement, mirror or new action grant.
    pub(super) fn recently_observed_embed(
        state: &AppRuntimeState,
        selected: &crate::providers::selection::ProviderSelection,
    ) -> bool {
        state.youtube.enabled
            && state.youtube.lease.is_some()
            && state.youtube.verified_embed.as_ref() == Some(&selected.context())
            && state
                .youtube
                .last_seen
                .is_some_and(|t| t.elapsed() <= Duration::from_secs(4))
            && state.youtube.error.is_none()
    }
    fn local_window_allowed(state: &AppRuntimeState) -> bool {
        // Snapshotting must not stall the room while settings are written to disk.
        // This gate only advertises; the actual dispatch revalidates under lock.
        state
            .browser_preferences
            .try_lock()
            .ok()
            .and_then(|p| p.playback_window_epoch())
            .is_some()
    }
    fn can_open_managed_youtube_fallback(state: &AppRuntimeState) -> bool {
        Self::local_window_allowed(state)
            && !state.shutting_down
            && !state.youtube.handoff
            && !state.youtube.managed_fallback
            && Self::managed_youtube_content_eligible(state)
    }
    fn managed_youtube_content_eligible(state: &AppRuntimeState) -> bool {
        !state.privacy_mode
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
        self.switch_youtube_player(&scope, None)
    }
    pub fn youtube_driver_for(&self, scope: &YoutubeScope) -> Result<AppSnapshot, String> {
        self.switch_youtube_player(scope, None)
    }
    fn managed_approval(&self, scope: &YoutubeScope) -> Result<ManagedApproval, String> {
        let offer = self.with_room_official_offer(scope, Ok)?;
        let state = self.lock();
        if !Self::can_open_managed_youtube_fallback(&state) {
            return Err("The optional browser is unavailable for this title.".into());
        }
        let approval = ManagedApproval {
            scope: scope.clone(),
            offer,
            started: Instant::now(),
        };
        approval.check(self, &state, || ())?;
        Ok(approval)
    }
    pub(crate) async fn confirm_managed_youtube<F, C>(
        &self,
        scope: YoutubeScope,
        confirm: C,
    ) -> Result<AppSnapshot, String>
    where
        F: std::future::Future<Output = bool>,
        C: FnOnce(String) -> F,
    {
        let _prompt = self
            .inner
            .official_dialog
            .try_acquire()
            .map_err(|_| "Another title confirmation is open.".to_owned())?;
        let approval = self.managed_approval(&scope)?;
        if !confirm(approval.offer.canonical.clone()).await {
            return Ok(self.snapshot());
        }
        let runtime = self.clone();
        tokio::task::spawn_blocking(move || runtime.switch_youtube_player(&scope, Some(approval)))
            .await
            .map_err(|_| "Could not open the optional browser.".to_owned())?
    }
    #[cfg(test)]
    pub fn managed_youtube_for(&self, scope: &YoutubeScope) -> Result<AppSnapshot, String> {
        self.switch_youtube_player(scope, Some(self.managed_approval(scope)?))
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
        self.managed_youtube_for(&scope)
    }

    // This is never called as recovery or by a background observer to launch
    // Chromium. The external path requires a separate explicit local command.
    fn switch_youtube_player(
        &self,
        scope: &YoutubeScope,
        approval: Option<ManagedApproval>,
    ) -> Result<AppSnapshot, String> {
        let managed = approval.is_some();
        let enabled = !managed;
        if enabled {
            if let Some(result) = self.begin_managed_return(scope) {
                return result;
            }
        }
        let (selection, chrome, generation) = {
            let mut state = self.lock();
            scope.check(&state)?;
            let selection = Self::selected_provider(&state)
                .filter(|s| s.provider == "youtube")
                .ok_or("Choose a YouTube video first")?;
            if state.privacy_mode
                || state.youtube.handoff
                || state.youtube.return_to_embed.is_some()
            {
                return Err("The YouTube player cannot switch right now.".into());
            }
            if managed && !Self::can_open_managed_youtube_fallback(&state) {
                return Err(
                    "Managed Chromium is unavailable for this selection. Use the in-app player."
                        .into(),
                );
            }
            if let Some(approval) = &approval {
                approval.check(self, &state, || ())?;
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
        if let Some(approval) = approval {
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
            let ended_by = approval.started;
            let preference_epoch = approval.offer.preference_generation;
            let privacy_epoch = approval.offer.privacy_epoch;
            let permit = ManagedSpawn {
                runtime: self.clone(),
                approval,
                generation,
            };
            let launched = self
                .inner
                .room_browser_launcher
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .ok_or_else(|| "Managed Chrome launcher is unavailable".to_string())
                .and_then(|launcher| launcher("youtube", &selection.canonical_url, Some(permit)));
            let session = match launched {
                Ok(session) => session,
                Err(error) => {
                    self.youtube_handoff_failed(generation);
                    return Err(error);
                }
            };
            let mut state = self.lock();
            if state.chrome_generation != generation
                || ended_by.elapsed() >= Duration::from_secs(60)
                || privacy_epoch != state.manual_website_privacy_epoch
                || self.with_official_window(|epoch| Ok(epoch == preference_epoch)) != Ok(true)
                || !Self::managed_youtube_content_eligible(&state)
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
        self.inner.emit_ref(&snapshot);
        Ok(snapshot)
    }
    /// Only a confirmed healthy old managed player receives this transactional
    /// return path. An unverified/broken old session follows the original
    /// explicit close-and-retry path (there is no good player to retain).
    fn begin_managed_return(&self, scope: &YoutubeScope) -> Option<Result<AppSnapshot, String>> {
        let (selection, tab, session, generation) = {
            let mut state = self.lock();
            if !state.youtube.managed_fallback
                || state.provider.readiness
                    != crate::providers::sync::ProviderReadiness::PlaybackReady
            {
                return None;
            }
            if let Err(error) = scope.check(&state) {
                return Some(Err(error));
            }
            if state.youtube.handoff
                || state.youtube.return_to_embed.is_some()
                || state.playback.pending_len() != 0
                || state.shutting_down
            {
                return Some(Err(
                    "Wait for the current playback operation before returning.".into(),
                ));
            }
            let Some(selection) =
                Self::selected_provider(&state).filter(|s| s.provider == "youtube")
            else {
                return Some(Err("Choose the current public video first.".into()));
            };
            let Some(tab) = state
                .provider_chooser
                .selected
                .as_ref()
                .filter(|tab| {
                    tab.playback_ready
                        && tab
                            .identity
                            .as_ref()
                            .is_some_and(|id| selection.matches_identity(id))
                        && tab.evidence.as_ref().is_some_and(|seen| {
                            super::provider_playback::managed_youtube_evidence_matches(
                                &selection, seen,
                            )
                        })
                })
                .cloned()
            else {
                return Some(Err(
                    "The current browser player could not be verified.".into()
                ));
            };
            let Some(session) = state.chrome_session.take() else {
                return Some(Err(
                    "Wait for the current browser operation before returning.".into(),
                ));
            };
            Self::invalidate_youtube_content(&mut state);
            bump_chrome_generation(&mut state);
            state.youtube.handoff = true;
            state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
            (selection, tab, session, state.chrome_generation)
        };
        // An existing authorized public YouTube fallback only. CDP I/O never
        // under the global room mutex. The old route cannot be commanded while
        // preparing or parked.
        let current = || {
            let state = self.lock();
            scope.check(&state).is_ok()
                && state.chrome_generation == generation
                && state.youtube.handoff
                && state.youtube.managed_fallback
                && state.chrome_session.is_none()
                && !state.shutting_down
        };
        let pause = session.pause_for_youtube_return(&selection, &tab, &current);
        let mut state = self.lock();
        if YoutubeScope::read(&state).as_ref() != Some(scope)
            || state.chrome_generation != generation
            || !state.youtube.handoff
            || !state.youtube.managed_fallback
            || state.chrome_session.is_some()
            || state.shutting_down
        {
            drop(state);
            drop(session);
            return Some(Err("The room changed while returning to Cinema.".into()));
        }
        state.chrome_session = Some(session);
        state.youtube.handoff = false;
        if state.privacy_mode {
            state.error = Some(
                "Player return cancelled in Privacy. Recheck the previous browser before resuming."
                    .into(),
            );
            drop(state);
            self.spawn_chrome_crash_watcher();
            return Some(Err("Privacy cancelled the player return.".into()));
        }
        let paused = match pause {
            Ok(p)
                if p.paused && p.ready() && p.duration_ms > 0 && p.position_ms <= p.duration_ms =>
            {
                p
            }
            _ => {
                state.error = Some("The old browser pause was not verified. Keep that player and check Ready again.".into());
                drop(state);
                self.spawn_chrome_crash_watcher();
                self.inner.emit(self.snapshot());
                return Some(Err(
                    "Could not verify a stable pause of the current browser player.".into(),
                ));
            }
        };
        // Keep the one existing browser owner in its usual teardown slot.
        // It is parked, non-authoritative and paused; no browser poll or
        // command may use it while the new embed is being prepared.
        state.youtube.return_to_embed = Some(ManagedReturn {
            token: Uuid::now_v7().to_string(),
            scope: scope.clone(),
            browser_generation: generation,
            position_ms: paused.position_ms,
            duration_ms: paused.duration_ms,
            deadline: Instant::now() + Duration::from_secs(20),
            retired: false,
            retired_at_ms: None,
            seek: None,
        });
        state.youtube.enabled = true;
        state.youtube.managed_fallback = false;
        state.youtube.chosen = true;
        state.youtube.lease = None;
        state.youtube.last_seen = None;
        state.youtube.error = None;
        state.youtube.command = None;
        state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
        state.provider.state = "Preparing Cinema at the paused browser position. The old player stays paused until verified.".into();
        state
            .playback
            .stage_route(crate::playback::runtime::PlaybackRoute::YoutubeEmbed);
        state.error = None;
        let snapshot = snapshot_from_state(&state);
        drop(state);
        self.inner.emit_ref(&snapshot);
        Some(Ok(snapshot))
    }

    fn rollback_managed_return(&self, token: &str, reason: &str) -> Result<AppSnapshot, String> {
        self.rollback_managed_return_with_refusal(token, reason, None)
    }
    fn rollback_managed_return_with_refusal(
        &self,
        token: &str,
        reason: &str,
        refusal: Option<u16>,
    ) -> Result<AppSnapshot, String> {
        let mut state = self.lock();
        if !state
            .youtube
            .return_to_embed
            .as_ref()
            .is_some_and(|r| r.token == token && r.owns(&state))
        {
            return Err("The player return is no longer current.".into());
        }
        Self::restore_managed_return_locked(&mut state, reason);
        let restored = state.chrome_session.is_some();
        if let Some(error) = refusal {
            let message = embed_error_message(error);
            if restored {
                // Retain only the already-approved prior owner. It still
                // needs new Ready evidence; never start another browser.
                state.error = Some(format!("{message} Previous browser retained; verify it again before Ready."));
            } else {
                state.youtube.error = Some(error);
                state.youtube.verified_embed = None;
                state.provider.readiness = crate::providers::sync::ProviderReadiness::Error;
                state.provider.state = "ERROR · The replacement YouTube player refused playback.".into();
                state.error = Some(message.into());
            }
        }
        let snapshot = snapshot_from_state(&state);
        drop(state);
        if restored {
            self.spawn_chrome_crash_watcher();
        }
        self.inner.emit_ref(&snapshot);
        Ok(snapshot)
    }

    // Used before entering Privacy, under the same owner lock, so a late
    // frame can neither promote nor strand the private candidate.
    pub(super) fn cancel_managed_return_for_privacy(state: &mut AppRuntimeState) -> bool {
        if !state
            .youtube
            .return_to_embed
            .as_ref()
            .is_some_and(|r| r.owns(state))
        {
            return false;
        }
        Self::restore_managed_return_locked(
            state,
            "Player return cancelled in Privacy. Previous browser retained.",
        );
        state.chrome_session.is_some()
    }

    fn restore_managed_return_locked(state: &mut AppRuntimeState, reason: &str) {
        let retired = state
            .youtube
            .return_to_embed
            .take()
            .is_some_and(|r| r.retired);
        state.youtube.enabled = false;
        state.youtube.managed_fallback = !retired;
        state.youtube.handoff = false;
        state.youtube.lease = None;
        state.youtube.last_seen = None;
        state.youtube.error = None;
        Self::invalidate_youtube_content(state);
        if retired {
            state.provider.readiness = crate::providers::sync::ProviderReadiness::Unavailable;
            state.provider.state = "Cinema could not confirm the paused return after the old browser closed. Retry the in-app player and Ready.".into();
            state.error = Some(state.provider.state.clone());
        } else {
            state
                .playback
                .stage_route(crate::playback::runtime::PlaybackRoute::ManagedChromium);
            state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
            state.provider.state =
                "Previous browser retained. Verify it again and use Ready before resuming.".into();
            state.error = Some(reason.into());
        }
    }

    fn wall_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }

    // Some(result) handled the private candidate; None permits the ordinary
    // authoritative observer only after the exact old owner has been retired.
    fn youtube_return_event(
        &self,
        context: &SelectionContext,
        event: &EmbedEvent,
    ) -> Option<Result<AppSnapshot, String>> {
        let (mut old, scope, generation) = {
            let mut state = self.lock();
            let returning = state.youtube.return_to_embed.clone()?;
            if !returning.owns(&state)
                || state.youtube.handoff
                || state.youtube.lease.as_deref() != Some(&event.lease)
                || returning.scope.selection.as_ref() != Some(context)
                || event.seq <= state.youtube.seq
                || (returning.retired
                    && returning
                        .retired_at_ms
                        .is_none_or(|ms| event.observed_at_ms <= ms))
            {
                return Some(Err("Stale return player observation.".into()));
            }
            let selection = Self::selected_provider(&state).expect("return scope owns selection");
            let expired = Instant::now() >= returning.deadline
                || state
                    .youtube
                    .command
                    .as_ref()
                    .is_some_and(|c| Self::wall_ms() > c.expires_at_ms);
            let wrong_title = event
                .video_id
                .as_ref()
                .is_some_and(|id| id != &selection.content_id);
            let wrong_duration = event.playable
                && event.player.duration_ms > 0
                && (event
                    .player
                    .duration_ms
                    .abs_diff(selection.evidence.duration_ms)
                    > 1500
                    || event.player.duration_ms.abs_diff(returning.duration_ms) > 1500);
            let error = event.error.map(normalize_embed_error);
            let provider_denied = error.is_some_and(|code| code != 1000);
            if expired || wrong_title || wrong_duration || provider_denied {
                drop(state);
                return Some(self.rollback_managed_return_with_refusal(
                    &returning.token,
                    "Cinema could not verify the replacement. Previous browser retained.",
                    error.filter(|code| terminal_embed_error(*code)),
                ));
            }
            let ready = event.error.is_none()
                && event.video_id.as_deref() == Some(&selection.content_id)
                && event.playable
                && event.player.ready()
                && event.player.paused
                && event.player.duration_ms > 0
                && event.player.position_ms <= event.player.duration_ms
                && event
                    .player
                    .duration_ms
                    .abs_diff(selection.evidence.duration_ms)
                    <= 1500
                && event.player.duration_ms.abs_diff(returning.duration_ms) <= 1500;
            let near = event.player.position_ms.abs_diff(returning.position_ms) <= 1500;
            if returning.retired {
                // Browser teardown may have taken several seconds. Only a
                // strictly newer observation after its retirement is fresh
                // authority for the same paused candidate.
                if ready && near {
                    state.youtube.return_to_embed = None;
                    state.youtube.error = None;
                    state.error = None;
                    return None;
                }
                state.youtube.seq = event.seq;
                state.youtube.last_seen = Some(Instant::now());
                let snapshot = snapshot_from_state(&state);
                drop(state);
                self.inner.emit_ref(&snapshot);
                return Some(Ok(snapshot));
            }
            let matched = returning.seek.as_ref().and_then(|(serial, command_id)| {
                event
                    .result
                    .as_ref()
                    .filter(|result| result.serial == *serial && result.command_id == *command_id)
            });
            if matched.is_some_and(|receipt| receipt.outcome != Outcome::Applied || !ready || !near)
            {
                drop(state);
                return Some(self.rollback_managed_return(
                    &returning.token,
                    "Cinema could not verify the saved paused position. Previous browser retained.",
                ));
            }
            let verified = ready && near && (returning.seek.is_none() || matched.is_some());
            if verified {
                // Candidate is paused at the exact previous time. Retire the
                // old owner outside global state; no normal playback effect can
                // run until the single new route has that fresh observation.
                let old = state.chrome_session.take().expect("return owns browser");
                if let Some(active) = state.youtube.return_to_embed.as_mut() {
                    active.retired = true;
                    active.seek = None;
                }
                state.youtube.seq = event.seq;
                state.youtube.command = None;
                state.youtube.handoff = true;
                state.youtube.error = None;
                (old, returning.scope, returning.browser_generation)
            } else {
                state.youtube.seq = event.seq;
                state.youtube.last_seen = Some(Instant::now());
                if event.error == Some(1000) {
                    state.youtube.error = Some(1000);
                    state.provider.state =
                        "Use YouTube's own play button to prepare Cinema, then pause.".into();
                }
                if ready {
                    state.youtube.error = None;
                }
                if ready && !near && returning.seek.is_none() {
                    state.youtube.serial = state.youtube.serial.saturating_add(1);
                    let serial = state.youtube.serial;
                    let command_id = Uuid::now_v7().to_string();
                    state.youtube.command = Some(EmbedCommand {
                        serial,
                        command_id: command_id.clone(),
                        context: context.clone(),
                        operation_id: None,
                        action: Action::Seek,
                        target_ms: returning.position_ms,
                        generation: state.session_generation,
                        expires_at_ms: Self::wall_ms() + 3000,
                        receipt: None,
                    });
                    if let Some(active) = state.youtube.return_to_embed.as_mut() {
                        active.seek = Some((serial, command_id));
                    }
                }
                let snapshot = snapshot_from_state(&state);
                drop(state);
                self.inner.emit_ref(&snapshot);
                return Some(Ok(snapshot));
            }
        };
        old.close_gracefully();
        drop(old);
        let mut state = self.lock();
        let still_current = !state.privacy_mode
            && !state.shutting_down
            && state.youtube.enabled
            && state.youtube.handoff
            && state
                .youtube
                .return_to_embed
                .as_ref()
                .is_some_and(|r| r.retired && r.owns(&state))
            && state.chrome_generation == generation
            && state.youtube.lease.as_deref() == Some(&event.lease)
            && YoutubeScope::read(&state).is_some_and(|now| {
                now.room_id == scope.room_id
                    && now.generation == scope.generation
                    && now.video_id == scope.video_id
                    && now.selection == scope.selection
            });
        if !still_current {
            if state.chrome_generation == generation && state.youtube.handoff {
                state.youtube.handoff = false;
                Self::invalidate_youtube_content(&mut state);
                state.provider.readiness = crate::providers::sync::ProviderReadiness::Unavailable;
            }
            return Some(Err("The room changed during player retirement.".into()));
        }
        state.youtube.handoff = false;
        state.youtube.last_seen = Some(Instant::now());
        state.provider.state =
            "Confirming the paused in-app player after the old browser closed.".into();
        if let Some(active) = state.youtube.return_to_embed.as_mut() {
            active.deadline = Instant::now() + Duration::from_secs(4);
            active.retired_at_ms = Some(Self::wall_ms());
        }
        let snapshot = snapshot_from_state(&state);
        drop(state);
        self.inner.emit_ref(&snapshot);
        Some(Ok(snapshot))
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
        state.error = Some("Could not prepare the YouTube player. Retry the in-app player.".into());
        drop(state);
        self.inner.emit(self.snapshot());
    }
    pub(crate) async fn create_owned_youtube(
        &self,
        attempt: &creation_tx::OwnedPartyCreation,
        url: &str,
    ) -> Result<AppSnapshot, String> {
        crate::providers::link_capability::authorize_provider("youtube", url)?;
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
        if state.youtube.error.is_some_and(terminal_embed_error) {
            return Ok(snapshot_from_state(&state));
        }
        if let Some(error) = event.error.map(normalize_embed_error) {
            state.youtube.error = Some(error);
            if terminal_embed_error(error) {
                state.provider.readiness = crate::providers::sync::ProviderReadiness::Error;
                state.error = Some(embed_error_message(error).into());
                state.youtube.verified_embed = None;
                Self::invalidate_youtube_content(&mut state);
            }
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
            media_epoch: None,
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
        state.youtube.return_to_embed = None;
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
        if !state.youtube.enabled
            || state.youtube.handoff
            || state
                .youtube
                .return_to_embed
                .as_ref()
                .is_some_and(|r| r.retired)
        {
            return Err("The in-app player is not active or its return is being confirmed".into());
        }
        // Automatic shell reattachment or re-render cannot clear a provider
        // refusal. New selection / explicit driver action resets authority.
        if state.youtube.error.is_some_and(terminal_embed_error) {
            return Err("The official player refused this title. Choose another video or open YouTube separately.".into());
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
        if let Some(returning) = state.youtube.return_to_embed.as_mut() {
            returning.seek = None;
        }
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
        if let Some(returning) = state.youtube.return_to_embed.as_ref() {
            let token = returning.token.clone();
            drop(state);
            self.rollback_managed_return(
                &token,
                "Cinema preview closed. Previous browser retained.",
            )?;
            return Ok(());
        }
        state.youtube.lease = None;
        state.youtube.last_seen = None;
        Self::invalidate_youtube_content(&mut state);
        let terminal = state.youtube.error.is_some_and(terminal_embed_error);
        state.provider.readiness = if terminal {
            crate::providers::sync::ProviderReadiness::Error
        } else {
            crate::providers::sync::ProviderReadiness::Unavailable
        };
        if !Self::is_host_role(&state) {
            state
                .guest_provider
                .observe(if terminal { ContentLoadingState::Error } else { ContentLoadingState::Opening }, None)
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
            || state.youtube.handoff
            || state.youtube.return_to_embed.is_some()
            || state.youtube.error.is_some_and(terminal_embed_error)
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
        let returning = {
            let state = self.lock();
            if state.youtube.handoff {
                return;
            }
            state.youtube.return_to_embed.as_ref().map(|r| {
                (
                    r.token.clone(),
                    Instant::now() >= r.deadline
                        || state
                            .youtube
                            .last_seen
                            .is_some_and(|seen| seen.elapsed() > Duration::from_secs(4))
                        || state
                            .youtube
                            .command
                            .as_ref()
                            .is_some_and(|c| Self::wall_ms() > c.expires_at_ms),
                )
            })
        };
        if let Some((token, expired)) = returning {
            if expired {
                let _ = self.rollback_managed_return(
                    &token,
                    "Cinema preparation timed out. Previous browser retained.",
                );
            }
            return;
        }
        let snapshot = {
            let mut state = self.lock();
            if state.youtube.handoff || state.youtube.error.is_some_and(terminal_embed_error) {
                return;
            }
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
                    "The in-app player stopped responding. Retry the player.".into(),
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
            && !state.youtube.error.is_some_and(terminal_embed_error)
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
        if let Some(result) = self.youtube_return_event(&context, &event) {
            return result;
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
            // Refusal belongs to this exact current lease and cannot be
            // masked by a later ordinary measurement or recovery diagnostic.
            if state.youtube.error.is_some_and(terminal_embed_error) {
                return Ok(snapshot_from_state(&state));
            }
            if let Some(error) = event.error.map(normalize_embed_error) {
                state.youtube.error = Some(error);
                if terminal_embed_error(error) {
                    state.youtube.verified_embed = None;
                }
                state.provider_gesture_required = error == 1000;
                state.error = Some(embed_error_message(error).into());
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
            media_epoch: None,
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
        self.inner.emit_ref(&snapshot);
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn b2_typed_local_connection_is_scoped_cancelable_expiring_and_never_ready() {
        use crate::app_runtime::provider_connection::ManualConnectionPhase as Phase;
        let r = AppRuntime::new();
        let dir = std::env::temp_dir().join(format!("mp-b2-connection-{}", Uuid::now_v7()));
        r.load_browser_preferences(dir.join("settings.json"));
        let mut pref = r.browser_preferences();
        pref.allow_official_window = true;
        r.save_browser_preferences(pref).unwrap();
        let request = OfficialRequest::Discovery {
            provider: "netflix",
            title: Some("https://www.netflix.com/title/12345678"),
        };
        let issue = || r.open_official_with_return(request, true, |_| async { true }, |_| Ok(()));
        let first = issue().await.unwrap().unwrap();
        let unknown = "not-the-current-ticket";
        assert_eq!(
            r.manual_provider_connection_status(unknown).phase,
            Phase::Unavailable
        );
        assert_eq!(
            r.cancel_manual_provider_connection(unknown).phase,
            Phase::Unavailable
        );
        let view = r.manual_provider_connection_status(&first);
        assert_eq!(view.phase, Phase::WebsiteSessionUnverified);
        let serialized = serde_json::to_value(view).unwrap();
        assert_eq!(serialized["accountStatus"], "unverified");
        assert_eq!(serialized["titleReady"], false);
        assert_eq!(serialized["ticket"], first);
        assert!(serialized["remainingMs"]
            .as_u64()
            .is_some_and(|v| v > 0 && v <= 600_000));
        assert!(!serialized.to_string().contains("netflix.com"));
        let second = issue().await.unwrap().unwrap();
        assert_eq!(
            r.cancel_manual_provider_connection(&first).phase,
            Phase::Unavailable
        );
        assert_eq!(
            r.manual_provider_connection_status(&second).phase,
            Phase::WebsiteSessionUnverified
        );
        assert_eq!(
            r.cancel_manual_provider_connection(&second).phase,
            Phase::Cancelled
        );
        assert_eq!(
            r.complete_manual_provider_connection(&second).phase,
            Phase::Unavailable
        );
        let expired = issue().await.unwrap().unwrap();
        r.inner
            .manual_provider_return
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .opened = Instant::now() - Duration::from_secs(601);
        assert_eq!(
            r.manual_provider_connection_status(&expired).phase,
            Phase::Expired
        );
        assert_eq!(
            r.complete_manual_provider_connection(&expired).phase,
            Phase::Unavailable
        );
        let private = issue().await.unwrap().unwrap();
        r.set_privacy_mode(true);
        r.set_privacy_mode(false);
        assert_eq!(
            r.manual_provider_connection_status(&private).phase,
            Phase::Unavailable
        );
        let busy = issue().await.unwrap().unwrap();
        let prompt = r.inner.official_dialog.try_acquire().unwrap();
        assert_eq!(
            r.complete_manual_provider_connection(&busy).phase,
            Phase::Unavailable
        );
        drop(prompt);
        assert_eq!(
            r.complete_manual_provider_connection(&busy).phase,
            Phase::Unavailable
        );
        let last = issue().await.unwrap().unwrap();
        let completed = r.complete_manual_provider_connection(&last);
        assert_eq!(completed.phase, Phase::ManualReturnConfirmed);
        let serialized = serde_json::to_value(completed).unwrap();
        assert_eq!(serialized["accountStatus"], "unverified");
        assert_eq!(serialized["titleReady"], false);
        assert!(serialized["ticket"].is_null());
        assert_eq!(
            r.complete_manual_provider_connection(&last).phase,
            Phase::Unavailable
        );
        assert!(!r.snapshot().room.active);
        drop(r);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn b2_manual_return_is_local_one_use_and_not_a_provider_callback() {
        use crate::app_runtime::browser_preferences::BrowserChoice;
        let r = AppRuntime::new();
        let dir = std::env::temp_dir().join(format!("mp-b2-return-{}", Uuid::now_v7()));
        r.load_browser_preferences(dir.join("settings.json"));
        let route = OfficialRequest::Discovery {
            provider: "netflix",
            title: Some("https://www.netflix.com/title/12345678?v=89012345"),
        };
        const EXPECTED: &str = "https://www.netflix.com/watch/12345678?ep=89012345";
        let opens = std::cell::Cell::new(0);
        let issue = || {
            r.open_official_with_return(
                route,
                true,
                |url| async move {
                    assert_eq!(url, EXPECTED);
                    true
                },
                |url| {
                    assert_eq!(url, EXPECTED);
                    opens.set(opens.get() + 1);
                    Ok(())
                },
            )
        };
        assert!(issue().await.is_err());
        let mut pref = r.browser_preferences();
        pref.allow_official_window = true;
        r.save_browser_preferences(pref).unwrap();
        let t = issue().await.unwrap().unwrap();
        assert!(r.finish_manual_provider_return("not-a-ticket").is_err());
        assert!(r.finish_manual_provider_return(&t).is_ok());
        assert!(r.finish_manual_provider_return(&t).is_err());
        assert_eq!(opens.get(), 1, "return must not reopen a provider");
        let old = issue().await.unwrap().unwrap();
        let newer = issue().await.unwrap().unwrap();
        assert_ne!(old, newer);
        assert!(r.finish_manual_provider_return(&old).is_err());
        assert_eq!(
            r.open_official_with_return(route, true, |_| async { false }, |_| panic!("declined"))
                .await
                .unwrap(),
            None
        );
        assert!(r.finish_manual_provider_return(&newer).is_err());
        assert!(r
            .open_official_with_return(
                route,
                true,
                |_| async { true },
                |_| Err("offline opener refused".into())
            )
            .await
            .is_err());
        assert!(r.inner.manual_provider_return.lock().unwrap().is_none());
        let t = issue().await.unwrap().unwrap();
        r.set_privacy_mode(true);
        r.set_privacy_mode(false);
        assert!(r.finish_manual_provider_return(&t).is_err());
        let t = issue().await.unwrap().unwrap();
        let mut p = r.browser_preferences();
        p.preferred = BrowserChoice::Safari;
        r.save_browser_preferences(p).unwrap();
        assert!(r.finish_manual_provider_return(&t).is_err());
        let t = issue().await.unwrap().unwrap();
        r.inner
            .manual_provider_return
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .opened = Instant::now() - Duration::from_secs(601);
        assert!(r.finish_manual_provider_return(&t).is_err());
        let t = issue().await.unwrap().unwrap();
        r.lock().session_generation += 1;
        assert!(r.finish_manual_provider_return(&t).is_err());
        assert!(
            r.snapshot().room.room_id.is_none(),
            "no room was auto-created"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn b2_local_return_cannot_cross_instances_or_survive_app_restart() {
        let directory = std::env::temp_dir().join(format!("mp-b2-restart-{}", Uuid::now_v7()));
        let prefs = directory.join("browser.json");
        let other_prefs = directory.join("second-device.json");
        let make = |file: &std::path::Path| {
            let r = AppRuntime::new();
            r.load_browser_preferences(file.to_owned());
            let mut p = r.browser_preferences();
            p.allow_official_window = true;
            r.save_browser_preferences(p).unwrap();
            r
        };
        let original = make(&prefs);
        let other = make(&other_prefs);
        let request = OfficialRequest::Discovery {
            provider: "netflix",
            title: Some("https://www.netflix.com/title/12345678"),
        };
        let ticket = original
            .open_official_with_return(request, true, |_| async { true }, |_| Ok(()))
            .await
            .unwrap()
            .unwrap();
        assert!(other.finish_manual_provider_return(&ticket).is_err());
        for contents in [
            std::fs::read_to_string(&prefs).unwrap(),
            serde_json::to_string(&original.snapshot()).unwrap(),
            std::fs::read_to_string(&other_prefs).unwrap(),
            serde_json::to_string(&other.snapshot()).unwrap(),
        ] {
            assert!(
                !contents.contains(&ticket),
                "a local continuation must not be in saved prefs or a renderer snapshot"
            );
        }
        drop(original);
        let restarted = make(&prefs);
        assert!(restarted.finish_manual_provider_return(&ticket).is_err());
        assert!(restarted.snapshot().room.room_id.is_none());
        let fresh = restarted
            .open_official_with_return(request, true, |_| async { true }, |_| Ok(()))
            .await
            .unwrap()
            .unwrap();
        assert_ne!(ticket, fresh);
        assert!(restarted.finish_manual_provider_return(&ticket).is_err());
        assert!(restarted.finish_manual_provider_return(&fresh).is_ok());
        std::fs::remove_dir_all(directory).unwrap();
    }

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
    // Only non-sensitive local UI capabilities from the owned fixture. The
    // rendered-panel check consumes these; no invite, title, lease or key.
    fn record_window_fixture(label: &str, runtime: &AppRuntime) {
        let snapshot = runtime.snapshot();
        let Some(y) = snapshot.youtube else {
            return;
        };
        eprintln!(
            "B1_WINDOW_VIEW {label} {}",
            serde_json::json!({
                "role": snapshot.room.role,
                "evidence": snapshot.provider_content.as_ref().and_then(|c|c.evidence),
                "preview": y.preview_video_id.is_some(),
                "canOpenOfficialWindow": y.can_open_official_window,
                "canOpenManagedFallback": y.can_open_managed_fallback,
                "managedFallback": y.managed_fallback,
                "enabled": y.enabled,
                "error": y.error,
            })
        );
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
        // Same owned synthetic title through paste, discovery and a real
        // SQLite-saved row before entering the actual two-peer room.
        use crate::providers::link_capability::{LinkAction, LinkIntent};
        const CANONICAL: &str = "https://www.youtube.com/watch?v=abcdefghijk";
        const LOCAL_MARKER: &str = "synthetic-only-private-marker";
        let locally_entered = format!("https://youtu.be/abcdefghijk?token={LOCAL_MARKER}");
        let pasted =
            host.resolve_link_capability(&locally_entered, LinkIntent::HostPaste, None, None);
        assert!(pasted.permits(LinkAction::PrepareYoutube));
        assert!(!pasted.permits(LinkAction::OpenExternal));
        assert!(!serde_json::to_string(&pasted)
            .unwrap()
            .contains(LOCAL_MARKER));
        let stored = host
            .record_continue_watching(crate::continue_watching::RecordInput {
                media_id: None,
                media_title: "Owned synthetic public title".into(),
                source_kind: "youtube".into(),
                source_url: Some(CANONICAL.into()),
                position_ms: 70_000,
                duration_ms: Some(240_000),
                participants: vec![],
                room_id: None,
            })
            .unwrap();
        let history_id = &stored[0].candidate.session_id;
        assert!(stored[0].can_resume);
        assert_eq!(
            host.provider_resume_candidate(history_id).unwrap().url,
            CANONICAL
        );
        host.load_browser_preferences(fixture.root.join("official-window.json"));
        let mut p = host.browser_preferences();
        p.allow_official_window = true;
        host.save_browser_preferences(p.clone()).unwrap();
        for request in [
            OfficialRequest::Discovery {
                provider: "youtube",
                title: Some(CANONICAL),
            },
            OfficialRequest::Saved(history_id),
        ] {
            let called = std::cell::Cell::new(0);
            host.open_confirmed_official(
                request,
                |url| async move {
                    assert_eq!(url, CANONICAL);
                    true
                },
                |url| {
                    assert_eq!(url, CANONICAL);
                    called.set(called.get() + 1);
                    Ok(())
                },
            )
            .await
            .unwrap();
            assert_eq!(called.get(), 1);
        }
        p.allow_official_window = false;
        host.save_browser_preferences(p).unwrap();
        let attempt = host
            .begin_owned_creation("123451234512345123451234512345ab")
            .unwrap();
        assert!(host
            .create_owned_youtube(&attempt, "https://www.netflix.com/watch/12345678")
            .await
            .is_err());
        let draft = host
            .create_owned_youtube(&attempt, &locally_entered)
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

        // B1: assert the shipped scope checks across the real preview lifecycle.
        let unattached = YoutubeScope::read(&host.lock()).unwrap();
        assert!(unattached.selection.is_none() && unattached.expected_lease.is_none());
        assert!(unattached.check(&host.lock()).is_ok());
        assert!(YoutubeScope::read(&guest.lock()).is_none());
        let old_lease = host.youtube_attach().unwrap();
        let first_attachment = YoutubeScope::read(&host.lock()).unwrap();
        assert_eq!(
            first_attachment.expected_lease.as_deref(),
            Some(old_lease.lease.as_str())
        );
        assert!(unattached.check(&host.lock()).is_err());
        let preview = host.youtube_attach().unwrap();
        let preview_scope = YoutubeScope::read(&host.lock()).unwrap();
        assert_eq!(
            preview_scope.expected_lease.as_deref(),
            Some(preview.lease.as_str())
        );
        assert!(preview_scope.selection.is_none());
        assert!(first_attachment.check(&host.lock()).is_err());
        assert!(preview_scope.check(&host.lock()).is_ok());
        // No real OS dialog, provider or external opener in this test.
        host.load_browser_preferences(fixture.root.join("official-window.json"));
        assert!(host
            .open_confirmed_official(
                OfficialRequest::Room(&preview_scope),
                |_| async { panic!("default must not prompt") },
                |_| panic!("default must not open")
            )
            .await
            .is_err());
        assert!(!host.snapshot().youtube.unwrap().can_open_official_window);
        record_window_fixture("host-preview-off", &host);
        let pref = |allow| {
            let mut value = host.browser_preferences();
            value.allow_official_window = allow;
            host.save_browser_preferences(value).unwrap();
        };
        pref(true);
        assert!(host.snapshot().youtube.unwrap().can_open_official_window);
        record_window_fixture("host-preview-on", &host);
        assert!(host
            .open_confirmed_official(
                OfficialRequest::Room(&preview_scope),
                |_| async { false },
                |_| panic!("cancel never opens")
            )
            .await
            .is_ok());
        assert!(host
            .open_confirmed_official(
                OfficialRequest::Room(&preview_scope),
                |_| async {
                    pref(false);
                    pref(true);
                    true
                },
                |_| panic!("preference changed during dialog")
            )
            .await
            .is_err());
        assert!(host
            .open_confirmed_official(
                OfficialRequest::Room(&first_attachment),
                |_| async { panic!("stale lease cannot prompt") },
                |_| panic!("stale lease")
            )
            .await
            .is_err());
        let success = std::cell::Cell::new(0);
        host.open_confirmed_official(
            OfficialRequest::Room(&preview_scope),
            |url| async move {
                assert_eq!(url, "https://www.youtube.com/watch?v=abcdefghijk");
                true
            },
            |url| {
                assert_eq!(url, "https://www.youtube.com/watch?v=abcdefghijk");
                success.set(success.get() + 1);
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(success.get(), 1);
        assert!(host
            .with_official_browsing(true, || -> Result<(), String> {
                panic!("general title route in room")
            })
            .is_err());
        assert!(host.with_official_browsing(false, || Ok(())).is_ok());
        assert!(preview.origin.starts_with("http://127.0.0.1:"));
        assert!(host
            .youtube_preflight_event(event(&old_lease.lease, 1))
            .is_err());
        let mut unavailable = event(&preview.lease, 1);
        // Startup failure, unlike an explicit publisher/referrer refusal,
        // can be followed by fresh exact playable paused evidence.
        unavailable.error = Some(1001);
        let unavailable = host.youtube_preflight_event(unavailable).unwrap();
        assert_eq!(unavailable.youtube.unwrap().error, Some(1001));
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
        record_window_fixture("connected-host-selected", &host);
        let chosen = settled.provider_content.unwrap().selection.unwrap();
        let selected_scope = YoutubeScope::read(&host.lock()).unwrap();
        assert_eq!(selected_scope.video_id, preview_scope.video_id);
        assert_eq!(selected_scope.selection, Some(chosen.context()));
        assert!(preview_scope.check(&host.lock()).is_err());
        assert!(selected_scope.check(&host.lock()).is_ok());
        assert!(host
            .open_confirmed_official(
                OfficialRequest::Room(&preview_scope),
                |_| async { panic!("retired preview cannot prompt") },
                |_| panic!("retired preview")
            )
            .await
            .is_err());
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
        record_window_fixture("connected-guest-selected", &guest);
        let guest_scope = YoutubeScope::read(&guest.lock()).unwrap();
        assert_eq!(guest_scope.selection, Some(chosen.context()));
        // Explicit same-member QUIC reconnect; the transferred title identity
        // is not permission, a player load, or an instruction to open a site.
        let old_transport = guest.lock().client.clone().unwrap();
        old_transport.close_room_transport();
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let changed = {
                    let state = guest.lock();
                    state.network.connected
                        && state
                            .client
                            .as_ref()
                            .is_some_and(|new| !new.is_same_connection(&old_transport))
                };
                if changed {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a real dropped local connection recovers via the guest worker");
        let rejoined = guest.snapshot();
        let after = rejoined
            .provider_content
            .as_ref()
            .and_then(|p| p.selection.as_ref())
            .unwrap();
        assert_eq!(after.context(), chosen.context());
        assert_eq!(after.canonical_url, CANONICAL);
        // Compare the actual host descriptor, the deserialized received
        // selection and its local evidence. None needs the entered query.
        let host_wire = host.lock().provider_room.lock().unwrap().descriptor.clone();
        for serialized in [
            serde_json::to_string(&host_wire).unwrap(),
            serde_json::to_string(&rejoined.provider_content).unwrap(),
        ] {
            assert!(!serialized.contains(LOCAL_MARKER));
            assert!(!serialized.contains("token="));
        }
        assert!(!rejoined.participants.first().unwrap().media_ready);
        let original_tab = host.lock().provider_chooser.selected.clone().unwrap();
        let mut previous_revision = chosen.content_revision;
        for id in ["abcdefghijl", "abcdefghijk"] {
            // Simulation ends at the native player observation. The title
            // authority, dispatch, client transport and inspection are real.
            let mut tab = original_tab.clone();
            let url = format!("https://www.youtube.com/watch?v={id}");
            tab.identity = Some(crate::providers::content::parse_content("youtube", &url).unwrap());
            tab.evidence.as_mut().unwrap().player_content_id = Some(id.to_string());
            tab.document_id = format!("synthetic-current-{id}");
            tab.selection_key = tab.selection_key();
            host.publish_provider_tab(tab).unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let current = guest.snapshot();
                    if current
                        .provider_content
                        .as_ref()
                        .and_then(|p| p.selection.as_ref())
                        .is_some_and(|sel| {
                            sel.content_id == id
                                && sel.canonical_url == url
                                && sel.content_revision > previous_revision
                        })
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            })
            .await
            .expect("new current title delivered to the reconnected guest");
            previous_revision = AppRuntime::selected_provider(&guest.lock())
                .unwrap()
                .content_revision;
            assert!(guest_scope.check(&guest.lock()).is_err());
        }
        eprintln!("B1 same offline title: paste, discovery, SQLite history, real peer join, replacement away and back, real dropped-connection recovery; no unrequested opener");
        guest.leave_party();
        host.leave_party();
        assert!(selected_scope.check(&host.lock()).is_err());
        assert!(guest_scope.check(&guest.lock()).is_err());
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
    fn b3_terminal_embed_same_lease_cannot_restore_ready() {
        for code in [2, 100, 101, 150, 153] {
            let r = host();
            let a = r.youtube_attach().unwrap();
            let selected = context(&r);
            assert_eq!(
                r.youtube_event(selected.clone(), event(&a.lease, 1)).unwrap().provider.readiness,
                crate::providers::sync::ProviderReadiness::PlaybackReady
            );
            let mut denied = event(&a.lease, 2);
            denied.error = Some(code);
            r.youtube_event(selected.clone(), denied).unwrap();
            // Already-refused title may not become ready from a stale PLAYING
            // observation, even if the exact provider/lease/sequence matches.
            let later = r.youtube_event(selected.clone(), event(&a.lease, 3)).unwrap();
            assert_eq!(later.youtube.unwrap().error, Some(code));
            assert_eq!(later.provider.readiness, crate::providers::sync::ProviderReadiness::Error);
            assert!(!r.lock().local_participant.media_ready);
            assert!(r.lock().youtube.verified_embed.is_none());
            let mut recoverable = event(&a.lease, 4);
            recoverable.error = Some(5);
            assert_eq!(r.youtube_event(selected, recoverable).unwrap().youtube.unwrap().error, Some(code));
        }
    }

    #[test]
    fn b3_terminal_embed_cannot_take_new_commands_or_implicit_attachments() {
        let r = host();
        let a = r.youtube_attach().unwrap();
        let selected = context(&r);
        let mut denied = event(&a.lease, 1);
        denied.error = Some(153);
        r.youtube_event(selected.clone(), denied).unwrap();
        assert!(!r.queue_youtube_command(Action::Play, 1000, None));
        assert!(r.lock().youtube.command.is_none());
        assert!(r.youtube_attach().is_err());
        r.youtube_detach(&a.lease).unwrap();
        assert_eq!(r.lock().provider.readiness, crate::providers::sync::ProviderReadiness::Error);
        assert!(r.youtube_attach().is_err());
        r.youtube_driver().unwrap();
        let fresh = r.youtube_attach().unwrap();
        assert_ne!(fresh.lease, a.lease);
        assert!(r.youtube_event(selected, event(&a.lease, 2)).is_err());
        assert_eq!(r.snapshot().youtube.unwrap().error, None);
    }

    #[test]
    fn b3_malformed_wire_diagnostics_cannot_become_ready_or_spoof_absence() {
        let json = serde_json::json!({
            "lease": "synthetic-lease", "seq": 1, "videoId": "abcdefghijk",
            "observedAtMs": 0, "player": event("synthetic-lease", 1).player,
            "playable": true, "metadata": null, "result": null
        });
        for invalid in [
            serde_json::json!(-1), serde_json::json!(65536), serde_json::json!(0.5),
            serde_json::json!("153"), serde_json::json!({ "code": 153 }), serde_json::json!(999),
        ] {
            let mut wire = json.clone();
            wire["error"] = invalid;
            let decoded: EmbedEvent = serde_json::from_value(wire).unwrap();
            assert_eq!(decoded.error, Some(1002));
            assert!(terminal_embed_error(decoded.error.unwrap()));
        }
        let missing: EmbedEvent = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(missing.error, None);
        for (wire, expected) in [(serde_json::json!(5), Some(5)), (serde_json::json!(1000), Some(1000)), (serde_json::json!(1001), Some(1001)), (serde_json::Value::Null, None)] {
            let mut sample = json.clone();
            sample["error"] = wire;
            assert_eq!(serde_json::from_value::<EmbedEvent>(sample).unwrap().error, expected);
        }
    }

    #[test]
    fn b3_unknown_embed_failure_is_explicit_and_invalidates_ready() {
        let r = host();
        let a = r.youtube_attach().unwrap();
        let selected = context(&r);
        r.youtube_event(selected.clone(), event(&a.lease, 1)).unwrap();
        let mut unrecognized = event(&a.lease, 2);
        unrecognized.error = Some(999);
        let refused = r.youtube_event(selected.clone(), unrecognized).unwrap();
        assert_eq!(refused.youtube.unwrap().error, Some(1002));
        assert_eq!(refused.provider.readiness, crate::providers::sync::ProviderReadiness::Error);
        assert!(r.lock().youtube.verified_embed.is_none());
        assert!(!r.lock().local_participant.media_ready);
        assert_eq!(r.youtube_event(selected, event(&a.lease, 3)).unwrap().youtube.unwrap().error, Some(1002));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn b3_terminal_preflight_never_publishes_after_refusal() {
        let _network = super::super::tests::loopback_env_lock().lock().await;
        let root = std::env::temp_dir().join(format!("mp-b3-refusal-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&root).unwrap();
        let runtime = AppRuntime::new_with_key_store_for_test(Arc::new(crate::secure::FakeKeyStore::new()));
        runtime.init_db_at_path(&root.join("synthetic.sqlite3"));
        runtime.init_cache_root_for_test(root.join("cache"));
        runtime.set_room_browser_launcher(Arc::new(|_, _| panic!("no real provider")));
        let ticket = "bd1ad98abad42ae29a0023f8b293cc01";
        let attempt = runtime.begin_owned_creation(ticket).unwrap();
        runtime.create_owned_youtube(&attempt, "https://www.youtube.com/watch?v=abcdefghijk").await.unwrap();
        runtime.complete_owned_creation(ticket).unwrap();
        let a = runtime.youtube_attach().unwrap();
        let mut unavailable = event(&a.lease, 1);
        unavailable.error = Some(153);
        assert_eq!(runtime.youtube_preflight_event(unavailable).unwrap().youtube.unwrap().error, Some(153));
        let later = runtime.youtube_preflight_event(event(&a.lease, 2)).unwrap();
        assert!(later.provider_content.is_none());
        assert_eq!(later.youtube.unwrap().error, Some(153));
        assert!(runtime.youtube_attach().is_err());
        assert!(!runtime.lock().local_participant.media_ready);
        runtime.leave_party();
        drop(runtime);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn b3_unknown_candidate_return_retires_only_candidate() {
        let (r, selected, closes) = healthy_managed_return_fixture(true);
        r.youtube_driver().unwrap();
        let a = r.youtube_attach().unwrap();
        let mut unrecognized = event(&a.lease, 1);
        unrecognized.error = Some(999);
        let refused = r.youtube_event(selected.clone(), unrecognized).unwrap();
        assert!(refused.youtube.unwrap().managed_fallback);
        assert!(r.lock().youtube.return_to_embed.is_none());
        assert!(r.lock().chrome_session.is_some());
        assert!(!r.lock().local_participant.media_ready);
        assert_eq!(closes.load(Ordering::Relaxed), 0);
        assert!(r.youtube_event(selected, event(&a.lease, 2)).is_err());
        r.leave_party();
    }

    #[test]
    fn embed_errors_are_explicit_and_retry_clears_them() {
        for code in [2, 5, 100, 101, 150, 153, 1000, 1001, 1002] {
            let r = host();
            let a = r.youtube_attach().unwrap();
            let mut e = event(&a.lease, 1);
            e.error = Some(code);
            r.youtube_event(context(&r), e).unwrap();
            assert_eq!(r.lock().youtube.error, Some(code));
            if terminal_embed_error(code) {
                assert!(r.youtube_attach().is_err());
                r.youtube_driver().unwrap(); // explicit action only, not a re-render
            }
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
        // Positive fallback fixtures explicitly enable the local setting.
        let file = std::env::temp_dir().join(format!("mp-fallback-policy-{}.json", Uuid::now_v7()));
        r.load_browser_preferences(file.clone());
        let mut settings = r.browser_preferences();
        settings.allow_official_window = true;
        r.save_browser_preferences(settings).unwrap();
        std::fs::remove_file(file).unwrap();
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
    fn b1_managed_youtube_never_offers_or_dispatches_in_app_only() {
        let r = host();
        assert!(!r.browser_preferences().allow_official_window);
        bind_fixture_invitation(&r);
        let selection = context(&r);
        let frame = r.youtube_attach().unwrap();
        r.youtube_event(selection.clone(), event(&frame.lease, 1))
            .unwrap();
        let mut lost = event(&frame.lease, 2);
        lost.error = Some(5);
        r.youtube_event(selection.clone(), lost).unwrap();
        record_window_fixture("host-title-off", &r);
        let offered = r.snapshot().youtube.unwrap().can_open_managed_fallback;
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let opens = count.clone();
        r.set_room_browser_launcher(Arc::new(move |_, _| {
            opens.fetch_add(1, Ordering::Relaxed);
            Err("fixture never opens a browser".into())
        }));
        assert!(r.open_managed_youtube_fallback(&selection).is_err());
        assert_eq!((offered, count.load(Ordering::Relaxed)), (false, 0));
    }

    #[tokio::test]
    async fn b1_managed_confirmation_decline_and_private_epoch_change_never_switch() {
        let r = host();
        let selection = ready_then_lost(&r);
        let scope = YoutubeScope::read(&r.lock()).unwrap();
        record_window_fixture("host-title-on", &r);
        let original = r.snapshot().room.room_id;
        r.set_room_browser_launcher(Arc::new(|_, _| panic!("must not reach launcher")));
        let result = r
            .confirm_managed_youtube(scope.clone(), |canonical| async move {
                assert_eq!(canonical, "https://www.youtube.com/watch?v=abcdefghijk");
                false
            })
            .await
            .unwrap();
        assert_eq!(result.room.room_id, original);
        assert!(result.youtube.unwrap().enabled);
        assert!(r
            .confirm_managed_youtube(scope.clone(), |_| async {
                r.lock().manual_website_privacy_epoch += 1;
                true
            })
            .await
            .is_err());
        assert_eq!(context(&r), selection);
        let mut expired = r.managed_approval(&scope).unwrap();
        expired.started = Instant::now() - Duration::from_secs(61);
        assert!(r.switch_youtube_player(&scope, Some(expired)).is_err());
        assert!(r.lock().youtube.enabled);
    }

    #[tokio::test]
    async fn b1_managed_spawn_rechecks_permission_after_queueing_and_commits_only_once() {
        for revoke in [false, true] {
            let r = host();
            ready_then_lost(&r);
            let scope = YoutubeScope::read(&r.lock()).unwrap();
            let (opens, retires) = (
                Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            );
            let counter = opens.clone();
            let app = r.clone();
            let file = std::env::temp_dir().join(format!("mp-toggle-{}.json", Uuid::now_v7()));
            let path = file.clone();
            r.set_scoped_room_browser_launcher(Arc::new(move |provider, url, permit| {
                assert_eq!(
                    (provider, url),
                    ("youtube", "https://www.youtube.com/watch?v=abcdefghijk")
                );
                if revoke {
                    // Reload with the setting off, then explicitly re-enable. A boolean-only
                    // lookup here would incorrectly reuse the old confirmation.
                    app.load_browser_preferences(path.clone());
                    let mut settings = app.browser_preferences();
                    settings.allow_official_window = true;
                    app.save_browser_preferences(settings).unwrap();
                }
                permit.unwrap().dispatch(|| {
                    counter.fetch_add(1, Ordering::Relaxed);
                    Box::new(OwnedFixturePlayer(retires.clone(), false))
                        as crate::providers::session::OwnedProviderSession
                })
            }));
            let result = r.confirm_managed_youtube(scope, |_| async { true }).await;
            assert_eq!(result.is_ok(), !revoke);
            assert_eq!(opens.load(Ordering::Relaxed), usize::from(!revoke));
            assert_eq!(r.lock().youtube.enabled, revoke);
            // Release the fake-only test closure and, on the happy path, owned player.
            r.set_room_browser_launcher(Arc::new(|_, _| panic!("unexpected launch")));
            r.leave_party();
            if revoke {
                std::fs::remove_file(file).unwrap();
            }
        }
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
        assert!(r.youtube_attach().is_err());
        r.youtube_driver().unwrap();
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
    struct OwnedFixturePlayer(Arc<std::sync::atomic::AtomicUsize>, bool);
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
        fn pause_for_youtube_return(
            &self,
            selection: &crate::providers::selection::ProviderSelection,
            tab: &crate::providers::content::ContentTab,
            current: &dyn Fn() -> bool,
        ) -> Result<Observation, String> {
            if !self.1
                || !current()
                || !tab
                    .identity
                    .as_ref()
                    .is_some_and(|i| selection.matches_identity(i))
            {
                return Err("Synthetic fixture pause refusal".into());
            }
            let mut sample = tab.player.clone().expect("fixture observation");
            sample.paused = true;
            Ok(sample)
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

    fn healthy_managed_return_fixture(
        pause_allowed: bool,
    ) -> (
        AppRuntime,
        SelectionContext,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let runtime = host();
        let context = ready_then_lost(&runtime);
        let closes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = closes.clone();
        runtime.set_room_browser_launcher(Arc::new(move |_, _| {
            Ok(Box::new(OwnedFixturePlayer(counter.clone(), pause_allowed)))
        }));
        runtime.open_managed_youtube_fallback(&context).unwrap();
        {
            let mut state = runtime.lock();
            let selection = AppRuntime::selected_provider(&state).unwrap();
            let mut tab = crate::providers::content::ContentTab {
                player: Some(Observation {
                    position_ms: 30_000,
                    duration_ms: 90_000,
                    buffer_ms: 30_000,
                    ready_state: 4,
                    paused: false,
                    ended: false,
                    seeking: false,
                }),
                target_id: "fixture-owned-browser-tab".into(),
                title: selection.title.clone(),
                identity: Some(
                    crate::providers::content::parse_content("youtube", &selection.canonical_url)
                        .unwrap(),
                ),
                selection_key: String::new(),
                thumbnail_url: None,
                document_id: "fixture-document".into(),
                media_epoch: None,
                focused: true,
                visible: true,
                playback_ready: true,
                evidence: Some(selection.evidence.clone()),
                issue: None,
            };
            tab.selection_key = tab.selection_key();
            state.provider_chooser.reconcile(vec![tab.clone()]);
            state
                .provider_chooser
                .confirm(&tab.target_id, &tab.selection_key)
                .unwrap();
            state.provider.readiness = crate::providers::sync::ProviderReadiness::PlaybackReady;
            state.room_state = RoomState::ReadyCheck;
        }
        (runtime, context, closes)
    }

    #[test]
    fn m41h_managed_return_parks_old_owner_and_requires_exact_paused_seek_receipt() {
        let (r, context, closes) = healthy_managed_return_fixture(true);
        r.host_send_chat("Synthetic retained chat".into()).unwrap();
        let snapshot = r.youtube_driver().unwrap();
        assert!(snapshot.youtube.unwrap().returning_from_managed);
        assert!(r.lock().chrome_session.is_some());
        assert_eq!(closes.load(Ordering::Relaxed), 0);
        assert!(!r.queue_youtube_command(Action::Play, 30_000, None));
        assert!(r.detect_provider_session_status("youtube").is_err());
        assert!(r
            .navigate_provider_to("youtube", "https://www.youtube.com/watch?v=abcdefghijk")
            .is_err());
        let attachment = r.youtube_attach().unwrap();
        let first = r
            .youtube_event(context.clone(), event(&attachment.lease, 1))
            .unwrap();
        let command = first
            .youtube
            .unwrap()
            .command
            .expect("private candidate seek");
        assert_eq!(command.action, Action::Seek);
        assert_eq!(command.target_ms, 30_000);
        assert!(command.operation_id.is_none());
        assert!(r.lock().chrome_session.is_some());
        assert_eq!(closes.load(Ordering::Relaxed), 0);
        let mut unbound = event(&attachment.lease, 2);
        unbound.player.position_ms = 30_000;
        unbound.result = Some(EmbedResult {
            serial: command.serial,
            command_id: "different-command".into(),
            outcome: Outcome::Applied,
        });
        r.youtube_event(context.clone(), unbound).unwrap();
        assert!(r.lock().chrome_session.is_some());
        assert_eq!(closes.load(Ordering::Relaxed), 0);
        let mut matched = event(&attachment.lease, 3);
        matched.player.position_ms = 30_030;
        matched.result = Some(EmbedResult {
            serial: command.serial,
            command_id: command.command_id,
            outcome: Outcome::Applied,
        });
        let retiring = r.youtube_event(context.clone(), matched).unwrap();
        assert!(retiring.youtube.unwrap().returning_from_managed);
        assert!(r.lock().chrome_session.is_none());
        assert_eq!(closes.load(Ordering::Relaxed), 1);
        assert!(!r.queue_youtube_command(Action::Play, 30_000, None));
        assert!(r
            .youtube_event(context.clone(), event(&attachment.lease, 3))
            .is_err());
        let mut buffered = event(&attachment.lease, 4);
        buffered.player.position_ms = 30_030;
        buffered.observed_at_ms = r
            .lock()
            .youtube
            .return_to_embed
            .as_ref()
            .unwrap()
            .retired_at_ms
            .unwrap();
        assert!(r.youtube_event(context.clone(), buffered).is_err());
        std::thread::sleep(Duration::from_millis(3));
        let mut fresh = event(&attachment.lease, 5);
        fresh.player.position_ms = 30_030;
        let result = r.youtube_event(context.clone(), fresh).unwrap();
        assert!(!result.youtube.unwrap().returning_from_managed);
        assert_eq!(result.chat.last().unwrap().body, "Synthetic retained chat");
        assert!(!result.participants[0].media_ready);
        assert_ne!(r.lock().room_state, RoomState::Playing);
        r.leave_party();
    }

    #[test]
    fn m41h_return_cannot_claim_old_browser_after_late_candidate_changes() {
        let (r, context, closes) = healthy_managed_return_fixture(true);
        r.youtube_driver().unwrap();
        let attachment = r.youtube_attach().unwrap();
        let mut exact = event(&attachment.lease, 1);
        exact.player.position_ms = 30_000;
        r.youtube_event(context.clone(), exact).unwrap();
        assert_eq!(closes.load(Ordering::Relaxed), 1);
        std::thread::sleep(Duration::from_millis(3));
        let mut changed = event(&attachment.lease, 2);
        changed.player.duration_ms = 93_000;
        r.youtube_event(context.clone(), changed).unwrap();
        let state = r.lock();
        assert!(!state.youtube.enabled);
        assert!(!state.youtube.managed_fallback);
        assert!(state.youtube.return_to_embed.is_none());
        assert!(state.chrome_session.is_none());
        assert!(!state.local_participant.media_ready);
        drop(state);
        assert!(r
            .youtube_event(context, event(&attachment.lease, 3))
            .is_err());
        r.leave_party();
    }

    #[test]
    fn m41h_return_close_retires_candidate_before_any_late_receipt() {
        let (r, context, closes) = healthy_managed_return_fixture(true);
        r.youtube_driver().unwrap();
        let attachment = r.youtube_attach().unwrap();
        let command = r
            .youtube_event(context.clone(), event(&attachment.lease, 1))
            .unwrap()
            .youtube
            .unwrap()
            .command
            .unwrap();
        r.close_provider_session();
        let mut late = event(&attachment.lease, 2);
        late.player.position_ms = command.target_ms;
        late.result = Some(EmbedResult {
            serial: command.serial,
            command_id: command.command_id,
            outcome: Outcome::Applied,
        });
        assert!(r.youtube_event(context, late).is_err());
        assert!(!r.snapshot().youtube.unwrap().enabled);
        assert_eq!(closes.load(Ordering::Relaxed), 1);
        r.leave_party();
    }

    #[test]
    fn m41h_return_failure_timeout_and_old_pause_refusal_keep_old_route_without_play() {
        for case in [
            "denied",
            "timeout",
            "wrong",
            "wrong-duration",
            "seek-refused",
            "detached",
            "privacy",
            "pause-refused",
        ] {
            let (r, context, closes) = healthy_managed_return_fixture(case != "pause-refused");
            let started = r.youtube_driver();
            if case == "pause-refused" {
                assert!(started.is_err());
            } else {
                started.unwrap();
                let attachment = r.youtube_attach().unwrap();
                match case {
                    "timeout" => {
                        r.lock().youtube.return_to_embed.as_mut().unwrap().deadline =
                            Instant::now() - Duration::from_secs(1);
                        r.check_youtube_health();
                    }
                    "detached" => r.youtube_detach(&attachment.lease).unwrap(),
                    "privacy" => {
                        r.set_privacy_mode(true);
                        r.set_privacy_mode(false);
                    }
                    "denied" | "wrong" | "wrong-duration" => {
                        let mut bad = event(&attachment.lease, 1);
                        if case == "denied" {
                            bad.error = Some(150);
                        } else if case == "wrong-duration" {
                            bad.player.duration_ms = 93_000;
                        } else {
                            bad.video_id = Some("wrongvideo1".into());
                        }
                        r.youtube_event(context.clone(), bad).unwrap();
                    }
                    _ => {
                        let command = r
                            .youtube_event(context.clone(), event(&attachment.lease, 1))
                            .unwrap()
                            .youtube
                            .unwrap()
                            .command
                            .unwrap();
                        let mut bad = event(&attachment.lease, 2);
                        bad.result = Some(EmbedResult {
                            serial: command.serial,
                            command_id: command.command_id,
                            outcome: Outcome::Rejected,
                        });
                        r.youtube_event(context.clone(), bad).unwrap();
                    }
                }
                assert!(r
                    .youtube_event(context.clone(), event(&attachment.lease, 10))
                    .is_err());
            }
            let state = r.lock();
            assert!(state.youtube.return_to_embed.is_none(), "{case}");
            assert!(state.youtube.managed_fallback, "{case}");
            assert!(state.chrome_session.is_some(), "{case}");
            assert_eq!(
                state.playback.route(),
                Some(crate::playback::runtime::PlaybackRoute::ManagedChromium),
                "{case}"
            );
            assert!(!state.local_participant.media_ready, "{case}");
            assert_ne!(state.room_state, RoomState::Playing, "{case}");
            drop(state);
            assert_eq!(closes.load(Ordering::Relaxed), 0, "{case}");
            r.leave_party();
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
            Ok(Box::new(OwnedFixturePlayer(retires.clone(), false)))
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
            Ok(Box::new(OwnedFixturePlayer(closing.clone(), false)))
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
