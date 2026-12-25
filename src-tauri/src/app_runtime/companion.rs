use super::*;
use crate::companion::host::{CompanionRequest, CompanionResponse};
use crate::companion::{self, Capability, CompanionErrorCode, MAX_FRAME_BYTES, PROTOCOL_VERSION};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};

/// What the companion can honestly do. Reading a tab the user pointed at, and
/// operating the player inside it, are both refusals-by-omission candidates: the
/// extension applies only play/pause/seek on a real media element, and reports
/// `commandError` when the page refuses instead of pretending it worked.
///
/// Navigation stays off: opening a URL in the user's own browser is a different
/// consent than playing the tab they already chose.
pub const GRANTED_CAPABILITIES: [Capability; 4] = [
    Capability::IdentifyTab,
    Capability::ReportContent,
    Capability::ReportPlayback,
    Capability::ControlPlayback,
];

/// A canonical command on its way to the page. The app cannot push: the extension
/// collects it on its next report, applies it, and acks by id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingCompanionCommand {
    pub id: u64,
    operation_nonce: String,
    /// The coordinator's own command this answers, so the ack settles the right
    /// canonical command instead of a lookalike.
    pub command_id: crate::playback::contract::CommandId,
    /// The tab this command belongs to. A command for a tab the user has since
    /// left must never fire on the tab they are on now.
    binding: CompanionBinding,
    pub action: String,
    pub position_ms: Option<u64>,
    pub issued_at: std::time::Instant,
    pub deadline: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompanionBinding {
    pairing: u64,
    room: Option<String>,
    generation: u64,
    tab_id: u64,
    document_id: String,
    media_epoch: String,
    selection_key: String,
}

fn companion_binding(state: &AppRuntimeState, tab_id: u64) -> Option<CompanionBinding> {
    let target = format!("companion:{tab_id}");
    let tab = state
        .provider_chooser
        .tabs
        .iter()
        .find(|tab| tab.target_id == target && !tab.document_id.is_empty())?;
    let (media_tab, media_document, media_epoch) = state.companion.media_identity.as_ref()?;
    if *media_tab != tab_id || media_document != &tab.document_id {
        return None;
    }
    Some(CompanionBinding {
        pairing: state.companion.pairing_generation,
        room: state.credentials.as_ref().map(|room| room.room_id.clone()),
        generation: state.session_generation,
        tab_id,
        document_id: tab.document_id.clone(),
        media_epoch: media_epoch.clone(),
        selection_key: tab.selection_key(),
    })
}

static ENDPOINT_TRANSACTION: std::sync::Mutex<()> = std::sync::Mutex::new(());
const PAIRING_TTL: Duration = Duration::from_secs(5 * 60);
const REPORT_TTL: Duration = Duration::from_secs(6);

/// A command that waited this long without being picked up is stale: the user has
/// moved on (paused again, left the room) and replaying it later would fight them.
const COMMAND_TTL: std::time::Duration = std::time::Duration::from_secs(4);

/// How long a command handed to the page may go unanswered before its fate is
/// unknown. The page acks on its next tick, so this only elapses when the ack was
/// lost: a suspended service worker, a tab closed mid-command, a navigation.
const ACK_TTL: std::time::Duration = std::time::Duration::from_secs(8);

#[derive(Default)]
pub(super) struct CompanionState {
    pub listening: bool,
    pub port: u16,
    endpoint: Option<std::path::PathBuf>,
    pub pairing: Option<companion::Pairing>,
    pub pairing_issued: Option<Instant>,
    pub pairing_generation: u64,
    pub last_report_at: Option<Instant>,
    // The current selected-document observation, not a playable URL or route.
    // Older protocol-4 clients can report but cannot establish this identity.
    media_identity: Option<(u64, String, String)>,
    pub attempts: u8,
    pub secret: Option<[u8; 32]>,
    pub sequence: Option<u64>,
    pub browser: Option<String>,
    pub last_error: Option<CompanionErrorCode>,
    pub stop: Option<Arc<AtomicBool>>,
    pub task: Option<std::thread::JoinHandle<()>>,
    /// Command channel: one command in flight at a time, newest wins.
    pub next_command_id: u64,
    pub pending_command: Option<PendingCompanionCommand>,
    /// The command the page was actually handed and has not answered. Kept apart
    /// from `pending_command` so a newer command queued behind it is not the one
    /// an older refusal settles, and so a lost ack can expire on its own.
    pub delivered_command: Option<PendingCompanionCommand>,
    outcomes: std::collections::VecDeque<(u64, crate::playback::contract::CommandOutcome)>,
    /// Highest command id the page reported applying or refusing.
    pub last_applied: u64,
    /// Why the page refused the last command, in the closed vocabulary.
    pub last_command_error: Option<String>,
    /// What the page last told us, so the UI can show the live tab honestly.
    pub last_report: Option<CompanionReport>,
}

