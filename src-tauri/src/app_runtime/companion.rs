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
    /// The coordinator's own command this answers, so the ack settles the right
    /// canonical command instead of a lookalike.
    pub command_id: crate::playback::contract::CommandId,
    /// The tab this command belongs to. A command for a tab the user has since
    /// left must never fire on the tab they are on now.
    pub tab_id: u64,
    pub action: String,
    pub position_ms: Option<u64>,
    pub issued_at: std::time::Instant,
}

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
    pub pairing: Option<companion::Pairing>,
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
        state.playback.finish(command.command_id, outcome);
    }
}

impl AppRuntime {
    pub fn companion_status(&self) -> CompanionStatus {
        let state = self.lock();
        CompanionStatus {
            listening: state.companion.listening,
            port: state.companion.port,
            pairing_code: state.companion.pairing.as_ref().map(|p| p.code.clone()),
            paired: state.companion.secret.is_some(),
            browser: state.companion.browser.clone(),
            protocol: PROTOCOL_VERSION,
            granted: GRANTED_CAPABILITIES
                .iter()
                .map(|capability| capability.as_str().to_string())
                .collect(),
            refused: refused_capabilities(),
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

    /// Queue one canonical command for the page. The newest command replaces an
    /// older one: a pause that arrives after a seek must not be overtaken by it.
    /// Returns the id the page will ack.
    pub fn companion_queue_command(
        &self,
        command_id: crate::playback::contract::CommandId,
        tab_id: u64,
        action: &str,
        position_ms: Option<u64>,
    ) -> Result<u64, String> {
        let mut state = self.lock();
        if state.companion.secret.is_none() {
            return Err("No browser is paired with Movie Party yet.".to_string());
        }
        state.companion.next_command_id += 1;
        let id = state.companion.next_command_id;
        // A command replaced before the page saw it is settled where it was
        // queued: leaving it `Accepted` would make the coordinator wait on an
        // answer that can never come.
        if let Some(replaced) = state
            .companion
            .pending_command
            .replace(PendingCompanionCommand {
                id,
                command_id,
                tab_id,
                action: action.to_string(),
                position_ms,
                issued_at: std::time::Instant::now(),
            })
        {
            state.playback.finish(
                replaced.command_id,
                crate::playback::contract::CommandOutcome::Superseded,
            );
        }
        Ok(id)
    }

    /// Hand the pending command to the next report, dropping it when stale or when
    /// it belongs to a tab other than the one reporting. A dropped command is
    /// settled with why it was dropped, never left outstanding.
    fn take_companion_command(
        &self,
        tab_id: u64,
    ) -> Option<crate::companion::host::CompanionCommand> {
        use crate::playback::contract::CommandOutcome;
        let mut state = self.lock();
        let pending = state.companion.pending_command.take()?;
        if pending.issued_at.elapsed() > COMMAND_TTL {
            state
                .playback
                .finish(pending.command_id, CommandOutcome::TimedOut);
            return None;
        }
        if pending.tab_id != tab_id {
            // The user left the tab this command was meant for: firing it on the
            // tab they are on now would be a different action entirely.
            state
                .playback
                .finish(pending.command_id, CommandOutcome::Cancelled);
            return None;
        }
        let command = crate::companion::host::CompanionCommand {
            id: pending.id,
            action: pending.action.clone(),
            position_ms: pending.position_ms,
        };
        state.companion.delivered_command = Some(pending);
        Some(command)
    }

    /// The page's answer to a command: settle the coordinator's canonical command
    /// with the outcome the page actually reported. A refused command settles as a
    /// failure, never as delivery.
    fn settle_companion_command(&self, applied: Option<u64>, error: Option<&str>) {
        use crate::playback::contract::CommandOutcome;
        let mut state = self.lock();
        // An ack that never arrives — the service worker was suspended, the tab
        // closed, the page navigated — leaves the command's fate unknown. It is
        // settled as a timeout rather than left pending for ever.
        if let Some(delivered) = state.companion.delivered_command.clone() {
            let answered = applied.is_some_and(|id| id == delivered.id) || error.is_some();
            if !answered && delivered.issued_at.elapsed() > ACK_TTL {
                state.companion.delivered_command = None;
                state
                    .playback
                    .finish(delivered.command_id, CommandOutcome::TimedOut);
            }
        }
        if let Some(id) = applied {
            state.companion.last_applied = state.companion.last_applied.max(id);
        }
        if let Some(error) = error {
            state.companion.last_command_error = Some(error.to_string());
        }
        // A refusal carries no id: it answers the command the page was actually
        // handed, never a newer one queued behind it.
        let settled = match applied {
            Some(id) => match state.companion.delivered_command.take() {
                Some(delivered) if delivered.id == id => Some(delivered),
                other => {
                    state.companion.delivered_command = other;
                    match state.companion.pending_command.take() {
                        Some(pending) if pending.id == id => Some(pending),
                        other => {
                            state.companion.pending_command = other;
                            None
                        }
                    }
                }
            },
            None if error.is_some() => state
                .companion
                .delivered_command
                .take()
                .or_else(|| state.companion.pending_command.take()),
            None => None,
        };
        let Some(settled) = settled else {
            return;
        };
        let outcome = match error {
            Some(error) => {
                // Autoplay and gesture blocks clear on the next click; an
                // unsupported operation never will.
                if error == "Unsupported" {
                    CommandOutcome::Unsupported
                } else {
                    CommandOutcome::Rejected
                }
            }
            None => {
                state.companion.last_command_error = None;
                CommandOutcome::Applied
            }
        };
        state.playback.finish(settled.command_id, outcome);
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
    fn publish_companion_observation(&self, report: &CompanionReport, seeking: bool) {
        use crate::playback::contract::PlaybackEventKind;
        let mut state = self.lock();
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
            while !quit.load(Ordering::Acquire) {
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
        });
        let mut state = self.lock();
        state.companion.stop = Some(stop);
        state.companion.task = Some(task);
        state.companion.listening = true;
        state.companion.port = port;
        state.companion.secret = None;
        state.companion.sequence = None;
        state.companion.pairing = Some(companion::generate_pairing());
        state.companion.attempts = 0;
        state.companion.last_error = None;
        Ok(port)
    }

    pub fn companion_stop(&self) {
        let task = {
            let mut state = self.lock();
            state.companion.listening = false;
            state.companion.port = 0;
            state.companion.pairing = None;
            state.companion.secret = None;
            state.companion.sequence = None;
            state.companion.browser = None;
            settle_outstanding(
                &mut state,
                crate::playback::contract::CommandOutcome::Cancelled,
            );
            if let Some(stop) = state.companion.stop.take() {
                stop.store(true, Ordering::Release);
            }
            state.companion.task.take()
        };
        if let Some(task) = task {
            let _ = task.join();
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
        state.companion.attempts = 0;
        state.companion.secret = None;
        state.companion.sequence = None;
        Ok(code)
    }

    /// Unlink the browser. The pairing key is dropped, so a stale extension left
    /// installed cannot keep reporting tabs after the user stops.
    pub fn companion_unlink(&self) -> CompanionStatus {
        {
            let mut state = self.lock();
            state.companion.secret = None;
            state.companion.sequence = None;
            state.companion.browser = None;
            state.companion.pairing = Some(companion::generate_pairing());
            state.companion.attempts = 0;
            settle_outstanding(
                &mut state,
                crate::playback::contract::CommandOutcome::Cancelled,
            );
        }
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
    pub fn companion_install_host(extension_id: &str) -> Result<String, String> {
        let (first, json) = Self::companion_host_manifest(extension_id)?;
        let directories = companion_host_directories()?;
        install_host_manifests(&directories, &json)?;
        #[cfg(target_os = "windows")]
        register_windows_hosts(std::path::Path::new(&first))?;
        Ok(first)
    }

    /// Removal is reversible and leaves the extension itself alone: unloading an
    /// extension is the user's action in their browser, never ours.
    pub fn companion_remove_host() -> Result<(), String> {
        for directory in companion_host_directories()? {
            let path = directory.join(format!("{HOST_FILE_NAME}.json"));
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err("Could not remove the browser host manifest.".to_string()),
            }
        }
        #[cfg(target_os = "windows")]
        unregister_windows_hosts()?;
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
        state.companion.secret = Some(secret_offered);
        state.companion.sequence = Some(request.sequence);
        state.companion.attempts = 0;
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
        let granted = GRANTED_CAPABILITIES.to_vec();
        let outcome = {
            let state = self.lock();
            match (state.companion.secret, state.companion.sequence) {
                (Some(secret), previous) => companion::host::authorize_command(
                    request, &secret, previous, &granted, raw_len,
                ),
                (None, _) => Err(CompanionErrorCode::NotPaired),
            }
        };
        let authorised = match outcome {
            Ok(value) => value,
            Err(error) => {
                self.lock().companion.last_error = Some(error);
                return refuse(kind, error);
            }
        };
        // The page's answer to a command settles the id it names. Doing this
        // before anything else means a refused command is recorded even on a
        // report that carries no position (the extension acks immediately).
        self.settle_companion_command(request.applied_command, request.command_error.as_deref());
        let report = CompanionReport {
            position_ms: request.position_ms.unwrap_or(0),
            duration_ms: request.duration_ms.unwrap_or(0),
            buffer_ms: request.buffer_ms.unwrap_or(0),
            ready_state: request.ready_state.unwrap_or(0),
            paused: request.paused.unwrap_or(true),
            fullscreen: request.fullscreen.unwrap_or(false),
            picture_in_picture: request.picture_in_picture.unwrap_or(false),
            media_count: request.media_count.unwrap_or(1),
            title: request.title.clone(),
        };
        let observation =
            request
                .position_ms
                .map(|position_ms| crate::providers::playback::Observation {
                    position_ms,
                    duration_ms: request.duration_ms.unwrap_or(0),
                    buffer_ms: report.buffer_ms,
                    ready_state: report.ready_state,
                    paused: report.paused,
                    ended: request.ended.unwrap_or(false),
                    seeking: request.seeking.unwrap_or(false),
                });

        // A playback report names no destination: it updates the tab the user
        // already selected. Requiring a URL here — which this used to do — made
        // the one capability that carries live position unusable, even though
        // the authorization layer deliberately lets it omit the URL.
        if request.url.is_none() && authorised == Capability::ReportPlayback {
            let target_id = format!("companion:{}", request.tab_id.unwrap_or(0));
            let mut state = self.lock();
            let Some(existing) = state
                .provider_chooser
                .tabs
                .iter_mut()
                .find(|tab| tab.target_id == target_id)
            else {
                drop(state);
                self.lock().companion.last_error = Some(CompanionErrorCode::TabChanged);
                return refuse(kind, CompanionErrorCode::TabChanged);
            };
            // A report that carries no position says nothing new about the
            // player: it must not wipe the observation the previous report
            // supplied (the extension sends `{ tabId }` on a bare report).
            if observation.is_some() {
                existing.player = observation;
                // Absent `readyState` means the extension did not say — not that
                // the page is empty: a position is already evidence of media.
                existing.playback_ready = request.ready_state.is_none_or(|state| state >= 2);
            }
            // `document_id` and `title` are part of the tab's selection key, so a
            // tick must never rewrite them: doing that dropped the confirmed
            // content with "the selected tab changed" once a second.
            let title = existing.title.clone();
            let content_ready = state.provider_chooser.content_ready;
            state.companion.sequence = Some(request.sequence);
            if request.position_ms.is_some() {
                state.companion.last_report = Some(report.clone());
            }
            drop(state);
            if request.position_ms.is_some() {
                self.publish_companion_observation(&report, request.seeking.unwrap_or(false));
            }
            let reply = self.companion_reply(
                kind,
                request.tab_id.unwrap_or(0),
                serde_json::json!({
                    "kind": kind,
                    "ok": true,
                    "contentReady": content_ready,
                    "title": title,
                }),
            );
            return reply;
        }

        let Some(url) = request.url.as_deref() else {
            {
                let mut state = self.lock();
                state.companion.sequence = Some(request.sequence);
            }
            return refuse(kind, CompanionErrorCode::MalformedFrame);
        };
        let provider_id = self.lock().provider.provider_id.clone();
        let provider_mode = self.lock().provider.mode.clone();
        let identity = match provider_id {
            Some(provider) => match crate::providers::content::parse_content(&provider, url) {
                Ok(identity) => identity,
                Err(_) => {
                    self.lock().companion.last_error = Some(CompanionErrorCode::OriginNotAllowed);
                    return refuse(kind, CompanionErrorCode::OriginNotAllowed);
                }
            },
            // A plain website has no subscription provider. In a generic room the
            // tab is identified by its own URL instead of being refused: that is
            // what "generic media compatibility" means for a tab the user chose.
            None if provider_mode == "GENERIC_LINK" => match generic_identity(url) {
                Some(identity) => identity,
                None => {
                    self.lock().companion.last_error = Some(CompanionErrorCode::OriginNotAllowed);
                    return refuse(kind, CompanionErrorCode::OriginNotAllowed);
                }
            },
            None => {
                self.lock().companion.last_error = Some(CompanionErrorCode::NotPaired);
                return refuse(kind, CompanionErrorCode::NotPaired);
            }
        };
        let playback_ready = request.position_ms.is_some() && authorised != Capability::IdentifyTab;
        // Stable while the same document is showing: derived from the URL, not
        // from the message counter, so ticking does not change the selection key.
        let document_id = identity.allowed_url.clone();
        let tab = crate::providers::content::ContentTab {
            player: observation,
            selection_key: String::new(),
            target_id: format!("companion:{}", request.tab_id.unwrap_or(0)),
            title: request
                .title
                .clone()
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| identity.content_id.clone()),
            identity: Some(identity),
            thumbnail_url: None,
            document_id,
            focused: true,
            visible: true,
            playback_ready,
            evidence: None,
            issue: None,
        };
        let content_ready = {
            let mut state = self.lock();
            state.companion.sequence = Some(request.sequence);
            if request.position_ms.is_some() {
                state.companion.last_report = Some(report.clone());
            }
            state.provider_chooser.reconcile(vec![tab]);
            state.provider_chooser.content_ready
        };
        if request.position_ms.is_some() {
            self.publish_companion_observation(&report, request.seeking.unwrap_or(false));
        }
        self.companion_reply(
            kind,
            request.tab_id.unwrap_or(0),
            serde_json::json!({
                "kind": kind,
                "ok": true,
                "contentReady": content_ready,
                "title": request.title.clone(),
            }),
        )
    }

    /// Every companion reply goes through here so the command channel cannot be
    /// forgotten on one path: whatever was queued for this tab rides out with the
    /// next report.
    fn companion_reply(&self, kind: &str, tab_id: u64, mut body: serde_json::Value) -> Vec<u8> {
        if let Some(command) = self.take_companion_command(tab_id) {
            if let Ok(value) = serde_json::to_value(command) {
                body["command"] = value;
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
    Ok(vendors
        .iter()
        .map(|vendor| base.join(vendor).join("NativeMessagingHosts"))
        .collect())
}

/// Chrome and Edge each read their own manifest, so the same JSON goes into
/// both profile directories; writing only the first left Edge users with a
/// manifest their browser never saw.
fn install_host_manifests(directories: &[std::path::PathBuf], json: &str) -> Result<(), String> {
    if directories.is_empty() {
        return Err("Could not resolve the browser host directory".to_string());
    }
    for directory in directories {
        std::fs::create_dir_all(directory)
            .map_err(|_| "Could not create the browser host directory".to_string())?;
        std::fs::write(directory.join(format!("{HOST_FILE_NAME}.json")), json).map_err(|_| {
            "Could not write the browser host manifest. Check disk access.".to_string()
        })?;
    }
    Ok(())
}

/// On Windows the manifest file alone is never read: the host is found through a
/// per-user registry key, one per browser. macOS uses the files alone, which is
/// why the two platforms need different registration.
#[cfg(target_os = "windows")]
fn windows_host_registry_keys() -> [String; 2] {
    ["Google\\Chrome", "Microsoft\\Edge"]
        .map(|vendor| format!(r"HKCU\Software\{vendor}\NativeMessagingHosts\{HOST_FILE_NAME}"))
}

#[cfg(target_os = "windows")]
fn register_windows_hosts(manifest: &std::path::Path) -> Result<(), String> {
    for key in windows_host_registry_keys() {
        let status = std::process::Command::new("reg")
            .args([
                "add",
                &key,
                "/ve",
                "/t",
                "REG_SZ",
                "/d",
                &manifest.to_string_lossy(),
                "/f",
            ])
            .status()
            .map_err(|_| "Could not run reg.exe to register the browser host".to_string())?;
        if !status.success() {
            return Err("Windows refused the browser host registry entry".to_string());
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn unregister_windows_hosts() -> Result<(), String> {
    for key in windows_host_registry_keys() {
        // Already absent is the desired end state, so a non-zero exit is fine.
        let _ = std::process::Command::new("reg")
            .args(["delete", &key, "/f"])
            .status();
    }
    Ok(())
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
        runtime.lock().provider.provider_id = Some(provider.into());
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
        paired_as(runtime, code, None)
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
        let url = serde_json::json!({"url": "https://www.netflix.com/title/80181170"});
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
        for url in [
            "https://mail.google.com/inbox",
            "https://www.netflix.com.evil.test/title/1",
            "http://www.netflix.com/title/1",
            "file:///etc/passwd",
        ] {
            let reply = command(
                &runtime,
                &secret,
                sequence + 1,
                "reportContent",
                serde_json::json!({ "url": url }),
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
            sequence + 2,
            "reportContent",
            serde_json::json!({ "url": "https://www.netflix.com/title/80181170" }),
        );
        assert_eq!(reply["error"], "NotPaired".to_string());
    }

    #[test]
    fn navigation_stays_switched_off_while_control_playback_is_granted() {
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

        // Control is granted: the frame is authorized and answered, never
        // refused as a disabled capability.
        let reply = command(
            &runtime,
            &secret,
            sequence + 2,
            "controlPlayback",
            serde_json::json!({"url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ"}),
        );
        assert_ne!(reply["error"], "CapabilityDisabled".to_string(), "{reply}");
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
            std::path::Path::new("/bundle/movie-party-companion-host"),
            &"k".repeat(32),
        )
        .expect("manifest");
        install_host_manifests(&directories, &json).expect("installed");
        for directory in &directories {
            let path = directory.join("desktop.movieparty.companion.json");
            assert!(path.is_file(), "{}", path.display());
        }
        assert!(install_host_manifests(&[], &json).is_err());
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
                "mediaCount": 2,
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
        assert_eq!(live.media_count, 2);
        assert!(live.fullscreen);

        let ack = command(
            &runtime,
            &secret,
            sequence + 3,
            "reportPlayback",
            serde_json::json!({ "tabId": 12, "appliedCommand": id }),
        );
        assert_eq!(ack["ok"], serde_json::Value::Bool(true), "{ack}");
        assert_eq!(
            runtime.lock().companion.last_applied,
            id,
            "the page's ack settles the canonical command"
        );
        // And the observation survives a bare ack report.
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
                "tabId": tab_id,
            }),
        );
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
        reported_tab(&runtime, &secret, sequence + 1, 12);
        let seek =
            accepted_remote_command(&runtime, crate::playback::contract::PlaybackCommand::Play);
        runtime
            .companion_queue_command(seek, 99, "seek", Some(30_000))
            .expect("queued");

        let report = command(
            &runtime,
            &secret,
            sequence + 2,
            "reportPlayback",
            serde_json::json!({ "tabId": 12 }),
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

    /// A refusal names no command id, so it must settle the command the page was
    /// actually handed. Attributing it to a newer command queued behind it marked
    /// a command the page never received as refused.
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
            serde_json::json!({ "tabId": 12 }),
        );
        assert_eq!(report["command"]["action"], "play", "{report}");

        let newer =
            accepted_remote_command(&runtime, crate::playback::contract::PlaybackCommand::Pause);
        runtime
            .companion_queue_command(newer, 12, "pause", None)
            .expect("queued");

        command(
            &runtime,
            &secret,
            sequence + 3,
            "reportPlayback",
            serde_json::json!({ "tabId": 12, "commandError": "Blocked" }),
        );

        let state = runtime.lock();
        assert_eq!(
            state.playback.last_outcome(),
            Some(crate::playback::contract::CommandOutcome::Rejected),
            "the refusal settles the command the page was handed"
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
                crate::playback::contract::CommandOutcome::Rejected
            )),
            "{finished:?}"
        );
        assert!(
            !finished.iter().any(|(command, outcome)| *command == newer
                && *outcome != crate::playback::contract::CommandOutcome::Accepted),
            "the page never received the newer command, so it cannot have answered it: {finished:?}"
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
            serde_json::json!({ "tabId": 12 }),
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
            serde_json::json!({ "tabId": 12 }),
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
            serde_json::json!({ "tabId": 12, "positionMs": 95_000 }),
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
            serde_json::json!({ "tabId": 12, "commandError": "Blocked" }),
        );
        assert!(!runtime.companion_command_pending());
        assert_eq!(
            runtime.lock().companion.last_command_error.as_deref(),
            Some("Blocked")
        );

        // A command for a tab the user has left must never fire on the tab they
        // are on now.
        runtime
            .companion_queue_command(crate::playback::contract::CommandId(12), 99, "play", None)
            .expect("queued");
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