/// The last accepted report, kept small and numeric: diagnostics without content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompanionReport {
    pub position_ms: u64,
    pub duration_ms: u64,
    pub buffer_ms: u64,
    pub ready_state: u8,
    pub paused: bool,
    pub fullscreen: bool,
    pub picture_in_picture: bool,
    pub media_count: u32,
    pub title: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionStatus {
    pub listening: bool,
    pub port: u16,
    pub pairing_code: Option<String>,
    pub paired: bool,
    pub connection_state: String,
    pub browser: Option<String>,
    pub protocol: u8,
    pub granted: Vec<String>,
    pub refused: Vec<RefusedCapability>,
    pub error: Option<String>,
    pub guidance: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefusedCapability {
    pub capability: String,
    pub reason: String,
}

/// Nothing can answer a command once the page can no longer reach us: unlinking,
/// stopping the service or pairing again settles what is outstanding, because the
/// playback authority would otherwise wait on an answer that cannot arrive.
fn settle_outstanding(
    state: &mut AppRuntimeState,
    outcome: crate::playback::contract::CommandOutcome,
) {
    let pending = state.companion.pending_command.take();
    let delivered = state.companion.delivered_command.take();
    for command in pending.into_iter().chain(delivered) {
        finish_companion(state, command, outcome);
    }
}

fn finish_companion(
    state: &mut AppRuntimeState,
    command: PendingCompanionCommand,
    outcome: crate::playback::contract::CommandOutcome,
) {
    state.playback.finish(command.command_id, outcome);
    state.companion.outcomes.push_back((command.id, outcome));
    while state.companion.outcomes.len() > 32 {
        state.companion.outcomes.pop_front();
    }
}

impl AppRuntime {
    pub fn companion_status(&self) -> CompanionStatus {
        Self::companion_status_from_state(&self.lock())
    }

    pub(super) fn companion_status_from_state(state: &AppRuntimeState) -> CompanionStatus {
        let current_player = state
            .companion
            .last_report_at
            .is_some_and(|time| time.elapsed() <= REPORT_TTL)
            && state
                .companion
                .media_identity
                .as_ref()
                .is_some_and(|(tab, doc, epoch)| {
                    state.provider_chooser.tabs.iter().any(|t| {
                        t.target_id == format!("companion:{tab}")
                            && t.document_id == *doc
                            && t.media_epoch.as_ref() == Some(epoch)
                            && t.playback_ready
                    })
                });
        CompanionStatus {
            listening: state.companion.listening,
            port: state.companion.port,
            pairing_code: state
                .companion
                .pairing
                .as_ref()
                .filter(|_| {
                    state
                        .companion
                        .pairing_issued
                        .is_some_and(|time| time.elapsed() <= PAIRING_TTL)
                })
                .map(|p| p.code.clone()),
            paired: state.companion.secret.is_some(),
            connection_state: if !state.companion.listening {
                "idle"
            } else if state.companion.last_error == Some(CompanionErrorCode::PermissionDenied) {
                "permissionDenied"
            } else if state.companion.secret.is_some() {
                match state.companion.last_report_at {
                    Some(time) if time.elapsed() > REPORT_TTL => "disconnected",
                    Some(_) => "connected",
                    None => "paired",
                }
            } else if state
                .companion
                .pairing_issued
                .is_some_and(|time| time.elapsed() > PAIRING_TTL)
            {
                "expired"
            } else {
                "waiting"
            }
            .into(),
            browser: state.companion.browser.clone(),
            protocol: PROTOCOL_VERSION,
            granted: GRANTED_CAPABILITIES
                .iter()
                .filter(|c| {
                    **c != Capability::ControlPlayback
                        || state.companion.secret.is_none()
                        || current_player
                })
                .map(|capability| capability.as_str().to_string())
                .collect(),
            refused: {
                let mut items = refused_capabilities();
                if state.companion.secret.is_some() && !current_player {
                    items.push(RefusedCapability {
                        capability: Capability::ControlPlayback.as_str().into(),
                        reason: "No verified current player. Update the extension or choose the intended tab again.".into(),
                    });
                }
                items
            },
            error: state.companion.last_error.map(|error| format!("{error:?}")),
            guidance: state
                .companion
                .last_error
                .map(|error| error.guidance().to_string()),
        }
    }

    /// Capabilities that stay off, each with the reason it is off. Reported to the
    /// extension so the UI can say why instead of hiding a button.
    pub fn companion_refused() -> Vec<RefusedCapability> {
        refused_capabilities()
    }

    /// True when this build accepts commands for a companion-watched tab. The
    /// coordinator asks before routing, so a report-only build says so instead of
    /// dropping commands silently.
    pub fn companion_accepts_commands() -> bool {
        GRANTED_CAPABILITIES.contains(&Capability::ControlPlayback)
    }

    /// Dispatch the canonical command through the one playback runtime. A
    /// bounded handoff captures its id without recursively taking the state lock.
    pub(super) fn dispatch_companion_playback(
        &self,
        action: crate::providers::playback::Action,
        position_ms: u64,
        generation: u64,
        deadline: Option<Instant>,
        expected: Option<(&str, &str)>,
    ) -> Result<u64, String> {
        use crate::playback::{
            contract::{CommandOutcome, PlaybackCommand},
            runtime::PlaybackRoute,
        };
        let mut state = self.lock();
        let tab_id =
            Self::companion_selected_target(&state).ok_or("Choose a browser tab first.")?;
        if state.session_generation != generation
            || state.provider.manual_sync
            || expected.is_some_and(|(operation, document_key)| {
                (!operation.is_empty()
                    && state.last_committed_operation_id.as_deref() != Some(operation))
                    || !state
                        .provider_chooser
                        .selected
                        .as_ref()
                        .is_some_and(|tab| tab.selection_key() == document_key)
            })
        {
            return Err("The browser route changed.".into());
        }
        let route = state.provider_companion_route.map_or(
            PlaybackRoute::Companion,
            browser_preferences::BrowserChoice::companion_playback_route,
        );
        let command = match action {
            crate::providers::playback::Action::Play => PlaybackCommand::Play,
            crate::providers::playback::Action::Pause => PlaybackCommand::Pause,
            crate::providers::playback::Action::Seek => PlaybackCommand::Seek { position_ms },
        };
        let (out, input) = std::sync::mpsc::sync_channel(1);
        state.playback.install_remote(route, move |envelope| {
            if out.try_send(envelope.id).is_ok() {
                CommandOutcome::Accepted
            } else {
                CommandOutcome::Rejected
            }
        });
        if state
            .playback
            .dispatch(command)
            .map_err(|error| error.to_string())?
            != CommandOutcome::Accepted
        {
            return Err("Movie Party could not queue this browser operation.".into());
        }
        let command_id = input
            .try_recv()
            .map_err(|_| "No browser command was dispatched.")?;
        let (action, target) = match action {
            crate::providers::playback::Action::Play => ("play", None),
            crate::providers::playback::Action::Pause => ("pause", None),
            crate::providers::playback::Action::Seek => ("seek", Some(position_ms)),
        };
        let queued =
            Self::enqueue_companion(&mut state, command_id, tab_id, action, target, deadline);
        if queued.is_err() {
            state.playback.finish(command_id, CommandOutcome::Rejected);
        }
        queued
    }

    pub(super) fn companion_operation_outcome(
        &self,
        id: u64,
    ) -> Option<crate::playback::contract::CommandOutcome> {
        let mut state = self.lock();
        Self::expire_companion_commands(&mut state);
        let index = state
            .companion
            .outcomes
            .iter()
            .position(|(completed, _)| *completed == id)?;
        state
            .companion
            .outcomes
            .remove(index)
            .map(|(_, outcome)| outcome)
    }

    pub fn companion_queue_command(
        &self,
        command_id: crate::playback::contract::CommandId,
        tab_id: u64,
        action: &str,
        position_ms: Option<u64>,
    ) -> Result<u64, String> {
        Self::enqueue_companion(
            &mut self.lock(),
            command_id,
            tab_id,
            action,
            position_ms,
            None,
        )
    }

    fn enqueue_companion(
        state: &mut AppRuntimeState,
        command_id: crate::playback::contract::CommandId,
        tab_id: u64,
        action: &str,
        position_ms: Option<u64>,
        deadline: Option<Instant>,
    ) -> Result<u64, String> {
        use crate::playback::contract::CommandOutcome;
        if state.companion.secret.is_none() {
            return Err("No browser is paired with Movie Party yet.".into());
        }
        Self::expire_companion_commands(state);
        let binding =
            companion_binding(state, tab_id).ok_or("Choose the current browser tab again.")?;
        if state.credentials.is_some()
            && !state
                .provider_chooser
                .selected
                .as_ref()
                .is_some_and(|chosen| {
                    chosen.selection_key() == binding.selection_key && chosen.playback_ready
                })
        {
            return Err("This room has no ready browser document.".into());
        }
        state.companion.next_command_id = state.companion.next_command_id.saturating_add(1);
        let id = state.companion.next_command_id;
        settle_outstanding(state, CommandOutcome::Superseded);
        state.companion.pending_command = Some(PendingCompanionCommand {
            id,
            operation_nonce: uuid::Uuid::now_v7().to_string(),
            command_id,
            binding,
            action: action.to_string(),
            position_ms,
            issued_at: Instant::now(),
            deadline,
        });
        Ok(id)
    }

    fn expire_companion_commands(state: &mut AppRuntimeState) {
        use crate::playback::contract::CommandOutcome;
        if let Some(stale) = state.companion.last_report_at.filter(|seen| {
            seen.elapsed() > REPORT_TTL
                && (!state.provider_chooser.tabs.is_empty()
                    || state.companion.last_report.is_some())
        }) {
            Self::clear_companion_selection(state);
            // Keep the disconnected state visible until a fresh observed tab.
            state.companion.last_report_at = Some(stale);
        }
        for delivered in [false, true] {
            let slot = if delivered {
                &state.companion.delivered_command
            } else {
                &state.companion.pending_command
            };
            let item = slot.clone();
            if let Some(item) = item {
                let binding = &item.binding;
                let started = item.issued_at;
                let ttl = if delivered { ACK_TTL } else { COMMAND_TTL };
                let outcome = if companion_binding(state, binding.tab_id).as_ref() != Some(binding)
                {
                    Some(CommandOutcome::Cancelled)
                } else if started.elapsed() > ttl
                    || (!delivered && item.deadline.is_some_and(|d| Instant::now() > d))
                {
                    Some(CommandOutcome::TimedOut)
                } else {
                    None
                };
                if let Some(outcome) = outcome {
                    if delivered {
                        state.companion.delivered_command = None;
                    } else {
                        state.companion.pending_command = None;
                    }
                    finish_companion(state, item, outcome);
                }
            }
        }
    }

    fn take_companion_command(
        state: &mut AppRuntimeState,
        tab_id: u64,
        document_id: &str,
    ) -> Option<companion::host::CompanionCommand> {
        Self::expire_companion_commands(state);
        if state.companion.delivered_command.is_some() {
            return None;
        }
        let pending = state.companion.pending_command.as_ref()?;
        if pending.binding.tab_id != tab_id || pending.binding.document_id != document_id {
            return None;
        }
        let pending = state.companion.pending_command.take()?;
        let command = companion::host::CompanionCommand {
            id: pending.id,
            document_id: pending.binding.document_id.clone(),
            media_epoch: pending.binding.media_epoch.clone(),
            operation_nonce: pending.operation_nonce.clone(),
            action: pending.action.clone(),
            position_ms: pending.position_ms,
            duration_ms: state
                .provider_chooser
                .tabs
                .iter()
                .find(|tab| {
                    tab.target_id == format!("companion:{}", pending.binding.tab_id)
                        && tab.document_id == pending.binding.document_id
                })
                .and_then(|tab| tab.player.as_ref())
                .map(|item| item.duration_ms),
        };
        state.companion.delivered_command = Some(pending);
        Some(command)
    }

    fn settle_companion_command(
        state: &mut AppRuntimeState,
        tab: u64,
        document: &str,
        request: &CompanionRequest,
    ) {
        use crate::playback::contract::CommandOutcome;
        Self::expire_companion_commands(state);
        let id = match (
            request.applied_command,
            request.answered_command,
            request.command_error.as_deref(),
        ) {
            (Some(id), None, None) | (None, Some(id), Some(_)) => id,
            _ => return,
        };
        if !state
            .companion
            .delivered_command
            .as_ref()
            .is_some_and(|item| {
                item.id == id
                    && item.binding.tab_id == tab
                    && item.binding.document_id == document
                    && request.media_epoch.as_deref() == Some(&item.binding.media_epoch)
                    && request.operation_nonce.as_deref() == Some(&item.operation_nonce)
            })
        {
            return;
        }
        let Some(item) = state.companion.delivered_command.take() else {
            return;
        };
        // The extension's assignment is not a receipt. Require a signed, fresh
        // actual observation with the same source and operation. The client
        // measures stable dwell using performance.now (monotonic within the
        // owned document); server lifetime is independently bounded by Instant.
        let observation_proves_effect = || {
            let (Some(position), Some(from), Some(dwell)) = (
                request.position_ms,
                request.observed_from_ms,
                request.observed_for_ms,
            ) else {
                return false;
            };
            if !(125..=3_000).contains(&dwell)
                || request.seeking != Some(false)
                || request.ended != Some(false)
                || request.media_count != Some(1)
                || !request.ready_state.is_some_and(|s| (2..=4).contains(&s))
            {
                return false;
            }
            match item.action.as_str() {
                "seek" => item.position_ms.is_some_and(|target| {
                    let tolerance = crate::sync::policy::SyncPolicy::TUNED.seek_tolerance_ms as u64;
                    position.abs_diff(target) <= tolerance && from.abs_diff(target) <= tolerance
                }),
                "pause" => request.paused == Some(true) && position.abs_diff(from) <= 25,
                "play" => request.paused == Some(false) && position.saturating_sub(from) >= 40,
                _ => false,
            }
        };
        state.companion.last_applied = state.companion.last_applied.max(id);
        state.companion.last_command_error = request.command_error.clone();
        let outcome = match request.command_error.as_deref() {
            Some("Unsupported") => CommandOutcome::Unsupported,
            Some(_) => CommandOutcome::Rejected,
            None if observation_proves_effect() => CommandOutcome::Applied,
            None => {
                state.companion.last_command_error = Some("NotReady".into());
                CommandOutcome::Rejected
            }
        };
        finish_companion(state, item, outcome);
    }

    /// The live tab as the page last described it (for the UI and diagnostics).
    pub fn companion_report(&self) -> Option<CompanionReport> {
        self.lock().companion.last_report.clone()
    }

    /// Has a command been delivered but never acknowledged? The UI says "waiting"
    /// rather than claiming the tab obeyed.
    pub fn companion_command_pending(&self) -> bool {
        let state = self.lock();
        state.companion.pending_command.is_some() || state.companion.delivered_command.is_some()
    }

    /// Feed a report into the one playback authority. The companion is a sink:
    /// it never schedules, never corrects drift and never decides a play.
    fn publish_companion_observation(
        state: &mut AppRuntimeState,
        report: &CompanionReport,
        seeking: bool,
    ) {
        use crate::playback::contract::PlaybackEventKind;
        state.sync.position_ms = report.position_ms;
        state.buffer.guest_buffer_ahead_ms = report.buffer_ms;
        state.playback.observe(PlaybackEventKind::Position {
            position_ms: report.position_ms,
        });
        state.playback.observe(PlaybackEventKind::Buffer {
            buffered_ahead_ms: Some(report.buffer_ms),
        });
        if report.duration_ms > 0 {
            state.playback.observe(PlaybackEventKind::Duration {
                duration_ms: report.duration_ms,
            });
        }
        let lifecycle = if seeking {
            crate::playback::contract::PlaybackLifecycle::Seeking
        } else if report.paused {
            crate::playback::contract::PlaybackLifecycle::Paused
        } else {
            crate::playback::contract::PlaybackLifecycle::Playing
        };
        state
            .playback
            .observe(PlaybackEventKind::Lifecycle { state: lifecycle });
    }

    /// Begin accepting companion connections. The port is ephemeral and loopback
    /// only; the endpoint file that advertises it is written by the caller, which
    /// is the only place that knows the application data directory.
    pub fn companion_start(&self) -> Result<u16, String> {
        let mut state = self.lock();
        if state.shutting_down {
            return Err("Movie Party is closing.".into());
        }
        if state.companion.listening {
            return Ok(state.companion.port);
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|_| "Could not open the companion listener".to_string())?;
        let port = listener
            .local_addr()
            .map_err(|_| "Could not read the companion port".to_string())?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|_| "Could not configure the companion listener".to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let runtime = self.clone();
        let task = std::thread::spawn(move || {
            let mut last_expiry = Instant::now();
            while !quit.load(Ordering::Acquire) {
                if last_expiry.elapsed() >= Duration::from_millis(250) {
                    Self::expire_companion_commands(&mut runtime.lock());
                    last_expiry = Instant::now();
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        runtime.serve_companion_connection(stream);
                        if quit.load(Ordering::Acquire) {
                            break;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                    Err(_) => break,
                }
            }
            if !quit.load(Ordering::Acquire) {
                let endpoint = {
                    let mut live = runtime.lock();
                    if !live
                        .companion
                        .stop
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &quit))
                    {
                        return;
                    }
                    live.companion.listening = false;
                    live.companion.port = 0;
                    live.companion.secret = None;
                    live.companion.sequence = None;
                    live.companion.pairing = None;
                    live.companion.browser = None;
                    Self::clear_companion_selection(&mut live);
                    settle_outstanding(
                        &mut live,
                        crate::playback::contract::CommandOutcome::Cancelled,
                    );
                    live.companion.endpoint.take()
                };
                if let Some(endpoint) = endpoint {
                    companion::host::remove_owned_endpoint(&endpoint, port);
                }
            }
        });
        state.companion.stop = Some(stop);
        state.companion.task = Some(task);
        state.companion.listening = true;
        state.companion.port = port;
        state.companion.secret = None;
        state.companion.sequence = None;
        state.companion.pairing = Some(companion::generate_pairing());
        state.companion.pairing_issued = Some(Instant::now());
        state.companion.attempts = 0;
        state.companion.last_error = None;
        Ok(port)
    }

    /// Publish exactly the new listener's endpoint or retire that listener.
    /// File I/O happens outside global room state; a dedicated endpoint lock
    /// serializes the app's start/stop and cleanup ownership.
    pub fn companion_start_at(&self, path: &std::path::Path) -> Result<u16, String> {
        let _transaction = ENDPOINT_TRANSACTION
            .lock()
            .map_err(|_| "Companion endpoint is busy.")?;
        let already = {
            let state = self.lock();
            if state
                .companion
                .endpoint
                .as_deref()
                .is_some_and(|owned| owned != path)
            {
                return Err("The current companion owns a different endpoint.".into());
            }
            state.companion.listening
        };
        let port = self.companion_start()?;
        if already {
            // Don't write over an endpoint replaced since the live listener was
            // published. A missing endpoint can be safely republished.
            match companion::host::read_endpoint_text(path) {
                Ok(text)
                    if companion::host::parse_endpoint(&text).is_ok_and(|e| e.port == port) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                _ => {
                    return Err(
                        "The live companion endpoint changed; it was not overwritten.".into(),
                    )
                }
            }
        }
        if let Err(error) = companion::host::publish_endpoint(path, port) {
            if !already {
                self.companion_stop_owned();
                companion::host::remove_owned_endpoint(path, port);
            }
            return Err(error);
        }
        let mut state = self.lock();
        if !state.companion.listening || state.companion.port != port || state.shutting_down {
            drop(state);
            if !already {
                self.companion_stop_owned();
            }
            companion::host::remove_owned_endpoint(path, port);
            return Err("The companion listener stopped before endpoint publication.".into());
        }
        state.companion.endpoint = Some(path.to_owned());
        Ok(port)
    }

    fn clear_companion_selection(state: &mut AppRuntimeState) {
        state.companion.last_report_at = None;
        state.companion.media_identity = None;
        state.companion.last_report = None;
        state.companion.last_command_error = None;
        if state.provider_companion_route.is_some()
            || state
                .provider_chooser
                .tabs
                .iter()
                .any(|tab| tab.target_id.starts_with("companion:"))
        {
            if state.credentials.is_some() && state.provider_chooser.content_ready {
                Self::invalidate_provider_content(state);
            }
            state.provider_chooser.reconcile(Vec::new());
            state.local_participant.media_ready = false;
            state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
        }
    }

    pub fn companion_stop(&self) {
        let _transaction = ENDPOINT_TRANSACTION
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.companion_stop_owned();
    }

    fn companion_stop_owned(&self) {
        let (task, endpoint, port) = {
            let mut state = self.lock();
            let port = state.companion.port;
            let endpoint = state.companion.endpoint.take();
            state.companion.listening = false;
            state.companion.port = 0;
            state.companion.pairing = None;
            state.companion.secret = None;
            state.companion.sequence = None;
            state.companion.browser = None;
            Self::clear_companion_selection(&mut state);
            state.companion.pairing_generation = state.companion.pairing_generation.wrapping_add(1);
            settle_outstanding(
                &mut state,
                crate::playback::contract::CommandOutcome::Cancelled,
            );
            if let Some(stop) = state.companion.stop.take() {
                stop.store(true, Ordering::Release);
            }
            (state.companion.task.take(), endpoint, port)
        };
        if let Some(task) = task {
            let _ = task.join();
        }
        if let Some(endpoint) = endpoint {
            companion::host::remove_owned_endpoint(&endpoint, port);
        }
    }

    pub fn companion_new_code(&self) -> Result<String, String> {
        let mut state = self.lock();
        if !state.companion.listening {
            return Err("Turn the companion on first.".into());
        }
        let pairing = companion::generate_pairing();
        let code = pairing.code.clone();
        state.companion.pairing = Some(pairing);
        state.companion.pairing_issued = Some(Instant::now());
        state.companion.browser = None;
        Self::clear_companion_selection(&mut state);
        state.companion.pairing_generation = state.companion.pairing_generation.wrapping_add(1);
        settle_outstanding(
            &mut state,
            crate::playback::contract::CommandOutcome::Cancelled,
        );
        state.companion.attempts = 0;
        state.companion.last_error = None;
        state.companion.secret = None;
        state.companion.sequence = None;
        Ok(code)
    }

    /// Unlink the browser. The pairing key is dropped, so a stale extension left
    /// installed cannot keep reporting tabs after the user stops.
    fn unlink_companion_state(state: &mut AppRuntimeState) {
        state.companion.secret = None;
        state.companion.sequence = None;
        state.companion.browser = None;
        Self::clear_companion_selection(state);
        state.companion.pairing_generation = state.companion.pairing_generation.wrapping_add(1);
        state.companion.pairing = Some(companion::generate_pairing());
        state.companion.pairing_issued = Some(Instant::now());
        state.companion.attempts = 0;
        settle_outstanding(state, crate::playback::contract::CommandOutcome::Cancelled);
    }

    pub fn companion_unlink(&self) -> CompanionStatus {
        Self::unlink_companion_state(&mut self.lock());
        self.companion_status()
    }

    /// Where the native host manifest must go for this OS. Writing it is always an
    /// explicit user action — Movie Party never installs anything into a browser by
    /// itself.
    pub fn companion_host_manifest(extension_id: &str) -> Result<(String, String), String> {
        let json = Self::companion_host_payload(extension_id)?;
        let directory = companion_host_directories()?
            .into_iter()
            .next()
            .ok_or("No supported browser directory".to_string())?;
        Ok((
            directory
                .join(format!("{HOST_FILE_NAME}.json"))
                .display()
                .to_string(),
            json,
        ))
    }

    fn companion_host_payload(extension_id: &str) -> Result<String, String> {
        // The manifest names this executable: `main` switches it into
        // native-messaging mode for a browser launch (`companion::stdio`), so
        // there is no second binary to bundle or keep in step.
        let executable = std::env::current_exe()
            .map_err(|_| "Could not locate the Movie Party application".to_string())?;
        companion::host::host_manifest(&executable.to_string_lossy(), extension_id)
            .map_err(|error| error.guidance().to_string())
    }

    #[cfg(test)]
    fn companion_host_payload_at(
        executable: &std::path::Path,
        extension_id: &str,
    ) -> Result<String, String> {
        companion::host::host_manifest(&executable.to_string_lossy(), extension_id)
            .map_err(|error| error.guidance().to_string())
    }

    /// Write the host manifest after the user pasted their own extension id and
    /// clicked Install. Both are deliberate, so this is an opt-in installation and
    /// not a silent one; it registers one origin, and nothing else.
    /// Register exactly one chosen browser for this explicitly entered extension id.
    pub fn companion_install_chosen_host(
        choice: super::browser_preferences::BrowserChoice,
        extension_id: &str,
    ) -> Result<String, String> {
        use super::browser_preferences::BrowserChoice;
        let index = match choice {
            BrowserChoice::Chrome => 0,
            BrowserChoice::Edge => 1,
            _ => return Err("Native host registration applies to Chrome or Edge only.".into()),
        };
        let manifest = companion_host_directories()?
            .get(index)
            .ok_or("Could not find the chosen browser folder.")?
            .join(format!("{HOST_FILE_NAME}.json"));
        let json = Self::companion_host_payload(extension_id)?;
        change_selected_host(index, &manifest, Some(&json))?;
        Ok(manifest.display().to_string())
    }

    /// Removes only the selected browser's local bridge registration. The
    /// extension stays installed; its same-browser live pairing is retired
    /// only after successful verified registration removal.
    pub fn companion_remove_host(
        &self,
        choice: super::browser_preferences::BrowserChoice,
    ) -> Result<(), String> {
        use super::browser_preferences::BrowserChoice;
        let index = match choice {
            BrowserChoice::Chrome => 0,
            BrowserChoice::Edge => 1,
            _ => return Err("Native host registration applies to Chrome or Edge only.".into()),
        };
        let manifest = companion_host_directories()?
            .get(index)
            .ok_or("Could not find the chosen browser folder.")?
            .join(format!("{HOST_FILE_NAME}.json"));
        change_selected_host(index, &manifest, None)?;
        let mut state = self.lock();
        if BrowserChoice::from_paired_browser(state.companion.browser.as_deref()) == Some(choice) {
            Self::unlink_companion_state(&mut state);
        }
        Ok(())
    }

    fn serve_companion_connection(&self, mut stream: TcpStream) {
        // BSD/macOS accept() hands back a socket that inherits the listener's
        // non-blocking flag, so the read below would fail with WouldBlock and the
        // extension would get a closed socket instead of its handshake reply.
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(10)));
        let mut header = [0u8; 4];
        if stream.read_exact(&mut header).is_err() {
            return;
        }
        let length = u32::from_le_bytes(header) as usize;
        if length == 0 || length > MAX_FRAME_BYTES {
            let _ = write_companion(&mut stream, &refuse("", CompanionErrorCode::FrameTooLarge));
            return;
        }
        let mut body = vec![0u8; length];
        if stream.read_exact(&mut body).is_err() {
            return;
        }
        let reply = self.handle_companion_frame(&body);
        let _ = write_companion(&mut stream, &reply);
    }

    /// Every companion decision lives here, away from sockets, so the tests below
    /// exercise the same code the listener does.
    pub fn handle_companion_frame(&self, bytes: &[u8]) -> Vec<u8> {
        let Ok(value) = companion::decode_frame(bytes) else {
            return refuse("", CompanionErrorCode::MalformedFrame);
        };
        let Some(kind) = value
            .get("kind")
            .and_then(|value| value.as_str())
            .map(str::to_string)
        else {
            return refuse("", CompanionErrorCode::MalformedFrame);
        };
        // The handshake is the one message with no capability of its own: it is
        // what establishes the key every later message is signed with, so it must
        // be allowed through the kind gate rather than refused by it.
        if kind != "handshake" && companion::host::capability_for(&kind).is_none() {
            return refuse(&kind, CompanionErrorCode::MalformedFrame);
        }
        let Ok(request) = serde_json::from_value::<CompanionRequest>(value) else {
            return refuse(&kind, CompanionErrorCode::MalformedFrame);
        };
        if kind == "handshake" {
            return self.companion_handshake(&request);
        }
        self.companion_command(&request, &kind, bytes.len())
    }

    fn companion_handshake(&self, request: &CompanionRequest) -> Vec<u8> {
        let (expected, secret_offered) = {
            let mut state = self.lock();
            if !state.companion.listening {
                return refuse("handshake", CompanionErrorCode::ExtensionMissing);
            }
            // Saturating on purpose: a local process can send this frame as
            // often as it likes, and a plain `+= 1` on a u8 panics after 255 in
            // a debug build — inside the only thread serving the companion.
            state.companion.attempts = state.companion.attempts.saturating_add(1);
            if state.companion.attempts > companion::MAX_PAIRING_ATTEMPTS {
                state.companion.last_error = Some(CompanionErrorCode::PairingFailed);
                state.companion.pairing = None;
                return refuse("handshake", CompanionErrorCode::PairingFailed);
            }
            if !state
                .companion
                .pairing_issued
                .is_some_and(|time| time.elapsed() <= PAIRING_TTL)
            {
                state.companion.pairing = None;
                return refuse("handshake", CompanionErrorCode::PairingFailed);
            }
            let Some(pairing) = state.companion.pairing.clone() else {
                return refuse("handshake", CompanionErrorCode::NotPaired);
            };
            (pairing.code, pairing.secret)
        };
        if let Err(error) = companion::host::authorize_handshake(request, &expected, 512) {
            self.lock().companion.last_error = Some(error);
            return refuse("handshake", error);
        }
        let mut state = self.lock();
        if state
            .companion
            .pairing
            .as_ref()
            .is_none_or(|pairing| pairing.code != expected)
        {
            return refuse("handshake", CompanionErrorCode::NotPaired);
        }
        state.companion.pairing = None;
        state.companion.pairing_issued = None;
        state.companion.pairing_generation = state.companion.pairing_generation.wrapping_add(1);
        settle_outstanding(
            &mut state,
            crate::playback::contract::CommandOutcome::Cancelled,
        );
        Self::clear_companion_selection(&mut state);
        state.companion.secret = Some(secret_offered);
        state.companion.sequence = Some(request.sequence);
        state.companion.attempts = 0;
        state.companion.last_error = None;
        state.companion.browser = Some(sanitized_browser(request.browser.as_deref()));
        // The key is returned here by design, not by accident: the extension is
        // the side that signs every later command, so it has to hold the key.
        // `chrome.storage.local` keeps it across service-worker restarts, and
        // the native bridge relays this frame on the way. See the trust-model
        // note in `crate::companion`.
        let reply = serde_json::json!({
            "kind": "handshake",
            "ok": true,
            "secret": URL_SAFE_NO_PAD.encode(secret_offered),
            "capabilities": GRANTED_CAPABILITIES
                .iter()
                .map(|capability| capability.as_str())
                .collect::<Vec<_>>(),
            "refused": Self::companion_refused(),
        });
        serde_json::to_vec(&reply)
            .unwrap_or_else(|_| refuse("handshake", CompanionErrorCode::MalformedFrame))
    }

    fn companion_command(&self, request: &CompanionRequest, kind: &str, raw_len: usize) -> Vec<u8> {
        use crate::providers::{
            content::{parse_content, provider_page, ContentTab},
            selection::ContentEvidence,
        };
        let mut state = self.lock();
        let authorised = match state
            .companion
            .secret
            .as_ref()
            .ok_or(CompanionErrorCode::NotPaired)
            .and_then(|secret| {
                companion::host::authorize_command(
                    request,
                    secret,
                    state.companion.sequence,
                    &GRANTED_CAPABILITIES,
                    raw_len,
                )
            }) {
            Ok(value) => value,
            Err(error) => {
                state.companion.last_error = Some(error);
                return refuse(kind, error);
            }
        };
        state.companion.sequence = Some(request.sequence);
        Self::expire_companion_commands(&mut state);
        let paired = super::browser_preferences::BrowserChoice::from_paired_browser(
            state.companion.browser.as_deref(),
        );
        let explicit_route = state.provider_companion_route;
        let generic_companion = state.provider.mode == "GENERIC_LINK"
            && state.chrome_session.is_none()
            && explicit_route.is_none();
        if !generic_companion && (explicit_route.is_none() || paired != explicit_route) {
            state.companion.last_error = Some(CompanionErrorCode::PermissionDenied);
            return refuse(kind, CompanionErrorCode::PermissionDenied);
        }
        if authorised == Capability::ControlPlayback {
            // The extension can never originate a room command.
            return refuse(kind, CompanionErrorCode::CapabilityDisabled);
        }
        let Some(tab_id) = request.tab_id.filter(|id| *id > 0) else {
            return refuse(kind, CompanionErrorCode::MalformedFrame);
        };
        let Some(document_id) = request.document_id.as_deref().filter(|id| {
            (8..=96).contains(&id.len())
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        }) else {
            return refuse(kind, CompanionErrorCode::TabChanged);
        };
        let media_epoch = request.media_epoch.as_deref().filter(|id| {
            (8..=96).contains(&id.len())
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
        if request.media_epoch.is_some() && media_epoch.is_none() {
            return refuse(kind, CompanionErrorCode::MalformedFrame);
        }
        let media_identity =
            media_epoch.map(|epoch| (tab_id, document_id.to_owned(), epoch.to_owned()));
        let media_changed = state.companion.media_identity.is_some()
            && state.companion.media_identity != media_identity;
        let target_id = format!("companion:{tab_id}");
        let previous = state
            .provider_chooser
            .tabs
            .iter()
            .find(|tab| tab.target_id == target_id && tab.document_id == document_id)
            .cloned();
        if authorised == Capability::ReportPlayback && previous.is_none() {
            return refuse(kind, CompanionErrorCode::TabChanged);
        }
        let identity = if let Some(url) = request.url.as_deref() {
            match state.provider.provider_id.as_deref() {
                Some(provider) => match parse_content(provider, url) {
                    Ok(identity) => identity,
                    Err(_) if provider_page(provider, url) => {
                        if state.credentials.is_some() && state.provider_chooser.content_ready {
                            Self::invalidate_provider_content(&mut state);
                        }
                        state.provider_chooser.reconcile(Vec::new());
                        Self::expire_companion_commands(&mut state);
                        return refuse(kind, CompanionErrorCode::TabChanged);
                    }
                    Err(_) => return refuse(kind, CompanionErrorCode::OriginNotAllowed),
                },
                None if state.provider.mode == "GENERIC_LINK" => match generic_identity(url) {
                    Some(identity) => identity,
                    None => return refuse(kind, CompanionErrorCode::OriginNotAllowed),
                },
                None => return refuse(kind, CompanionErrorCode::NotPaired),
            }
        } else if let Some(identity) = previous.as_ref().and_then(|tab| tab.identity.clone()) {
            identity
        } else {
            return refuse(kind, CompanionErrorCode::MalformedFrame);
        };
        let report = CompanionReport {
            position_ms: request.position_ms.unwrap_or(0),
            duration_ms: request.duration_ms.unwrap_or(0),
            buffer_ms: request.buffer_ms.unwrap_or(0),
            ready_state: request.ready_state.unwrap_or(0),
            paused: request.paused.unwrap_or(true),
            fullscreen: request.fullscreen.unwrap_or(false),
            picture_in_picture: request.picture_in_picture.unwrap_or(false),
            media_count: request.media_count.unwrap_or(0),
            title: request.title.clone(),
        };
        let observation =
            request
                .position_ms
                .map(|position_ms| crate::providers::playback::Observation {
                    position_ms,
                    duration_ms: report.duration_ms,
                    buffer_ms: report.buffer_ms,
                    ready_state: report.ready_state,
                    paused: report.paused,
                    ended: request.ended.unwrap_or(false),
                    seeking: request.seeking.unwrap_or(false),
                });
        let player_name = request
            .title
            .as_ref()
            .map(|title| title.trim())
            .filter(|title| {
                !title.is_empty() && title.len() <= 1200 && !title.contains(char::is_control)
            })
            .map(str::to_owned);
        let byte_title = previous
            .as_ref()
            .filter(|tab| {
                tab.identity.as_ref() == Some(&identity)
                    && (tab.player.is_some() || player_name.is_none())
            })
            .map(|tab| tab.title.clone())
            .or_else(|| player_name.clone())
            .unwrap_or_else(|| identity.content_id.clone());
        let same_content = previous
            .as_ref()
            .is_some_and(|tab| tab.identity.as_ref() == Some(&identity));
        let paused_or_refused = request.ended == Some(true)
            || report.media_count != 1
            || !request
                .ready_state
                .is_some_and(|level| (2..=4).contains(&level))
            || report.duration_ms == 0
            || report.position_ms > report.duration_ms;
        let mut evidence = None;
        let mut playback_ready = false;
        if media_identity.is_some()
            && observation.is_some()
            && authorised != Capability::IdentifyTab
            && !paused_or_refused
        {
            if let Some(title) = player_name.clone().or_else(|| {
                previous
                    .as_ref()
                    .and_then(|tab| tab.evidence.as_ref().map(|e| e.title.clone()))
            }) {
                let candidate = ContentEvidence {
                    title,
                    duration_ms: report.duration_ms,
                    player_content_id: None,
                };
                if candidate.valid_for(&identity.provider_id, &identity.content_id)
                    && report.ready_state >= 2
                {
                    playback_ready = true;
                    evidence = Some(candidate);
                }
            }
        } else if media_identity.is_some()
            && !media_changed
            && same_content
            && request.position_ms.is_none()
            && request.media_count.is_none()
        {
            evidence = previous.as_ref().and_then(|tab| tab.evidence.clone());
            playback_ready = previous.as_ref().is_some_and(|tab| tab.playback_ready);
        }
        let previous_evidence = state
            .provider_chooser
            .selected
            .as_ref()
            .filter(|tab| tab.target_id == target_id && tab.document_id == document_id)
            .and_then(|tab| tab.evidence.clone());
        let content_changed = media_changed
            || !same_content && previous.is_some()
            || previous_evidence.as_ref().is_some_and(|older| {
                // A short replacement video or an ambiguous observation is not
                // permission to control it. Do not seek past it; clear the old
                // selection and wait for the intended title to be confirmed.
                request.media_count.is_some_and(|count| count != 1)
                    || evidence.as_ref().is_some_and(|current| {
                        !older.matches(current, &identity.provider_id, &identity.content_id)
                    })
            });
        if content_changed {
            state.companion.last_report = None;
            if state.credentials.is_some() && state.provider_chooser.content_ready {
                Self::invalidate_provider_content(&mut state);
            }
            state.provider_chooser.reconcile(Vec::new());
            settle_outstanding(
                &mut state,
                crate::playback::contract::CommandOutcome::Cancelled,
            );
        }
        let mut tab = ContentTab {
            player: observation.or_else(|| {
                same_content
                    .then(|| previous.as_ref().and_then(|tab| tab.player.clone()))
                    .flatten()
            }),
            selection_key: String::new(),
            target_id,
            title: byte_title.clone(),
            identity: Some(identity),
            thumbnail_url: None,
            document_id: document_id.into(),
            media_epoch: media_epoch.map(str::to_owned),
            focused: true,
            visible: true,
            playback_ready,
            evidence,
            issue: if request.position_ms.is_some() && media_epoch.is_none() {
                Some("The current player cannot be verified. Update the extension or use the explicit manual mode.".into())
            } else {
                None
            },
        };
        tab.selection_key = tab.selection_key();
        state.companion.last_report_at = Some(Instant::now());
        state.companion.media_identity = media_identity;
        state.provider_chooser.reconcile(vec![tab]);
        Self::expire_companion_commands(&mut state);
        // Only the exact delivered document may acknowledge this command.
        Self::settle_companion_command(&mut state, tab_id, document_id, request);
        state.companion.last_error = None;
        if request.position_ms.is_some() {
            state.companion.last_report = Some(report.clone());
            if state.provider_chooser.content_ready {
                Self::publish_companion_observation(
                    &mut state,
                    &report,
                    request.seeking.unwrap_or(false),
                );
            }
        }
        let mut body = serde_json::json!({
            "kind": kind,
            "ok": true,
            "contentReady": state.provider_chooser.content_ready,
            "title": byte_title,
        });
        // Discovery and popup metadata reads must never consume delivery.
        if authorised == Capability::ReportPlayback
            && state.companion.media_identity.is_some()
            && report.media_count == 1
            && request.position_ms.is_some()
            && (2..=4).contains(&report.ready_state)
            && report.duration_ms > 0
            && report.position_ms <= report.duration_ms
            && request.ended != Some(true)
            && (state.credentials.is_none() || state.provider_chooser.content_ready)
        {
            if let Some(command) = Self::take_companion_command(&mut state, tab_id, document_id) {
                if let Ok(value) = serde_json::to_value(command) {
                    body["command"] = value;
                }
            }
        }
        serde_json::to_vec(&body)
            .unwrap_or_else(|_| refuse(kind, CompanionErrorCode::MalformedFrame))
    }
}

/// A generic page's identity: its own URL, with no provider to parse it against.
fn generic_identity(input: &str) -> Option<crate::providers::content::ContentIdentity> {
    let url = url::Url::parse(input.trim()).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?.to_string();
    let mut content_id = format!("{host}{}", url.path());
    if let Some(query) = url.query() {
        content_id.push('?');
        content_id.push_str(query);
    }
    Some(crate::providers::content::ContentIdentity {
        provider_id: "generic".to_string(),
        content_id,
        allowed_url: url.to_string(),
        playlist_id: None,
        episode_id: None,
    })
}

const HOST_FILE_NAME: &str = "desktop.movieparty.companion";

fn refused_capabilities() -> Vec<RefusedCapability> {
    [Capability::RequestNavigation]
        .iter()
        .map(|capability| RefusedCapability {
            capability: capability.as_str().to_string(),
            reason: capability.reason_when_disabled().to_string(),
        })
        .collect()
}

/// Every browser directory the host manifest has to exist in. The companion is
/// documented for Chrome and Edge, so installing for only one of them would be a
/// silent half-support.
fn companion_host_directories() -> Result<Vec<std::path::PathBuf>, String> {
    #[cfg(target_os = "macos")]
    let home: Option<std::path::PathBuf> = std::env::var_os("HOME").map(std::path::PathBuf::from);
    #[cfg(target_os = "windows")]
    let home: Option<std::path::PathBuf> =
        std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let home: Option<std::path::PathBuf> = None;

    let base = home.ok_or("Could not find the browser profile directory".to_string())?;
    #[cfg(target_os = "macos")]
    let vendors = ["Google/Chrome", "Microsoft Edge"];
    #[cfg(target_os = "windows")]
    let vendors = [r"Google\Chrome", r"Microsoft\Edge"];
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = base;
        return Err(
            "The companion is only supported in Chrome and Edge on Windows and macOS".into(),
        );
    }
    #[cfg(target_os = "macos")]
    let base = base.join("Library/Application Support");
    Ok(vendors
        .iter()
        .map(|vendor| base.join(vendor).join("NativeMessagingHosts"))
        .collect())
}

fn change_selected_host(
    index: usize,
    manifest: &std::path::Path,
    json: Option<&str>,
) -> Result<(), String> {
    use crate::companion::registration;
    #[cfg(windows)]
    {
        let vendor = ["Google\\Chrome", "Microsoft\\Edge"]
            .get(index)
            .ok_or("Unknown browser registration.")?;
        registration::change(manifest, json, &registration::WindowsRegistry::new(vendor))
    }
    #[cfg(not(windows))]
    {
        let _ = index;
        registration::change(manifest, json, &registration::FileOnly)
    }
}

fn write_companion(stream: &mut TcpStream, body: &[u8]) -> std::io::Result<()> {
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    stream.write_all(&out)?;
    stream.flush()
}

/// The browser name shown in Settings. Only the three browsers this build
/// knows are echoed; anything else — including a client string an attacker
/// made up to look privileged — becomes "unknown", and nothing authorizes on
/// it. Kept short so a status row can never be pushed out of shape.
fn sanitized_browser(report: Option<&str>) -> String {
    const KNOWN: [(&str, &str); 3] = [("chrome", "Chrome"), ("edge", "Edge"), ("safari", "Safari")];
    match report.map(str::trim) {
        Some(value) if value.len() <= 16 => KNOWN
            .iter()
            .find(|(name, _)| value.eq_ignore_ascii_case(name))
            .map(|(_, label)| label.to_string())
            .unwrap_or_else(|| "unknown".to_string()),
        _ => "unknown".to_string(),
    }
}

fn refuse(kind: &str, error: CompanionErrorCode) -> Vec<u8> {
    // Naming the capability is what lets the extension switch off one control
    // and keep the rest, instead of guessing from an error string.
    serde_json::to_vec(&CompanionResponse::refused(
        kind,
        error,
        companion::host::capability_for(kind),
    ))
    .unwrap_or_else(|_| br#"{"kind":"","ok":false}"#.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_runtime::AppRuntime;

    /// A runtime with the companion switched on and a provider already chosen.
    fn companion_ready(provider: &str) -> (AppRuntime, String) {
        let runtime = AppRuntime::new();
        let port = runtime.companion_start().expect("listener");
        assert!(port > 0);
        {
            let mut state = runtime.lock();
            state.provider.provider_id = Some(provider.into());
            state.provider_companion_route = Some(browser_preferences::BrowserChoice::Chrome);
        }
        let code = runtime
            .lock()
            .companion
            .pairing
            .clone()
            .expect("pairing")
            .code
            .clone();
        (runtime, code)
    }

    fn paired(runtime: &AppRuntime, code: &str) -> ([u8; 32], u64) {
        paired_as(runtime, code, Some("chrome"))
    }

    /// Pair as a specific browser would, optionally naming it. The handshake is
    /// the only frame that carries `browser`, so it is the only one that can
    /// change what Settings displays.
    fn paired_as(runtime: &AppRuntime, code: &str, browser: Option<&str>) -> ([u8; 32], u64) {
        let mut hello = serde_json::json!({
            "kind": "handshake",
            "sequence": 1,
            "version": PROTOCOL_VERSION,
            "code": code,
        });
        if let Some(name) = browser {
            hello["browser"] = serde_json::Value::String(name.to_string());
        }
        let reply = runtime.handle_companion_frame(&serde_json::to_vec(&hello).unwrap());
        let value: serde_json::Value = serde_json::from_slice(&reply).unwrap();
        assert_eq!(value["ok"], serde_json::Value::Bool(true), "{value}");
        let secret = URL_SAFE_NO_PAD
            .decode(value["secret"].as_str().expect("secret"))
            .expect("key bytes");
        let secret: [u8; 32] = secret.try_into().expect("32-byte key");
        (secret, 1)
    }

    fn command(
        runtime: &AppRuntime,
        secret: &[u8; 32],
        sequence: u64,
        kind: &str,
        fields: serde_json::Value,
    ) -> serde_json::Value {
        let mut message = serde_json::json!({
            "kind": kind,
            "sequence": sequence,
            "version": PROTOCOL_VERSION,
            "token": "",
        });
        if let Some(map) = fields.as_object() {
            for (key, value) in map {
                message[key] = value.clone();
            }
        }
        if message.get("tabId").is_some() && message.get("documentId").is_none() {
            message["documentId"] = serde_json::Value::String("fixture-document-1".into());
        }
        if message.get("tabId").is_some() && message.get("mediaEpoch").is_none() {
            message["mediaEpoch"] = serde_json::Value::String("fixture-media-epoch-1".into());
        }
        if message.get("positionMs").is_some() && message.get("mediaCount").is_none() {
            message["mediaCount"] = 1.into();
        }
        // Signal an explicit legacy client with null and serialize *without* the field.
        if message
            .get("mediaEpoch")
            .is_some_and(serde_json::Value::is_null)
        {
            message.as_object_mut().unwrap().remove("mediaEpoch");
        }
        // Sign exactly what is about to be sent, the way the extension does —
        // sequence, kind *and* payload.
        let parsed: CompanionRequest =
            serde_json::from_value(message.clone()).expect("a well-formed request");
        message["token"] = serde_json::Value::String(companion::host::token_for(
            secret,
            sequence,
            kind,
            &companion::host::canonical_payload(&parsed),
        ));
        let reply = runtime.handle_companion_frame(&serde_json::to_vec(&message).unwrap());
        serde_json::from_slice(&reply).expect("a json reply")
    }

    #[test]
    fn m41h_endpoint_refusal_rolls_back_new_listener_and_preserves_live_owner() {
        let runtime = AppRuntime::new_without_emitter();
        let root = std::env::temp_dir().join(format!("m41h-endpoint-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("companion-endpoint.json");
        // A synthetic incompatible directory at the endpoint is a deterministic
        // actual filesystem refusal, not an OS permission simulation.
        std::fs::create_dir(&path).unwrap();
        assert!(runtime.companion_start_at(&path).is_err());
        assert!(!runtime.companion_status().listening);
        assert_eq!(runtime.companion_status().port, 0);
        assert!(path.is_dir());
        assert!(runtime.lock().companion.task.is_none());
        std::fs::remove_dir(&path).unwrap();
        let port = runtime.companion_start_at(&path).unwrap();
        assert_eq!(
            companion::host::parse_endpoint(&companion::host::read_endpoint_text(&path).unwrap())
                .unwrap()
                .port,
            port
        );
        assert_eq!(runtime.companion_start_at(&path).unwrap(), port);
        let replacement = root.join("other-endpoint.json");
        assert!(runtime.companion_start_at(&replacement).is_err());
        assert!(!replacement.exists());
        // An actual substitute file must not be overwritten by retry or unlink.
        let foreign = br#"{"port":1,"protocol":4}"#;
        std::fs::write(&path, foreign).unwrap();
        assert!(runtime.companion_start_at(&path).is_err());
        assert!(runtime.companion_status().listening);
        assert_eq!(runtime.companion_status().port, port);
        runtime.companion_stop();
        assert!(!runtime.companion_status().listening);
        assert_eq!(std::fs::read(&path).unwrap(), foreign);
        // Explicit later start may replace the stale valid endpoint, and removes
        // only that owned exact file at shutdown.
        let next = runtime.companion_start_at(&path).unwrap();
        assert_eq!(
            companion::host::parse_endpoint(&companion::host::read_endpoint_text(&path).unwrap())
                .unwrap()
                .port,
            next
        );
        runtime.companion_stop();
        assert!(!path.exists());
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn the_companion_is_off_until_started_and_leaves_nothing_behind() {
        let runtime = AppRuntime::new();
        let before = runtime.companion_status();
        assert!(!before.listening);
        assert!(!before.paired);
        assert_eq!(before.port, 0);
        // Even a frame that cannot be understood answers in words, not silence.
        let reply = serde_json::from_slice::<serde_json::Value>(
            &runtime.handle_companion_frame(b"{not json"),
        )
        .unwrap();
        assert_eq!(reply["ok"], serde_json::Value::Bool(false));
        assert!(
            reply["guidance"]
                .as_str()
                .unwrap()
                .split_whitespace()
                .count()
                > 3
        );

        let (runtime, _) = companion_ready("netflix");
        assert!(runtime.companion_status().listening);
        // The granted set is a promise, so it names exactly what the extension
        // implements: reading the tab and now operating its player. Navigation
        // stays refused, and is listed with its reason.
        let status = runtime.companion_status();
        assert_eq!(
            status.granted,
            vec![
                "identify_tab".to_string(),
                "report_content".to_string(),
                "report_playback".to_string(),
                "control_playback".to_string()
            ]
        );
        assert_eq!(status.refused.len(), 1);
        runtime.companion_stop();
        let after = runtime.companion_status();
        assert!(!after.listening);
        assert!(!after.paired);
        assert!(after.pairing_code.is_none());
    }

    #[test]
    fn only_the_right_code_exchanges_for_a_session_key() {
        let (runtime, code) = companion_ready("netflix");
        let hello = |code: Option<&str>, sequence: u64| {
            let mut message = serde_json::json!({"kind": "handshake", "sequence": sequence, "version": PROTOCOL_VERSION});
            if let Some(code) = code {
                message["code"] = serde_json::Value::String(code.into());
            }
            runtime.handle_companion_frame(&serde_json::to_vec(&message).unwrap())
        };
        let parse = |bytes: Vec<u8>| serde_json::from_slice::<serde_json::Value>(&bytes).unwrap();

        assert_eq!(
            parse(hello(Some("WRONGCODE1"), 1))["error"],
            "PairingFailed".to_string()
        );
        assert_eq!(parse(hello(None, 2))["error"], "NotPaired".to_string());
        assert!(runtime.companion_status().pairing_code.is_some());
        let accepted = parse(hello(Some(&code), 3));
        assert_eq!(accepted["ok"], serde_json::Value::Bool(true));
        assert!(accepted["secret"].is_string());
    }

    #[test]
    fn a_guessed_code_is_cut_off_rather_than_offered_forever() {
        let (runtime, code) = companion_ready("netflix");
        let attempt = |sequence: u64| {
            let message = serde_json::json!({
                "kind": "handshake", "sequence": sequence, "version": PROTOCOL_VERSION, "code": "AAAA1111"
            });
            let bytes = runtime.handle_companion_frame(&serde_json::to_vec(&message).unwrap());
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["error"]
                .as_str()
                .unwrap_or("")
                .to_string()
        };
        for sequence in 1..=companion::MAX_PAIRING_ATTEMPTS as u64 {
            assert_eq!(attempt(sequence), "PairingFailed", "sequence {sequence}");
        }
        assert_eq!(
            attempt(companion::MAX_PAIRING_ATTEMPTS as u64 + 1),
            "PairingFailed"
        );
        // Even the real code no longer works once the budget is spent, and a new
        // code has to be issued by the user in the app.
        assert_eq!(attempt(99), "PairingFailed".to_string());
        // The guarantee is that the code is gone, so no further guess can land.
        assert!(runtime.companion_status().pairing_code.is_none());
        let renewed = runtime.companion_new_code().expect("a fresh code");
        assert_ne!(renewed, code);
        assert_eq!(renewed.len(), 8);
    }

    #[test]
    fn commands_need_a_paired_key_and_cannot_be_replayed() {
        let (runtime, code) = companion_ready("netflix");
        let unpaired = runtime.handle_companion_frame(
            &serde_json::to_vec(&serde_json::json!({
                "kind": "reportContent",
                "sequence": 1,
                "version": PROTOCOL_VERSION,
                "token": "not-a-real-token-but-long-enough",
                "url": "https://www.netflix.com/title/80181170",
            }))
            .unwrap(),
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&unpaired).unwrap()["error"],
            "NotPaired".to_string()
        );

        let (secret, sequence) = paired(&runtime, &code);
        let url = serde_json::json!({"url": "https://www.netflix.com/watch/80181170", "tabId": 12});
        assert!(command(
            &runtime,
            &secret,
            sequence + 1,
            "reportContent",
            url.clone()
        )["ok"]
            .as_bool()
            .unwrap());
        // The same sequence again is a replay, not a second look at the tab.
        assert_eq!(
            command(
                &runtime,
                &secret,
                sequence + 1,
                "reportContent",
                url.clone(),
            )["error"],
            "MalformedFrame".to_string()
        );
        // A token minted for one operation cannot be spent on another: the kind
        // is inside the signed challenge, so swapping operations is a signature
        // failure, not a permission lookup the attacker can race.
        let swapped = serde_json::json!({
            "kind": "identifyTab",
            "sequence": sequence + 2,
            "version": PROTOCOL_VERSION,
            "token": "",
            "url": "https://www.netflix.com/title/80181170",
        });
        let swapped_request: CompanionRequest =
            serde_json::from_value(swapped.clone()).expect("a request shape");
        let mut swapped = swapped;
        swapped["token"] = serde_json::Value::String(companion::host::token_for(
            &secret,
            sequence + 2,
            "reportContent",
            &companion::host::canonical_payload(&swapped_request),
        ));
        let reply = runtime.handle_companion_frame(&serde_json::to_vec(&swapped).unwrap());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&reply).unwrap()["error"],
            "NotPaired".to_string()
        );
    }

    #[test]
    fn a_reported_provider_tab_becomes_a_real_selection() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        let reply = command(
            &runtime,
            &secret,
            sequence + 1,
            "reportContent",
            serde_json::json!({
                "url": "https://www.netflix.com/watch/80181170?ep=70218421&t=256",
                "title": "A Real Series",
                "tabId": 12,
                "positionMs": 90_000,
                "durationMs": 1_800_000,
                "paused": false,
            }),
        );
        assert_eq!(reply["ok"], serde_json::Value::Bool(true));
        let state = runtime.lock();
        // A reported tab becomes a candidate, never an automatic choice: the host
        // still has to preview and confirm it, so nothing the browser shows can
        // start a party by itself.
        assert!(state.provider_chooser.selected.is_none());
        assert_eq!(
            state.provider_chooser.suggested_target_id.as_deref(),
            Some("companion:12")
        );
        let identity = state.provider_chooser.tabs[0]
            .identity
            .as_ref()
            .expect("identity");
        assert_eq!(identity.content_id, "80181170");
        assert_eq!(
            identity.allowed_url,
            "https://www.netflix.com/watch/80181170?ep=70218421"
        );
        assert_eq!(
            state.provider_chooser.tabs[0]
                .player
                .as_ref()
                .expect("observation")
                .position_ms,
            90_000
        );
        assert!(!state.provider_chooser.content_ready, "never confirmed");
    }

    #[test]
    fn off_allowlist_tabs_and_unsupported_providers_are_refused_nothing_stored() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        for (offset, url) in [
            "https://mail.google.com/inbox",
            "https://www.netflix.com.evil.test/title/1",
            "http://www.netflix.com/title/1",
            "file:///etc/passwd",
        ]
        .into_iter()
        .enumerate()
        {
            let reply = command(
                &runtime,
                &secret,
                sequence + 1 + offset as u64,
                "reportContent",
                serde_json::json!({ "url": url, "tabId": 12 }),
            );
            assert_eq!(
                reply["error"],
                "OriginNotAllowed".to_string(),
                "accepted {url}"
            );
            assert_eq!(runtime.lock().provider_chooser.tabs.len(), 0, "{url}");
            assert!(
                !serde_json::to_string(&reply).unwrap().contains(url),
                "echoed {url}"
            );
        }
        // A provider nobody chose must not be able to start a selection either.
        runtime.lock().provider.provider_id = None;
        let reply = command(
            &runtime,
            &secret,
            sequence + 5,
            "reportContent",
            serde_json::json!({ "url": "https://www.netflix.com/watch/80181170", "tabId": 12 }),
        );
        assert_eq!(reply["error"], "NotPaired".to_string());
    }

    #[test]
    fn only_the_desktop_coordinator_originates_control_and_navigation_remains_manual() {
        let (runtime, code) = companion_ready("youtube");
        let (secret, sequence) = paired(&runtime, &code);
        // Opening a URL in the user's own browser is a different consent than
        // operating the tab they already chose, so it keeps saying no.
        let reply = command(
            &runtime,
            &secret,
            sequence + 1,
            "requestNavigation",
            serde_json::json!({"url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ"}),
        );
        assert_eq!(reply["error"], "CapabilityDisabled".to_string());
        assert_eq!(reply["capability"], "request_navigation".to_string());
        assert!(reply["guidance"].as_str().unwrap().contains("switched off"));

        // The browser can apply an offered desktop command but never initiate one.
        let reply = command(
            &runtime,
            &secret,
            sequence + 2,
            "controlPlayback",
            serde_json::json!({"url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ"}),
        );
        assert_eq!(reply["error"], "CapabilityDisabled".to_string(), "{reply}");
    }

    #[test]
    fn frames_the_bridge_cannot_understand_are_discarded() {
        let (runtime, _) = companion_ready("netflix");
        for bytes in [
            b"".to_vec(),
            b"{not json".to_vec(),
            serde_json::to_vec(&serde_json::json!({"sequence": 1})).unwrap(),
            serde_json::to_vec(&serde_json::json!({"kind": "readCookies", "sequence": 1})).unwrap(),
            vec![0xff, 0xfe, 0x00],
        ] {
            let reply = runtime.handle_companion_frame(&bytes);
            let value = serde_json::from_slice::<serde_json::Value>(&reply).unwrap();
            assert_eq!(value["ok"], serde_json::Value::Bool(false), "{bytes:?}");
        }
    }

    #[test]
    fn the_listener_speaks_the_bridge_framing_over_real_loopback() {
        let (runtime, code) = companion_ready("netflix");
        let port = runtime.companion_status().port;
        let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream =
            std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_secs(2))
                .expect("loopback connect");
        let message = serde_json::to_vec(&serde_json::json!({
            "kind": "handshake",
            "sequence": 1,
            "version": PROTOCOL_VERSION,
            "code": code,
        }))
        .unwrap();
        let mut request = Vec::from((message.len() as u32).to_le_bytes());
        request.extend_from_slice(&message);
        stream.write_all(&request).expect("write");
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).expect("reply header");
        let length = u32::from_le_bytes(header) as usize;
        let mut body = vec![0u8; length];
        stream.read_exact(&mut body).expect("reply body");
        let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(reply["ok"], serde_json::Value::Bool(true));
        assert!(reply["capabilities"].is_array());
        assert!(!reply["refused"].as_array().unwrap().is_empty());

        runtime.companion_stop();
        // Stopping really stops: the runtime is off, and the port no longer
        // answers a handshake. A released port can be bound by another test's
        // listener the same instant, so "connected" alone proves nothing — a
        // successful reply for this code is what a stopped listener must not give.
        let status = runtime.companion_status();
        assert!(!status.listening);
        assert_eq!(status.port, 0);
        let mut probe = match std::net::TcpStream::connect_timeout(
            &address,
            std::time::Duration::from_millis(400),
        ) {
            Err(_) => return,
            Ok(probe) => probe,
        };
        let _ = probe.set_read_timeout(Some(std::time::Duration::from_millis(500)));
        let _ = probe.write_all(&request);
        let mut header = [0u8; 4];
        let answered = probe.read_exact(&mut header).is_ok() && {
            let length = u32::from_le_bytes(header) as usize;
            let mut body = vec![0u8; length];
            probe.read_exact(&mut body).is_ok()
                && serde_json::from_slice::<serde_json::Value>(&body)
                    .map(|reply| reply["ok"] == serde_json::Value::Bool(true))
                    .unwrap_or(false)
        };
        assert!(!answered, "a stopped companion still answered on {address}");
    }

    #[test]
    fn a_client_that_pauses_before_speaking_still_gets_its_handshake_reply() {
        let (runtime, code) = companion_ready("netflix");
        let port = runtime.companion_status().port;
        let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream =
            std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_secs(2))
                .expect("loopback connect");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .expect("read timeout");
        // The listener accepts before the extension's first bytes are written;
        // an inherited non-blocking socket would drop this connection unanswered.
        std::thread::sleep(std::time::Duration::from_millis(200));
        let message = serde_json::to_vec(&serde_json::json!({
            "kind": "handshake",
            "sequence": 1,
            "version": PROTOCOL_VERSION,
            "code": code,
        }))
        .unwrap();
        let mut request = Vec::from((message.len() as u32).to_le_bytes());
        request.extend_from_slice(&message);
        stream.write_all(&request).expect("write");
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).expect("reply header");
        let length = u32::from_le_bytes(header) as usize;
        let mut body = vec![0u8; length];
        stream.read_exact(&mut body).expect("reply body");
        let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(reply["ok"], serde_json::Value::Bool(true), "{reply}");
        runtime.companion_stop();
    }

    #[test]
    fn unlinking_stops_a_left_behind_extension_from_keep_reporting() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        assert!(runtime.companion_status().paired);
        let status = runtime.companion_unlink();
        assert!(!status.paired);
        let reply = command(
            &runtime,
            &secret,
            sequence + 1,
            "reportContent",
            serde_json::json!({"url": "https://www.netflix.com/title/80181170"}),
        );
        assert_eq!(reply["error"], "NotPaired".to_string());
        runtime.companion_stop();
    }

    #[test]
    fn the_host_is_registered_for_every_supported_browser_not_just_one() {
        let directories = companion_host_directories().expect("browser directories");
        assert!(
            directories.len() >= 2,
            "Chrome and Edge must both be covered"
        );
        let joined = directories
            .iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(joined.contains("NativeMessagingHosts"), "{joined}");
        assert!(joined.contains("Chrome"), "{joined}");
        assert!(joined.contains("Edge"), "{joined}");
    }

    #[test]
    fn the_host_manifest_never_trusts_more_than_one_extension_id() {
        let bridge = std::path::Path::new("/bundle/Contents/MacOS/movie-party-companion-host");
        let json =
            AppRuntime::companion_host_payload_at(bridge, &"k".repeat(32)).expect("manifest");
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["allowed_origins"].as_array().unwrap().len(), 1);
        assert_eq!(value["name"], "desktop.movieparty.companion".to_string());
        for bogus in ["", &"k".repeat(31), "*", "chrome-extension://x/"] {
            assert!(
                AppRuntime::companion_host_payload_at(bridge, bogus).is_err(),
                "accepted {bogus}"
            );
        }
    }

    /// The browser launches the manifest's `path` with the extension origin and
    /// nothing else, so that path has to be an executable that becomes the stdio
    /// bridge on that launch — this one, not a sibling binary a bundle may not
    /// have shipped.
    #[test]
    fn the_registered_host_is_this_executable() {
        let executable = std::env::current_exe().expect("current exe");
        let json = AppRuntime::companion_host_payload(&"k".repeat(32)).expect("manifest payload");
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["path"], executable.to_string_lossy().to_string());
        assert_eq!(value["type"], "stdio");
        assert!(crate::companion::stdio::host_mode_requested(&[
            executable.to_string_lossy().to_string(),
            "chrome-extension://abcdefghijklmnop/".to_string(),
        ]));
    }

    /// Both browsers read their own manifest file; writing only the first left
    /// Edge with a manifest its browser never saw.
    #[test]
    fn installing_the_host_writes_one_manifest_per_browser() {
        let base = std::env::temp_dir().join(format!("mp-hosts-{}", std::process::id()));
        let directories = vec![base.join("Chrome"), base.join("Edge")];
        let json = AppRuntime::companion_host_payload_at(
            &base.join("movie-party-companion-host"),
            &"k".repeat(32),
        )
        .expect("manifest");
        for directory in &directories {
            // File-only adapter: tests must never touch a real Windows registry.
            crate::companion::registration::change(
                &directory.join(format!("{HOST_FILE_NAME}.json")),
                Some(&json),
                &crate::companion::registration::FileOnly,
            )
            .unwrap();
        }
        for directory in &directories {
            let path = directory.join("desktop.movieparty.companion.json");
            assert!(path.is_file(), "{}", path.display());
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The capability that carries live position must not require a
    /// destination: it updates the tab the user already selected. The
    /// authorization layer always allowed this; the command layer used to
    /// refuse it, which made `report_playback` unusable.
    #[test]
    fn a_queued_command_rides_out_with_the_next_report_and_settles_on_the_ack() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        command(
            &runtime,
            &secret,
            sequence + 1,
            "reportContent",
            serde_json::json!({
                "url": "https://www.netflix.com/watch/80181170",
                "title": "A Real Series",
                "tabId": 12,
                "positionMs": 10_000,
                "durationMs": 1_800_000,
            }),
        );

        // The coordinator decides a pause. The app cannot reach into the tab, so
        // it queues the command for the page's next report.
        runtime
            .companion_queue_command(crate::playback::contract::CommandId(9), 12, "pause", None)
            .expect("queued");
        assert!(runtime.companion_command_pending());

        let report = command(
            &runtime,
            &secret,
            sequence + 2,
            "reportPlayback",
            serde_json::json!({
                "tabId": 12,
                "positionMs": 95_000,
                "durationMs": 1_800_000,
                "paused": false,
                "bufferMs": 40_000,
                "readyState": 4,
                "mediaCount": 1,
                "fullscreen": true,
                "pictureInPicture": false,
            }),
        );
        assert_eq!(report["command"]["action"], "pause", "{report}");
        let id = report["command"]["id"].as_u64().expect("command id");
        // Handing the command to the page is not the same as the page applying
        // it: nothing is recorded as applied until the ack arrives.
        assert_eq!(
            runtime.lock().companion.last_applied,
            0,
            "delivery must not be recorded as application"
        );
        // The buffer the page reported is the buffer the app records: no more
        // claiming a perfect buffer for every browser.
        let live = runtime.companion_report().expect("report");
        assert_eq!(live.buffer_ms, 40_000);
        assert_eq!(live.ready_state, 4);
        assert_eq!(live.media_count, 1);
        assert!(live.fullscreen);

        let ack = command(
            &runtime,
            &secret,
            sequence + 3,
            "reportPlayback",
            observed_receipt(
                serde_json::json!({
                    "tabId": 12, "durationMs": 1_800_000, "readyState": 4,
                    "bufferMs": 40_000, "mediaCount": 1
                }),
                &report,
                95_000,
                95_000,
                true,
            ),
        );
        assert_eq!(ack["ok"], serde_json::Value::Bool(true), "{ack}");
        assert_eq!(
            runtime.lock().companion.last_applied,
            id,
            "the page's ack settles the canonical command"
        );
        // The settled receipt retains the observed paused position.
        assert_eq!(
            runtime.companion_report().expect("report").position_ms,
            95_000
        );
    }

    /// A canonical command the remote transport accepted and has not answered —
    /// what the coordinator is waiting on when it queues an action for a
    /// companion-watched tab.
    fn accepted_remote_command(
        runtime: &AppRuntime,
        command: crate::playback::contract::PlaybackCommand,
    ) -> crate::playback::contract::CommandId {
        let delivered: std::sync::Arc<std::sync::Mutex<Vec<crate::playback::contract::CommandId>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = delivered.clone();
        let mut state = runtime.lock();
        state.playback.install_remote(
            crate::playback::runtime::PlaybackRoute::GenericWeb,
            move |envelope| {
                sink.lock().unwrap().push(envelope.id);
                crate::playback::contract::CommandOutcome::Accepted
            },
        );
        state
            .playback
            .dispatch(command)
            .expect("the route accepts the command");
        let id = delivered.lock().unwrap()[0];
        drop(state);
        id
    }

    fn reported_tab(runtime: &AppRuntime, secret: &[u8; 32], sequence: u64, tab_id: u64) {
        command(
            runtime,
            secret,
            sequence,
            "reportContent",
            serde_json::json!({
                "url": "https://www.netflix.com/watch/80181170",
                "title": "A Real Series",
                "tabId": tab_id, "positionMs": 1_000, "durationMs": 1_800_000,
                "mediaCount": 1, "readyState": 4, "paused": true, "seeking": false, "ended": false,
            }),
        );
    }

    #[tokio::test]
    async fn m38_browser_pairing_never_authorizes_external_only_room() {
        use crate::{
            app_runtime::browser_preferences::{BrowserChoice, BrowserPreferences},
            playback::contract::CommandOutcome,
            providers::playback::Action,
        };

        let _guard = super::super::tests::loopback_env_lock().lock().await;
        struct RestoreLoopback(Option<std::ffi::OsString>);
        impl Drop for RestoreLoopback {
            fn drop(&mut self) {
                if let Some(value) = self.0.take() {
                    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", value);
                } else {
                    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
                }
            }
        }
        let _restore = RestoreLoopback(std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK"));
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

        let tmp = std::env::temp_dir().join(format!("m32a-route-{}", uuid::Uuid::now_v7()));
        let host = AppRuntime::new_without_emitter();
        host.load_browser_preferences(tmp.join("host.json"));
        host.save_browser_preferences(BrowserPreferences {
            preferred: BrowserChoice::Chrome,
            ..BrowserPreferences::default()
        })
        .unwrap();
        let route = host.browser_preferences().choice("netflix");
        host.stage_existing_provider("netflix".into(), route);
        host.companion_start().unwrap();
        let (host_secret, h) = paired(&host, &host.companion_status().pairing_code.unwrap());
        let observed = |tab, document| {
            serde_json::json!({
                "url": "https://www.netflix.com/watch/80181170",
                "title": "Authorized test video",
                "tabId": tab,
                "documentId": document,
                "positionMs": 1_000,
                "durationMs": 90_000,
                "bufferMs": 20_000,
                "readyState": 4,
                "paused": true,
                "mediaCount": 1,
            })
        };
        let media = observed(12, "host-fixture-doc");
        assert_eq!(
            command(&host, &host_secret, h + 1, "reportContent", media.clone())["ok"],
            true
        );
        let tab = host
            .refresh_provider_content("netflix")
            .unwrap()
            .tabs
            .remove(0);
        let key = tab.selection_key();
        host.confirm_provider_content("netflix", &tab.target_id, &key)
            .unwrap();
        host.validate_confirmed_provider_content("netflix", &key)
            .unwrap();
        let joined = host.create_local_party(None, true).await.unwrap();
        host.attach_launched_provider("netflix".into(), media["url"].as_str().unwrap().into());
        assert!(host.lock().chrome_session.is_none());
        let selection = AppRuntime::selected_provider(&host.lock()).expect("published title");
        assert_eq!(selection.content_id, "80181170");

        let guest = AppRuntime::new_without_emitter();
        guest.load_browser_preferences(tmp.join("guest.json"));
        guest
            .save_browser_preferences(BrowserPreferences {
                overrides: [("netflix".into(), BrowserChoice::Edge)].into(),
                ..BrowserPreferences::default()
            })
            .unwrap();
        // Individual extension commands still obey the exact tab, document and
        // playback receipt contract below. An authenticated guest may NOT use
        // a legacy protected provider room just because its Edge is paired.
        let refused = guest
            .join_party(joined.room.invite_code.unwrap())
            .await
            .unwrap_err();
        assert!(refused.contains("browser only"));
        assert!(guest.lock().chrome_session.is_none());
        assert!(guest.lock().provider_companion_route.is_none());
        assert!(guest.lock().guest_provider.selection().is_none());
        assert!(!guest.snapshot().participants[0].media_ready);

        let generation = host.lock().session_generation;
        let receipt = host
            .dispatch_companion_playback(Action::Pause, 1_000, generation, None, None)
            .unwrap();
        let issued = command(&host, &host_secret, h + 2, "reportPlayback", media.clone());
        assert_eq!(issued["command"]["id"], receipt);
        assert_eq!(issued["command"]["documentId"], "host-fixture-doc");
        assert_eq!(issued["command"]["durationMs"], 90_000);
        let ack = observed_receipt(media, &issued, 1_000, 1_000, true);
        assert_eq!(
            command(&host, &host_secret, h + 3, "reportPlayback", ack)["ok"],
            true
        );
        assert_eq!(
            host.companion_operation_outcome(receipt),
            Some(CommandOutcome::Applied)
        );

        guest.leave_party();
        host.leave_party();
        guest.companion_stop();
        host.companion_stop();
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn same_url_document_replacement_drops_old_selection_and_command() {
        use crate::playback::contract::{CommandId, CommandOutcome};
        let (runtime, code) = companion_ready("netflix");
        let (secret, seq) = paired(&runtime, &code);
        reported_tab(&runtime, &secret, seq + 1, 12);
        let old_key = runtime.refresh_provider_content("netflix").unwrap().tabs[0].selection_key();
        let id = runtime
            .companion_queue_command(CommandId(1), 12, "pause", None)
            .unwrap();
        let replaced = command(
            &runtime,
            &secret,
            seq + 2,
            "reportContent",
            serde_json::json!({
                "url": "https://www.netflix.com/watch/80181170",
                "tabId": 12,
                "documentId": "fixture-new-document",
                "title": "A Real Series",
            }),
        );
        assert_eq!(replaced["ok"], true);
        assert!(replaced["command"].is_null());
        assert_eq!(
            runtime.companion_operation_outcome(id),
            Some(CommandOutcome::Cancelled)
        );
        let current = runtime.refresh_provider_content("netflix").unwrap();
        assert_ne!(current.tabs[0].selection_key(), old_key);
        assert!(!current.content_ready);
        runtime.companion_stop();
    }

    fn supported_player(duration_ms: u64) -> serde_json::Value {
        serde_json::json!({
            "url": "https://www.netflix.com/watch/80181170",
            "title": "Fixture programme",
            "tabId": 12,
            "durationMs": duration_ms,
            "positionMs": 1_000,
            "readyState": 4,
            "mediaCount": 1,
            "paused": true,
        })
    }

    fn observed_receipt(
        mut media: serde_json::Value,
        delivered: &serde_json::Value,
        from: u64,
        position: u64,
        paused: bool,
    ) -> serde_json::Value {
        media["appliedCommand"] = delivered["command"]["id"].clone();
        media["operationNonce"] = delivered["command"]["operationNonce"].clone();
        media["positionMs"] = position.into();
        media["observedFromMs"] = from.into();
        media["observedForMs"] = 150.into();
        media["paused"] = paused.into();
        media["ended"] = false.into();
        media["seeking"] = false.into();
        media
    }

    fn confirm_supported_player(runtime: &AppRuntime, secret: &[u8; 32], sequence: u64) {
        let result = command(
            runtime,
            secret,
            sequence,
            "reportContent",
            supported_player(90_000),
        );
        assert_eq!(result["ok"], true);
        let tab = runtime
            .refresh_provider_content("netflix")
            .unwrap()
            .tabs
            .remove(0);
        assert!(
            runtime
                .confirm_provider_content("netflix", &tab.target_id, &tab.selection_key())
                .unwrap()
                .content_ready
        );
    }

    #[test]
    fn m41h_legacy_reports_and_same_document_replacements_never_inherit_control() {
        use crate::playback::contract::{CommandId, CommandOutcome};
        let (runtime, code) = companion_ready("netflix");
        let (secret, seq) = paired(&runtime, &code);
        let mut legacy = supported_player(90_000);
        legacy["mediaEpoch"] = serde_json::Value::Null;
        assert_eq!(
            command(&runtime, &secret, seq + 1, "reportContent", legacy)["ok"],
            true
        );
        assert!(!runtime.lock().provider_chooser.tabs[0].playback_ready);
        assert!(runtime
            .companion_queue_command(CommandId(1), 12, "seek", Some(30_000))
            .is_err());
        assert!(!runtime
            .companion_status()
            .granted
            .iter()
            .any(|cap| cap == "control_playback"));
        confirm_supported_player(&runtime, &secret, seq + 2);
        let old_key = runtime
            .lock()
            .provider_chooser
            .selected
            .as_ref()
            .unwrap()
            .selection_key();
        let old = runtime
            .companion_queue_command(CommandId(2), 12, "seek", Some(30_000))
            .unwrap();
        let issued = command(
            &runtime,
            &secret,
            seq + 3,
            "reportPlayback",
            supported_player(90_000),
        );
        assert_eq!(issued["command"]["id"], old);
        let mut changed = supported_player(90_000);
        changed["mediaEpoch"] = "fixture-source-epoch-2".into();
        let replacement = command(
            &runtime,
            &secret,
            seq + 4,
            "reportPlayback",
            changed.clone(),
        );
        assert_eq!(replacement["contentReady"], false);
        assert!(replacement["command"].is_null());
        assert_eq!(
            runtime.companion_operation_outcome(old),
            Some(CommandOutcome::Cancelled)
        );
        let current = runtime.lock().provider_chooser.tabs[0].selection_key();
        assert_ne!(current, old_key);
        assert!(runtime
            .confirm_provider_content("netflix", "companion:12", &old_key)
            .is_err());
        runtime.companion_stop();
    }

    #[test]
    fn m41h_applied_requires_matching_source_nonce_and_observed_effect() {
        use crate::playback::contract::{CommandId, CommandOutcome};
        let (runtime, code) = companion_ready("netflix");
        let (secret, seq) = paired(&runtime, &code);
        confirm_supported_player(&runtime, &secret, seq + 1);
        let id = runtime
            .companion_queue_command(CommandId(1), 12, "seek", Some(30_000))
            .unwrap();
        let issued = command(
            &runtime,
            &secret,
            seq + 2,
            "reportPlayback",
            supported_player(90_000),
        );
        assert_eq!(issued["command"]["id"], id);
        let mut wrong = observed_receipt(supported_player(90_000), &issued, 30_000, 30_000, true);
        wrong["operationNonce"] = "different-operation".into();
        command(&runtime, &secret, seq + 3, "reportPlayback", wrong);
        assert_eq!(runtime.companion_operation_outcome(id), None);
        // Acknowledging currentTime assignment during an actual seek is not success.
        let mut stuck = observed_receipt(supported_player(90_000), &issued, 1_000, 1_000, true);
        stuck["seeking"] = true.into();
        command(&runtime, &secret, seq + 4, "reportPlayback", stuck);
        assert_eq!(
            runtime.companion_operation_outcome(id),
            Some(CommandOutcome::Rejected)
        );
        let next = runtime
            .companion_queue_command(CommandId(2), 12, "seek", Some(30_000))
            .unwrap();
        let current = command(
            &runtime,
            &secret,
            seq + 5,
            "reportPlayback",
            supported_player(90_000),
        );
        assert_eq!(current["command"]["id"], next);
        let stale = observed_receipt(supported_player(90_000), &issued, 30_000, 30_000, true);
        command(&runtime, &secret, seq + 6, "reportPlayback", stale);
        assert_eq!(runtime.companion_operation_outcome(next), None);
        let receipt = observed_receipt(supported_player(90_000), &current, 30_020, 30_045, true);
        command(
            &runtime,
            &secret,
            seq + 7,
            "reportPlayback",
            receipt.clone(),
        );
        assert_eq!(
            runtime.companion_operation_outcome(next),
            Some(CommandOutcome::Applied)
        );
        command(&runtime, &secret, seq + 8, "reportPlayback", receipt);
        assert_eq!(runtime.companion_operation_outcome(next), None);
        let pause = runtime
            .companion_queue_command(CommandId(3), 12, "pause", None)
            .unwrap();
        let offer = command(
            &runtime,
            &secret,
            seq + 9,
            "reportPlayback",
            supported_player(90_000),
        );
        command(
            &runtime,
            &secret,
            seq + 10,
            "reportPlayback",
            observed_receipt(supported_player(90_000), &offer, 30_000, 30_090, true),
        );
        assert_eq!(
            runtime.companion_operation_outcome(pause),
            Some(CommandOutcome::Rejected)
        );
        let play = runtime
            .companion_queue_command(CommandId(4), 12, "play", None)
            .unwrap();
        let offer = command(
            &runtime,
            &secret,
            seq + 11,
            "reportPlayback",
            supported_player(90_000),
        );
        command(
            &runtime,
            &secret,
            seq + 12,
            "reportPlayback",
            observed_receipt(supported_player(90_000), &offer, 30_000, 30_000, false),
        );
        assert_eq!(
            runtime.companion_operation_outcome(play),
            Some(CommandOutcome::Rejected)
        );
        let play = runtime
            .companion_queue_command(CommandId(5), 12, "play", None)
            .unwrap();
        let offer = command(
            &runtime,
            &secret,
            seq + 13,
            "reportPlayback",
            supported_player(90_000),
        );
        command(
            &runtime,
            &secret,
            seq + 14,
            "reportPlayback",
            observed_receipt(supported_player(90_000), &offer, 30_000, 30_200, false),
        );
        assert_eq!(
            runtime.companion_operation_outcome(play),
            Some(CommandOutcome::Applied)
        );
        runtime.companion_stop();
    }

    #[test]
    fn a_tab_that_stopped_reporting_loses_desktop_authority_before_recovery() {
        use crate::playback::contract::{CommandId, CommandOutcome};
        let (runtime, code) = companion_ready("netflix");
        let (secret, seq) = paired(&runtime, &code);
        confirm_supported_player(&runtime, &secret, seq + 1);
        let receipt = runtime
            .companion_queue_command(CommandId(1), 12, "play", None)
            .unwrap();
        runtime.lock().companion.last_report_at =
            Some(Instant::now() - REPORT_TTL - Duration::from_secs(1));
        assert_eq!(runtime.companion_status().connection_state, "disconnected");
        assert!(runtime
            .companion_queue_command(CommandId(2), 12, "play", None)
            .is_err());
        assert_eq!(
            runtime.companion_operation_outcome(receipt),
            Some(CommandOutcome::Cancelled)
        );
        assert!(runtime.lock().provider_chooser.selected.is_none());
        let resumed = command(
            &runtime,
            &secret,
            seq + 2,
            "reportContent",
            supported_player(90_000),
        );
        assert_eq!(resumed["ok"], true);
        assert_eq!(resumed["contentReady"], false);
        assert!(resumed["command"].is_null());
        runtime.companion_stop();
    }

    #[test]
    fn short_replacement_media_and_next_episode_never_inherit_room_control() {
        use crate::playback::contract::{CommandId, CommandOutcome};
        let (runtime, code) = companion_ready("netflix");
        let (secret, seq) = paired(&runtime, &code);
        confirm_supported_player(&runtime, &secret, seq + 1);
        runtime.lock().credentials = Some(RoomCredentials::generate());
        let receipt = runtime
            .companion_queue_command(CommandId(1), 12, "seek", Some(30_000))
            .unwrap();
        let interruption = command(
            &runtime,
            &secret,
            seq + 2,
            "reportPlayback",
            supported_player(12_000),
        );
        assert_eq!(interruption["ok"], true);
        assert_eq!(interruption["contentReady"], false);
        assert!(interruption["command"].is_null());
        assert_eq!(
            runtime.companion_operation_outcome(receipt),
            Some(CommandOutcome::Cancelled)
        );
        assert!(runtime.lock().provider_chooser.selected.is_none());
        let restored = command(
            &runtime,
            &secret,
            seq + 3,
            "reportPlayback",
            supported_player(90_000),
        );
        assert_eq!(restored["contentReady"], false);
        confirm_supported_player(&runtime, &secret, seq + 4);
        let next_receipt = runtime
            .companion_queue_command(CommandId(2), 12, "play", None)
            .unwrap();
        let episode = command(
            &runtime,
            &secret,
            seq + 5,
            "identifyTab",
            serde_json::json!({
                "url": "https://www.netflix.com/watch/80181171",
                "tabId": 12,
            }),
        );
        assert_eq!(episode["ok"], true);
        assert_eq!(episode["contentReady"], false);
        assert!(episode["command"].is_null());
        assert_eq!(
            runtime.companion_operation_outcome(next_receipt),
            Some(CommandOutcome::Cancelled)
        );
        assert!(runtime.lock().provider_chooser.selected.is_none());
        runtime.companion_stop();
    }

    #[test]
    fn rapid_play_pause_seek_settle_only_the_matching_terminal_ids() {
        use crate::{playback::contract::CommandOutcome, providers::playback::Action};
        let (runtime, code) = companion_ready("netflix");
        let (secret, seq) = paired(&runtime, &code);
        confirm_supported_player(&runtime, &secret, seq + 1);
        let generation = runtime.lock().session_generation;
        let play = runtime
            .dispatch_companion_playback(Action::Play, 1_000, generation, None, None)
            .unwrap();
        let discovery = command(
            &runtime,
            &secret,
            seq + 2,
            "identifyTab",
            serde_json::json!({
                "url": "https://www.netflix.com/watch/80181170",
                "tabId": 12,
            }),
        );
        assert!(
            discovery["command"].is_null(),
            "a discovery reply is not a delivery"
        );
        let delivery = command(
            &runtime,
            &secret,
            seq + 3,
            "reportPlayback",
            supported_player(90_000),
        );
        assert_eq!(delivery["command"]["id"], play);
        let pause = runtime
            .dispatch_companion_playback(Action::Pause, 1_000, generation, None, None)
            .unwrap();
        let seek = runtime
            .dispatch_companion_playback(Action::Seek, 20_000, generation, None, None)
            .unwrap();
        assert_eq!(
            runtime.companion_operation_outcome(play),
            Some(CommandOutcome::Superseded)
        );
        assert_eq!(
            runtime.companion_operation_outcome(pause),
            Some(CommandOutcome::Superseded)
        );
        let report = |sequence, delivered: &serde_json::Value, position| {
            let fields = observed_receipt(
                supported_player(90_000),
                delivered,
                position,
                position,
                true,
            );
            command(&runtime, &secret, sequence, "reportPlayback", fields)
        };
        let late_play = report(seq + 4, &delivery, 1_000);
        assert_eq!(late_play["command"]["id"], seek);
        assert_eq!(late_play["command"]["positionMs"], 20_000);
        assert_eq!(runtime.companion_operation_outcome(seek), None);
        assert_eq!(report(seq + 5, &late_play, 20_000)["ok"], true);
        assert_eq!(
            runtime.companion_operation_outcome(seek),
            Some(CommandOutcome::Applied)
        );
        assert!(!runtime.companion_command_pending());
        runtime.companion_stop();
    }

    #[test]
    fn switching_profiles_pairs_afresh_without_promoting_safari_to_installed_support() {
        use crate::{
            app_runtime::browser_preferences::BrowserChoice,
            playback::{
                contract::{AdapterKind, CommandId, CommandOutcome},
                registry::{descriptor, AdapterAvailability},
                runtime::PlaybackRoute,
            },
            providers::playback::Action,
        };
        let (runtime, code) = companion_ready("netflix");
        let (chrome, seq) = paired(&runtime, &code);
        confirm_supported_player(&runtime, &chrome, seq + 1);
        let old = runtime
            .companion_queue_command(CommandId(1), 12, "pause", None)
            .unwrap();
        let next = runtime.companion_new_code().unwrap();
        assert_eq!(runtime.companion_status().connection_state, "waiting");
        assert!(runtime.lock().provider_chooser.selected.is_none());
        assert_eq!(
            runtime.companion_operation_outcome(old),
            Some(CommandOutcome::Cancelled)
        );
        runtime.stage_existing_provider("netflix".into(), BrowserChoice::Safari);
        let (safari, sequence) = paired_as(&runtime, &next, Some("safari"));
        assert_eq!(
            runtime.companion_status().browser.as_deref(),
            Some("Safari")
        );
        assert!(
            !runtime
                .refresh_provider_content("netflix")
                .unwrap()
                .content_ready
        );
        confirm_supported_player(&runtime, &safari, sequence + 1);
        let generation = runtime.lock().session_generation;
        runtime
            .dispatch_companion_playback(Action::Pause, 1_000, generation, None, None)
            .unwrap();
        assert_eq!(
            runtime.lock().playback.route(),
            Some(PlaybackRoute::SafariCompanion)
        );
        assert_eq!(
            descriptor(AdapterKind::SafariCompanion).availability,
            AdapterAvailability::Scaffolding
        );
        runtime.companion_stop();
    }

    #[tokio::test]
    async fn guided_setup_refused_pause_cannot_create_a_room() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, seq) = paired(&runtime, &code);
        let mut media = supported_player(900_000);
        media["paused"] = false.into();
        media["bufferMs"] = 20_000.into();
        assert_eq!(
            command(&runtime, &secret, seq + 1, "reportContent", media.clone())["ok"],
            true
        );
        let tab = runtime
            .refresh_provider_content("netflix")
            .unwrap()
            .tabs
            .remove(0);
        let key = tab.selection_key();
        let refusal = async {
            let limit = Instant::now() + Duration::from_secs(2);
            while !runtime.companion_command_pending() {
                assert!(
                    Instant::now() < limit,
                    "expected the player to receive a normal pause"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let offer = command(&runtime, &secret, seq + 2, "reportPlayback", media.clone());
            assert_eq!(offer["command"]["action"], "pause");
            let mut declined = media.clone();
            declined["answeredCommand"] = offer["command"]["id"].clone();
            declined["operationNonce"] = offer["command"]["operationNonce"].clone();
            declined["commandError"] = "Unsupported".into();
            assert_eq!(
                command(&runtime, &secret, seq + 3, "reportPlayback", declined)["ok"],
                true
            );
        };
        let (result, ()) = tokio::join!(
            runtime.prepare_provider_content("netflix", &tab.target_id, &key, None),
            refusal
        );
        assert!(result.unwrap_err().contains("Pause the video"));
        assert!(
            !runtime
                .lock()
                .provider_chooser
                .selected
                .as_ref()
                .unwrap()
                .player
                .as_ref()
                .unwrap()
                .paused
        );
        let url = tab.identity.unwrap().allowed_url;
        assert!(runtime
            .create_prepared_provider_party("netflix", &key, &url, None)
            .await
            .is_err());
        assert!(runtime.lock().credentials.is_none());
        runtime.companion_stop();
    }

    #[tokio::test]
    async fn guided_navigation_cancels_confirmation_and_allows_a_new_title() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, seq) = paired(&runtime, &code);
        let mut active = supported_player(900_000);
        active["paused"] = false.into();
        active["bufferMs"] = 20_000.into();
        let mut next = active.clone();
        next["documentId"] = "next-fixture-document".into();
        next["url"] = "https://www.netflix.com/watch/80181170?ep=80181172".into();
        next["paused"] = true.into();
        let tab = runtime.refresh_provider_content("netflix").unwrap();
        assert!(!tab.content_ready && tab.tabs.is_empty());
        assert!(!runtime.companion_command_pending());
        assert_eq!(
            command(&runtime, &secret, seq + 1, "reportContent", active.clone())["ok"],
            true
        );
        let old = runtime
            .refresh_provider_content("netflix")
            .unwrap()
            .tabs
            .remove(0);
        let old_key = old.selection_key();
        let navigate = async {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !runtime.companion_command_pending() {
                assert!(Instant::now() < deadline, "expected ordinary pause");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(
                command(&runtime, &secret, seq + 2, "reportContent", next)["ok"],
                true
            );
        };
        let (outcome, ()) = tokio::join!(
            runtime.prepare_provider_content("netflix", &old.target_id, &old_key, None),
            navigate
        );
        assert!(
            outcome.is_err(),
            "old navigation must invalidate the pending confirmation"
        );
        assert!(!runtime.companion_command_pending());
        let fresh = runtime.refresh_provider_content("netflix").unwrap();
        assert!(!fresh.content_ready && fresh.confirmed_key.is_none());
        let old_url = old.identity.unwrap().allowed_url;
        assert!(runtime
            .create_prepared_provider_party("netflix", &old_key, &old_url, None)
            .await
            .is_err());
        assert!(runtime.lock().credentials.is_none());
        let replacement = &fresh.tabs[0];
        let replacement_key = replacement.selection_key();
        assert_ne!(replacement_key, old_key);
        assert!(
            runtime
                .prepare_provider_content("netflix", &replacement.target_id, &replacement_key, None)
                .await
                .unwrap()
                .content_ready
        );
        assert!(!runtime.companion_command_pending());
        let replacement_url = &replacement.identity.as_ref().unwrap().allowed_url;
        {
            let mut state = runtime.lock();
            state.companion.last_report_at =
                Some(Instant::now() - REPORT_TTL - Duration::from_secs(1));
            assert!(AppRuntime::validate_streaming_launch(
                &state,
                "netflix",
                &replacement_key,
                replacement_url,
                None
            )
            .unwrap_err()
            .contains("stale"));
        }
        assert!(runtime
            .create_prepared_provider_party("netflix", &replacement_key, replacement_url, None)
            .await
            .is_err());
        assert!(runtime.lock().credentials.is_none());
        runtime.companion_stop();
    }

    #[tokio::test]
    async fn guided_resume_observes_exact_episode_and_seek_before_creating_real_room() {
        use crate::continue_watching::RecordInput;
        use crate::storage::sqlite::MoviePartyDb;
        let _guard = super::super::tests::loopback_env_lock().lock().await;
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                if let Some(value) = self.0.take() {
                    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", value);
                } else {
                    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
                }
            }
        }
        let _restore = Restore(std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK"));
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        let (runtime, code) = companion_ready("netflix");
        runtime.lock().db = Some(Arc::new(MoviePartyDb::open_in_memory().unwrap()));
        let url = "https://www.netflix.com/watch/80181170?ep=80181172";
        let rows = runtime
            .record_continue_watching(RecordInput {
                media_id: None,
                media_title: "Fixture programme".into(),
                source_kind: "provider".into(),
                source_url: Some(url.into()),
                position_ms: 70_000,
                duration_ms: Some(900_000),
                participants: vec!["Fixture host".into()],
                room_id: None,
            })
            .unwrap();
        let current_id = &rows[0].candidate.session_id;
        assert_eq!(
            runtime.provider_resume_candidate(current_id).unwrap().url,
            url
        );

        let (secret, seq) = paired(&runtime, &code);
        let mut media = supported_player(900_000);
        media["bufferMs"] = 20_000.into();
        media["url"] = "https://www.netflix.com/watch/80181170?ep=80181171".into();
        assert_eq!(
            command(&runtime, &secret, seq + 1, "reportContent", media.clone())["ok"],
            true
        );
        let wrong = runtime
            .refresh_provider_content("netflix")
            .unwrap()
            .tabs
            .remove(0);
        let wrong_result = runtime
            .prepare_provider_content(
                "netflix",
                &wrong.target_id,
                &wrong.selection_key(),
                Some(current_id),
            )
            .await;
        assert!(wrong_result
            .unwrap_err()
            .contains("not the saved title or episode"));
        assert!(!runtime.companion_command_pending());

        media["url"] = url.into();
        assert_eq!(
            command(&runtime, &secret, seq + 2, "reportContent", media.clone())["ok"],
            true
        );
        let tab = runtime
            .refresh_provider_content("netflix")
            .unwrap()
            .tabs
            .remove(0);
        let key = tab.selection_key();

        let ack_seek = async {
            let limit = Instant::now() + Duration::from_secs(2);
            while !runtime.companion_command_pending() {
                assert!(
                    Instant::now() < limit,
                    "expected a normal seek to the saved time"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let offer = command(&runtime, &secret, seq + 3, "reportPlayback", media.clone());
            assert_eq!(offer["command"]["action"], "seek");
            assert_eq!(offer["command"]["positionMs"], 70_000);
            let acknowledged = observed_receipt(media.clone(), &offer, 70_000, 70_000, true);
            assert_eq!(
                command(&runtime, &secret, seq + 4, "reportPlayback", acknowledged)["ok"],
                true
            );
        };
        let (result, ()) = tokio::join!(
            runtime.prepare_provider_content("netflix", &tab.target_id, &key, Some(current_id)),
            ack_seek
        );
        assert_eq!(
            result
                .unwrap()
                .selected
                .unwrap()
                .player
                .unwrap()
                .position_ms,
            70_000
        );
        let wrong_url = "https://www.netflix.com/watch/80181170?ep=80181171";
        assert!(runtime
            .create_prepared_provider_party("netflix", &key, wrong_url, Some(current_id))
            .await
            .is_err());
        assert!(runtime.lock().credentials.is_none());
        let room = runtime
            .create_prepared_provider_party("netflix", &key, url, Some(current_id))
            .await
            .unwrap();
        assert_eq!(room.screen, "LOBBY");
        assert_eq!(room.sync.position_ms, 70_000);
        assert_eq!(
            AppRuntime::selected_provider(&runtime.lock())
                .unwrap()
                .canonical_url,
            url
        );
        runtime.leave_party();
        runtime.companion_stop();
    }

    #[test]
    fn pairing_expires_regenerates_and_replaces_the_connection() {
        let (runtime, _) = companion_ready("netflix");
        runtime.lock().companion.pairing_issued =
            Some(Instant::now() - PAIRING_TTL - Duration::from_secs(1));
        let expired = runtime.companion_status();
        assert_eq!(expired.connection_state, "expired");
        assert!(expired.pairing_code.is_none());
        let code = runtime.companion_new_code().unwrap();
        let (secret, seq) = paired(&runtime, &code);
        assert!(runtime.companion_status().pairing_code.is_none());
        reported_tab(&runtime, &secret, seq + 1, 12);
        assert_eq!(runtime.companion_status().connection_state, "connected");
        let next = runtime.companion_new_code().unwrap();
        assert_eq!(runtime.companion_status().connection_state, "waiting");
        assert!(runtime.lock().provider_chooser.tabs.is_empty());
        paired_as(&runtime, &next, Some("edge"));
        assert_eq!(runtime.companion_status().browser.as_deref(), Some("Edge"));
        runtime.companion_stop();
    }

    /// A command replaced before the page ever saw it used to sit `Accepted` for
    /// ever: the coordinator waits on an answer that can no longer arrive.
    #[test]
    fn a_command_replaced_before_delivery_settles_as_superseded() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        reported_tab(&runtime, &secret, sequence + 1, 12);
        let first =
            accepted_remote_command(&runtime, crate::playback::contract::PlaybackCommand::Play);
        let second =
            accepted_remote_command(&runtime, crate::playback::contract::PlaybackCommand::Pause);

        runtime
            .companion_queue_command(first, 12, "play", None)
            .expect("queued");
        runtime
            .companion_queue_command(second, 12, "pause", None)
            .expect("queued");

        let state = runtime.lock();
        assert_eq!(
            state.playback.last_outcome(),
            Some(crate::playback::contract::CommandOutcome::Superseded),
            "the replaced command is settled, not forgotten"
        );
        assert_eq!(
            state.playback.pending_len(),
            1,
            "only the newer command is still outstanding"
        );
    }

    /// The user opened another tab: the command was for the tab they left and must
    /// neither fire on the new one nor stay pending.
    #[test]
    fn a_command_for_a_tab_the_user_left_settles_as_cancelled() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        reported_tab(&runtime, &secret, sequence + 1, 99);
        let seek =
            accepted_remote_command(&runtime, crate::playback::contract::PlaybackCommand::Play);
        runtime
            .companion_queue_command(seek, 99, "seek", Some(30_000))
            .expect("queued");

        let report = command(
            &runtime,
            &secret,
            sequence + 2,
            "reportContent",
            serde_json::json!({ "url": "https://www.netflix.com/watch/80181170", "tabId": 12, "title": "A Real Series" }),
        );
        assert!(report["command"].is_null(), "{report}");
        {
            let state = runtime.lock();
            assert_eq!(
                state.playback.last_outcome(),
                Some(crate::playback::contract::CommandOutcome::Cancelled)
            );
            assert_eq!(state.playback.pending_len(), 0);
        }
        assert!(!runtime.companion_command_pending());
    }

    /// A late refusal must not settle the next issued command after supersession.
    #[test]
    fn a_refusal_settles_the_delivered_command_not_a_newer_one() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        reported_tab(&runtime, &secret, sequence + 1, 12);
        let delivered =
            accepted_remote_command(&runtime, crate::playback::contract::PlaybackCommand::Play);
        runtime
            .companion_queue_command(delivered, 12, "play", None)
            .expect("queued");
        let report = command(
            &runtime,
            &secret,
            sequence + 2,
            "reportPlayback",
            serde_json::json!({ "tabId": 12, "positionMs": 1_000, "durationMs": 1_800_000, "mediaCount": 1, "readyState": 4 }),
        );
        assert_eq!(report["command"]["action"], "play", "{report}");
        let old_id = report["command"]["id"].as_u64().unwrap();

        let newer =
            accepted_remote_command(&runtime, crate::playback::contract::PlaybackCommand::Pause);
        runtime
            .companion_queue_command(newer, 12, "pause", None)
            .expect("queued");

        let reply = command(
            &runtime,
            &secret,
            sequence + 3,
            "reportPlayback",
            serde_json::json!({ "tabId": 12, "answeredCommand": old_id, "commandError": "Blocked", "operationNonce": report["command"]["operationNonce"], "positionMs": 1000, "durationMs": 1_800_000, "mediaCount": 1, "readyState": 4 }),
        );
        assert_eq!(reply["command"]["action"], "pause");
        assert_ne!(reply["command"]["id"].as_u64(), Some(old_id));

        let state = runtime.lock();
        assert_eq!(
            state.playback.last_outcome(),
            Some(crate::playback::contract::CommandOutcome::Superseded),
            "a late refusal does not replace the older terminal outcome"
        );
        let finished: Vec<_> = state
            .playback
            .recorded_events()
            .iter()
            .filter_map(|event| match &event.kind {
                crate::playback::contract::PlaybackEventKind::CommandFinished {
                    command,
                    outcome,
                } => Some((*command, *outcome)),
                _ => None,
            })
            .collect();
        assert!(
            finished.contains(&(
                delivered,
                crate::playback::contract::CommandOutcome::Superseded
            )),
            "{finished:?}"
        );
        assert!(
            !finished.iter().any(|(command, outcome)| *command == newer
                && *outcome != crate::playback::contract::CommandOutcome::Accepted),
            "the late response did not settle the newer command: {finished:?}"
        );
        assert_eq!(
            state.playback.pending_len(),
            1,
            "the command queued behind it is still outstanding"
        );
        drop(state);
        assert!(runtime.companion_command_pending());
    }

    /// A suspended worker or a navigation can lose the ack. The command's fate is
    /// then unknown, and saying so is the only honest answer.
    #[test]
    fn a_delivery_whose_ack_never_comes_settles_as_a_timeout() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        reported_tab(&runtime, &secret, sequence + 1, 12);
        let command_id =
            accepted_remote_command(&runtime, crate::playback::contract::PlaybackCommand::Play);
        runtime
            .companion_queue_command(command_id, 12, "pause", None)
            .expect("queued");
        let report = command(
            &runtime,
            &secret,
            sequence + 2,
            "reportPlayback",
            serde_json::json!({ "tabId": 12, "positionMs": 1_000, "durationMs": 1_800_000, "mediaCount": 1, "readyState": 4 }),
        );
        assert_eq!(report["command"]["action"], "pause", "{report}");

        // Past the ack window the page reports again without answering.
        runtime
            .lock()
            .companion
            .delivered_command
            .as_mut()
            .expect("delivered")
            .issued_at -= std::time::Duration::from_secs(9);
        command(
            &runtime,
            &secret,
            sequence + 3,
            "reportPlayback",
            serde_json::json!({ "tabId": 12, "positionMs": 1_000, "durationMs": 1_800_000, "mediaCount": 1, "readyState": 4 }),
        );

        let state = runtime.lock();
        assert_eq!(
            state.playback.last_outcome(),
            Some(crate::playback::contract::CommandOutcome::TimedOut)
        );
        assert_eq!(state.playback.pending_len(), 0);
    }

    /// Unlinking the browser is the end of the conversation: nothing can answer
    /// afterwards.
    #[test]
    fn unlinking_the_browser_settles_what_it_still_owed() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        reported_tab(&runtime, &secret, sequence + 1, 12);
        let command_id =
            accepted_remote_command(&runtime, crate::playback::contract::PlaybackCommand::Play);
        runtime
            .companion_queue_command(command_id, 12, "play", None)
            .expect("queued");

        runtime.companion_unlink();

        {
            let state = runtime.lock();
            assert_eq!(
                state.playback.last_outcome(),
                Some(crate::playback::contract::CommandOutcome::Cancelled)
            );
            assert_eq!(state.playback.pending_len(), 0);
        }
        assert!(!runtime.companion_command_pending());
    }

    #[test]
    fn a_refused_command_is_recorded_as_refused_and_a_stale_one_is_dropped() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        command(
            &runtime,
            &secret,
            sequence + 1,
            "reportContent",
            serde_json::json!({
                "url": "https://www.netflix.com/watch/80181170",
                "title": "A Real Series",
                "tabId": 12,
            }),
        );

        runtime
            .companion_queue_command(
                crate::playback::contract::CommandId(11),
                12,
                "seek",
                Some(30_000),
            )
            .expect("queued");
        let report = command(
            &runtime,
            &secret,
            sequence + 2,
            "reportPlayback",
            serde_json::json!({ "tabId": 12, "positionMs": 95_000, "durationMs": 1_800_000, "mediaCount": 1, "readyState": 4 }),
        );
        assert_eq!(report["command"]["action"], "seek", "{report}");
        assert_eq!(report["command"]["positionMs"], 30_000);

        // Safari blocks autoplay on a page the user has not touched: the page
        // says so, and the app records a refusal instead of a delivered seek.
        command(
            &runtime,
            &secret,
            sequence + 3,
            "reportPlayback",
            serde_json::json!({ "tabId": 12, "answeredCommand": report["command"]["id"], "commandError": "Blocked", "operationNonce": report["command"]["operationNonce"] }),
        );
        assert!(!runtime.companion_command_pending());
        assert_eq!(
            runtime.lock().companion.last_command_error.as_deref(),
            Some("Blocked")
        );

        // A command for a tab the user has left must never fire on the tab they
        // are on now.
        assert!(runtime
            .companion_queue_command(crate::playback::contract::CommandId(12), 99, "play", None)
            .is_err());
        let reply = command(
            &runtime,
            &secret,
            sequence + 4,
            "reportPlayback",
            serde_json::json!({ "tabId": 12, "positionMs": 96_000 }),
        );
        assert!(reply.get("command").is_none(), "{reply}");
        assert!(!runtime.companion_command_pending());
    }

    #[test]
    fn a_playback_report_updates_the_selected_tab_without_naming_a_url() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        assert_eq!(
            command(
                &runtime,
                &secret,
                sequence + 1,
                "reportContent",
                serde_json::json!({
                    "url": "https://www.netflix.com/watch/80181170",
                    "title": "A Real Series",
                    "tabId": 12,
                    "positionMs": 10_000,
                    "durationMs": 1_800_000,
                    "readyState": 4,
                    "paused": false,
                }),
            )["ok"],
            serde_json::Value::Bool(true)
        );

        let report = command(
            &runtime,
            &secret,
            sequence + 2,
            "reportPlayback",
            serde_json::json!({
                "tabId": 12,
                "positionMs": 95_000,
                "durationMs": 1_800_000,
                    "readyState": 4,
                "paused": false,
            }),
        );
        assert_eq!(report["ok"], serde_json::Value::Bool(true), "{report}");
        assert_eq!(report["title"], "A Real Series");

        let state = runtime.lock();
        let tab = state
            .provider_chooser
            .tabs
            .iter()
            .find(|tab| tab.target_id == "companion:12")
            .expect("the reported tab is still the selected one");
        let player = tab.player.as_ref().expect("observation");
        assert_eq!(player.position_ms, 95_000);
        assert!(tab.playback_ready);
        drop(state);

        // A report with no position says nothing new: it must not wipe the
        // observation the previous one supplied.
        let bare = command(
            &runtime,
            &secret,
            sequence + 3,
            "reportPlayback",
            serde_json::json!({ "tabId": 12 }),
        );
        assert_eq!(bare["ok"], serde_json::Value::Bool(true), "{bare}");
        let state = runtime.lock();
        let tab = state
            .provider_chooser
            .tabs
            .iter()
            .find(|tab| tab.target_id == "companion:12")
            .expect("tab");
        assert_eq!(
            tab.player.as_ref().expect("observation").position_ms,
            95_000,
            "a bare report cleared the last known position"
        );
        assert!(tab.playback_ready);
    }

    #[test]
    fn a_playback_report_for_a_tab_nobody_selected_is_refused() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        let reply = command(
            &runtime,
            &secret,
            sequence + 1,
            "reportPlayback",
            serde_json::json!({ "tabId": 99, "positionMs": 5_000 }),
        );
        assert_eq!(reply["error"], "TabChanged");
    }

    /// The MAC covers `sequence:kind:payload`. A frame signed for one payload
    /// and rewritten afterwards must fail even though its sequence and kind
    /// still match — that is what makes the native bridge's ability to edit a
    /// frame in flight harmless.
    #[test]
    fn a_frame_whose_payload_was_rewritten_after_signing_is_refused() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired(&runtime, &code);
        let message = serde_json::json!({
            "kind": "reportContent",
            "sequence": sequence + 1,
            "version": PROTOCOL_VERSION,
            "url": "https://www.netflix.com/watch/80181170",
            "tabId": 3,
        });
        let parsed: CompanionRequest =
            serde_json::from_value(message.clone()).expect("a request shape");
        let token = companion::host::token_for(
            &secret,
            sequence + 1,
            "reportContent",
            &companion::host::canonical_payload(&parsed),
        );

        for (field, value) in [
            (
                "url",
                serde_json::json!("https://www.netflix.com/watch/99999999"),
            ),
            ("tabId", serde_json::json!(4)),
            ("title", serde_json::json!("Rewritten")),
            ("paused", serde_json::json!(true)),
        ] {
            let mut tampered = message.clone();
            tampered["token"] = serde_json::Value::String(token.clone());
            tampered[field] = value;
            let reply = runtime.handle_companion_frame(&serde_json::to_vec(&tampered).unwrap());
            let value: serde_json::Value = serde_json::from_slice(&reply).unwrap();
            assert_eq!(
                value["error"], "NotPaired",
                "rewriting {field} was accepted"
            );
        }
        assert!(runtime.lock().provider_chooser.tabs.is_empty());
    }

    /// A local process can send handshake frames as fast as it likes. The
    /// attempt counter is a u8; incrementing it past 255 used to panic inside
    /// the only thread serving the companion.
    #[test]
    fn a_flood_of_bad_handshakes_cannot_kill_the_listener() {
        let (runtime, _code) = companion_ready("netflix");
        for sequence in 1..=300u64 {
            let message = serde_json::json!({
                "kind": "handshake",
                "sequence": sequence,
                "version": PROTOCOL_VERSION,
                "code": "AAAA1111",
            });
            let reply = runtime.handle_companion_frame(&serde_json::to_vec(&message).unwrap());
            let value: serde_json::Value = serde_json::from_slice(&reply).unwrap();
            assert_eq!(value["ok"], serde_json::Value::Bool(false));
        }
        let status = runtime.companion_status();
        assert!(status.listening, "the listener died");
        assert!(status.pairing_code.is_none(), "a burned code came back");
        runtime.companion_stop();
    }

    /// The handshake may name its browser; Settings displays it. The name is
    /// display text only — never an authorization input — so unknown values are
    /// neutralized rather than echoed, and a lying client gains nothing.
    #[test]
    fn the_handshake_records_which_browser_paired_and_shows_it_sanitized() {
        for (reported, shown) in [
            ("safari", "Safari"),
            ("EDGE", "Edge"),
            ("chrome", "Chrome"),
            ("opera", "unknown"),
            ("', 42, '", "unknown"),
        ] {
            let (runtime, code) = companion_ready("netflix");
            let (_secret, _sequence) = paired_as(&runtime, &code, Some(reported));
            assert_eq!(
                runtime.companion_status().browser.as_deref(),
                Some(shown),
                "browser {reported} must display as {shown}"
            );
            runtime.companion_stop();
        }
        // A handshake without a name stays "unknown" instead of a placeholder.
        let (runtime, code) = companion_ready("netflix");
        let (_secret, _sequence) = paired_as(&runtime, &code, None);
        assert_eq!(
            runtime.companion_status().browser.as_deref(),
            Some("unknown")
        );
        runtime.companion_stop();
    }

    /// A paired client may not restate its browser on ordinary frames: identity
    /// is fixed at pairing, and a mid-session frame cannot relabel itself.
    #[test]
    fn ordinary_frames_cannot_change_the_reported_browser() {
        let (runtime, code) = companion_ready("netflix");
        let (secret, sequence) = paired_as(&runtime, &code, Some("chrome"));
        assert_eq!(
            command(
                &runtime,
                &secret,
                sequence + 1,
                "reportContent",
                serde_json::json!({
                    "url": "https://www.netflix.com/watch/80181170",
                    "title": "A Real Series",
                    "tabId": 12,
                }),
            )["ok"],
            serde_json::Value::Bool(true)
        );
        let reply = command(
            &runtime,
            &secret,
            sequence + 2,
            "reportPlayback",
            serde_json::json!({ "tabId": 12, "browser": "safari" }),
        );
        assert_eq!(reply["ok"], serde_json::Value::Bool(true), "{reply}");
        assert_eq!(
            runtime.companion_status().browser.as_deref(),
            Some("Chrome"),
            "a later frame must not relabel the browser"
        );
        runtime.companion_stop();
    }
}
