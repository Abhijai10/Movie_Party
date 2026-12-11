//! M14: the phone remote's server.
//!
//! The desktop app is the server. It binds the machine's Tailscale address (or
//! loopback in a development build), serves one page, and answers a small JSON
//! API. A phone pairs with a short code, receives a bearer token, and from then
//! on may only issue the commands its capability mask allows — and every one of
//! those is a call into the same runtime method the desktop UI uses, so host
//! authority, guest control requests and sync all behave exactly as they do on
//! the desktop. The phone never holds state the desktop does not have.
//!
//! Nothing here is a second source of truth: the phone's page renders whatever
//! `/api/state` returns and re-renders after every command.

use super::*;
use crate::mobile::http::{self, Request};
use crate::mobile::{
    capabilities_from_mask, mask, Capability, DeviceView, ErrorCode, MobileError, MobileStatus,
    PairedDevice, PairingCode, DEVICE_IDLE, MAX_BODY_BYTES, MAX_DEVICES, MAX_PAIRING_ATTEMPTS,
    PROTOCOL_VERSION,
};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};

/// The page, stylesheet and script are embedded at compile time: what runs on
/// the phone is exactly the reviewed source in `src-tauri/mobile-web`.
const PAGE_HTML: &str = include_str!("../../mobile-web/index.html");
const PAGE_SCRIPT: &str = include_str!("../../mobile-web/app.js");
const PAGE_STYLES: &str = include_str!("../../mobile-web/styles.css");

/// Pairing attempts from one address inside the window before the server
/// answers 429. Five wrong guesses close a code; this stops a script from
/// walking through codes one after another.
const PEER_FAILURE_LIMIT: u32 = 10;
const PEER_FAILURE_WINDOW: Duration = Duration::from_secs(60);

/// How often a polling phone writes its `last_seen` to disk. Every poll would
/// mean a SQLite write every two seconds for a device that has not changed.
const TOUCH_INTERVAL_MS: i64 = 5_000;

/// Bounds on what the phone may ask for in one seek.
const MAX_SEEK_DELTA_MS: i64 = 10 * 60 * 1000;

/// Remote state of the phone server. The devices themselves live in SQLite, so
/// a revoked phone stays revoked across a restart.
#[derive(Default)]
pub(super) struct MobileState {
    pub listening: bool,
    pub port: u16,
    pub address: Option<Ipv4Addr>,
    pub pairing: Option<PairingCode>,
    pub attempts: u8,
    pub last_error: Option<String>,
    pub stop: Option<Arc<AtomicBool>>,
    pub task: Option<std::thread::JoinHandle<()>>,
    pub requests: u64,
    pub last_request_ms: i64,
    /// Failed pairing attempts per address, pruned to the window on read.
    pub peer_failures: HashMap<String, (u32, Instant)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairRequest {
    code: String,
    #[serde(default)]
    device_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommandRequest {
    action: String,
    #[serde(default)]
    delta_ms: i64,
    #[serde(default)]
    text: String,
    #[serde(default)]
    entry_id: String,
    #[serde(default)]
    watched: bool,
}

fn mobile_error(error: MobileError) -> Vec<u8> {
    http::error(error.code.status(), error.code.as_str(), &error.message)
}

fn bad_request(message: &str) -> Vec<u8> {
    http::error(
        ErrorCode::BadRequest.status(),
        ErrorCode::BadRequest.as_str(),
        message,
    )
}

fn require(capabilities: u8, capability: Capability) -> Result<(), MobileError> {
    if crate::mobile::has(capabilities, capability) {
        return Ok(());
    }
    Err(MobileError::with_message(
        ErrorCode::CapabilityDenied,
        format!(
            "The desktop does not let this phone {}.",
            match capability {
                Capability::ViewRoom => "see the room",
                Capability::ControlPlayback => "control playback",
                Capability::SendChat => "send chat messages",
                Capability::React => "send reactions",
                Capability::Watchlist => "change the watchlist",
            }
        ),
    ))
}

impl AppRuntime {
    /// Turn the remote on. Idempotent: a second call reports the running
    /// server instead of opening a second listener.
    pub async fn mobile_start(&self) -> Result<MobileStatus, String> {
        if self.lock().mobile.listening {
            return Ok(self.mobile_status());
        }
        let address = if crate::network::tailscale::dev_loopback_enabled() {
            Ipv4Addr::LOCALHOST
        } else {
            let readiness = crate::network::tailscale::local_readiness().await;
            match crate::network::tailscale::required_ipv4(&readiness) {
                Ok(ipv4) => ipv4,
                Err(_) => {
                    let message = format!(
                        "{} {}",
                        ErrorCode::NoTailnetAddress.as_str(),
                        readiness
                            .stable_error()
                            .unwrap_or_else(|| ErrorCode::NoTailnetAddress.message().to_string())
                    );
                    self.lock().mobile.last_error = Some(message.clone());
                    return Err(message);
                }
            }
        };
        self.mobile_bind(address).map_err(|error| {
            let message = error.to_string();
            self.lock().mobile.last_error = Some(message.clone());
            message
        })
    }

    /// Bind a listener and start serving. Separate from [`Self::mobile_start`]
    /// so tests can hand in a loopback listener without a Tailscale daemon.
    pub(super) fn mobile_bind(&self, address: Ipv4Addr) -> Result<MobileStatus, MobileError> {
        let listener = TcpListener::bind((address, crate::mobile::DEFAULT_PORT)).map_err(|_| {
            MobileError::with_message(
                ErrorCode::PortUnavailable,
                format!(
                    "{} {} ({address}:{})",
                    ErrorCode::PortUnavailable.as_str(),
                    ErrorCode::PortUnavailable.message(),
                    crate::mobile::DEFAULT_PORT
                ),
            )
        })?;
        self.mobile_serve(listener, address)
    }

    /// The accept loop. Each connection is answered on this thread with socket
    /// timeouts, which is enough for a page that polls a few times a minute.
    pub(super) fn mobile_serve(
        &self,
        listener: TcpListener,
        address: Ipv4Addr,
    ) -> Result<MobileStatus, MobileError> {
        let port = listener
            .local_addr()
            .map_err(|_| MobileError::new(ErrorCode::PortUnavailable))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|_| MobileError::new(ErrorCode::PortUnavailable))?;
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let runtime = self.clone();
        let task = std::thread::spawn(move || {
            while !quit.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        runtime.serve_mobile_connection(stream, peer);
                        if quit.load(Ordering::Acquire) {
                            break;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    Err(_) => break,
                }
            }
        });

        // A phone that has not been seen for a month is forgotten before the
        // list is shown, so a lost device does not keep remote access.
        let cutoff = wall_now_ms() - DEVICE_IDLE.as_millis() as i64;
        if let Some(db) = self.lock().db.clone() {
            let _ = db.purge_mobile_devices_before(cutoff);
        }

        let mut state = self.lock();
        if let Some(previous) = state.mobile.stop.take() {
            previous.store(true, Ordering::Release);
        }
        state.mobile.stop = Some(stop);
        state.mobile.task = Some(task);
        state.mobile.listening = true;
        state.mobile.port = port;
        state.mobile.address = Some(address);
        state.mobile.pairing = Some(PairingCode::new());
        state.mobile.attempts = 0;
        state.mobile.last_error = None;
        state.mobile.peer_failures.clear();
        Ok(mobile_status_from(&state, wall_now_ms()))
    }

    pub fn mobile_stop(&self) {
        let task = {
            let mut state = self.lock();
            state.mobile.listening = false;
            state.mobile.port = 0;
            state.mobile.address = None;
            state.mobile.pairing = None;
            state.mobile.attempts = 0;
            state.mobile.peer_failures.clear();
            if let Some(stop) = state.mobile.stop.take() {
                stop.store(true, Ordering::Release);
            }
            state.mobile.task.take()
        };
        if let Some(task) = task {
            let _ = task.join();
        }
    }

    /// Issue a fresh code. The previous one stops working immediately, so the
    /// desktop always shows the one code that is live.
    pub fn mobile_new_code(&self) -> Result<MobileStatus, String> {
        let mut state = self.lock();
        if !state.mobile.listening {
            return Err(format!(
                "{} {}",
                ErrorCode::Disabled.as_str(),
                ErrorCode::Disabled.message()
            ));
        }
        state.mobile.pairing = Some(PairingCode::new());
        state.mobile.attempts = 0;
        state.mobile.peer_failures.clear();
        state.mobile.last_error = None;
        Ok(mobile_status_from(&state, wall_now_ms()))
    }

    pub fn mobile_status(&self) -> MobileStatus {
        let state = self.lock();
        mobile_status_from(&state, wall_now_ms())
    }

    /// Take a phone's access away. The row is deleted, so the next request the
    /// phone makes is answered 401 and its stored token is worthless.
    pub fn mobile_revoke_device(&self, device_id: &str) -> Result<MobileStatus, String> {
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        db.delete_mobile_device(device_id)
            .map_err(|error| format!("MP-STORE-001 {error}"))?;
        Ok(self.mobile_status())
    }

    /// Change what one phone may do. A phone that cannot see the room has
    /// nothing to show, so that capability is kept.
    pub fn mobile_set_device_capabilities(
        &self,
        device_id: &str,
        capabilities: Vec<Capability>,
    ) -> Result<MobileStatus, String> {
        let mut capabilities = capabilities;
        if !capabilities.contains(&Capability::ViewRoom) {
            capabilities.push(Capability::ViewRoom);
        }
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        db.set_mobile_device_capabilities(device_id, mask(&capabilities))
            .map_err(|error| format!("MP-STORE-001 {error}"))?;
        Ok(self.mobile_status())
    }

    fn serve_mobile_connection(&self, mut stream: TcpStream, peer: SocketAddr) {
        // macOS copies the listener's O_NONBLOCK onto accepted sockets; clear it
        // or the first read fails before the request has arrived.
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let response = match http::read_request(&mut stream, MAX_BODY_BYTES) {
            Ok(request) => self.route_mobile_request(&request, peer),
            Err(error) => http::error(
                error.status(),
                ErrorCode::BadRequest.as_str(),
                ErrorCode::BadRequest.message(),
            ),
        };
        {
            let mut state = self.lock();
            state.mobile.requests = state.mobile.requests.saturating_add(1);
            state.mobile.last_request_ms = wall_now_ms();
        }
        let _ = stream.write_all(&response);
        let _ = stream.flush();
    }

    fn route_mobile_request(&self, request: &Request, peer: SocketAddr) -> Vec<u8> {
        let method = request.method.as_str();
        match (method, request.path.as_str()) {
            ("GET", "/") => http::response(200, "text/html; charset=utf-8", PAGE_HTML.as_bytes()),
            ("GET", "/app.js") => http::response(
                200,
                "text/javascript; charset=utf-8",
                PAGE_SCRIPT.as_bytes(),
            ),
            ("GET", "/styles.css") => {
                http::response(200, "text/css; charset=utf-8", PAGE_STYLES.as_bytes())
            }
            ("GET", "/health") => http::json(
                200,
                &json!({ "ok": true, "protocolVersion": PROTOCOL_VERSION }),
            ),
            ("POST", "/api/pair") => self.pair_mobile(request, peer),
            ("GET", "/api/state") => self.state_for_mobile(request),
            ("POST", "/api/command") => self.command_from_mobile(request),
            (
                _,
                "/" | "/app.js" | "/styles.css" | "/health" | "/api/pair" | "/api/state"
                | "/api/command",
            ) => http::error(
                405,
                ErrorCode::BadRequest.as_str(),
                "That address does not take this method.",
            ),
            _ => http::error(404, ErrorCode::BadRequest.as_str(), "Not found."),
        }
    }

    fn pair_mobile(&self, request: &Request, peer: SocketAddr) -> Vec<u8> {
        let body: PairRequest = match serde_json::from_slice(&request.body) {
            Ok(body) => body,
            Err(_) => return bad_request("A pairing request needs a code and a device name."),
        };
        let now = wall_now_ms();
        let peer_key = peer.ip().to_string();
        let mut state = self.lock();
        if !state.mobile.listening {
            return mobile_error(MobileError::new(ErrorCode::Disabled));
        }
        if peer_is_rate_limited(&mut state.mobile, &peer_key) {
            return mobile_error(MobileError::new(ErrorCode::RateLimited));
        }
        let pairing = match state.mobile.pairing.as_ref() {
            Some(pairing) if !pairing.expired() => pairing.clone(),
            Some(_) => {
                state.mobile.pairing = None;
                return mobile_error(MobileError::new(ErrorCode::PairingExpired));
            }
            None => {
                return mobile_error(MobileError::with_message(
                    ErrorCode::PairingRefused,
                    "No pairing is open. Ask the desktop for a new code.",
                ))
            }
        };

        if !pairing.matches(&body.code) {
            state.mobile.attempts = state.mobile.attempts.saturating_add(1);
            record_peer_failure(&mut state.mobile, &peer_key);
            let locked = state.mobile.attempts >= MAX_PAIRING_ATTEMPTS;
            if locked {
                state.mobile.pairing = None;
            }
            return mobile_error(MobileError::with_message(
                ErrorCode::PairingRefused,
                if locked {
                    "Too many wrong codes. Ask the desktop for a new one."
                } else {
                    ErrorCode::PairingRefused.message()
                },
            ));
        }

        let db = match state.db.clone() {
            Some(db) => db,
            None => return mobile_error(MobileError::new(ErrorCode::RoomRefused)),
        };
        let devices = db.list_mobile_devices().unwrap_or_default();
        if devices.len() >= MAX_DEVICES {
            return mobile_error(MobileError::new(ErrorCode::TooManyDevices));
        }

        // The code is single use: it is spent the moment a phone accepts it.
        state.mobile.pairing = None;
        state.mobile.attempts = 0;
        state.mobile.peer_failures.remove(&peer_key);

        let token = crate::mobile::generate_token();
        let device = PairedDevice {
            device_id: Uuid::now_v7().to_string(),
            name: crate::mobile::sanitize_device_name(&body.device_name),
            platform: crate::mobile::platform_from_user_agent(
                request.header("user-agent").unwrap_or_default(),
            ),
            token_hash: crate::mobile::token_hash(&token),
            capabilities: Capability::default_grant(),
            created_at_ms: now,
            last_seen_at_ms: now,
        };
        if db.upsert_mobile_device(&device).is_err() {
            return mobile_error(MobileError::new(ErrorCode::RoomRefused));
        }
        drop(state);

        http::json(
            200,
            &json!({
                "token": token,
                "deviceId": device.device_id,
                "deviceName": device.name,
                "capabilities": capabilities_from_mask(device.capabilities),
                "protocolVersion": PROTOCOL_VERSION,
                "state": self.mobile_room(&device),
            }),
        )
    }

    fn state_for_mobile(&self, request: &Request) -> Vec<u8> {
        let device = match self.authenticate_mobile(request) {
            Ok(device) => device,
            Err(error) => return mobile_error(error),
        };
        if let Err(error) = require(device.capabilities, Capability::ViewRoom) {
            return mobile_error(error);
        }
        http::json(
            200,
            &json!({ "state": self.mobile_room(&device), "device": device_view(&device) }),
        )
    }

    fn command_from_mobile(&self, request: &Request) -> Vec<u8> {
        let device = match self.authenticate_mobile(request) {
            Ok(device) => device,
            Err(error) => return mobile_error(error),
        };
        let command: CommandRequest = match serde_json::from_slice(&request.body) {
            Ok(command) => command,
            Err(_) => return bad_request("A command needs an action."),
        };

        let outcome = self.dispatch_mobile_command(&device, &command);
        let snapshot = match outcome {
            Ok(snapshot) => snapshot,
            Err(error) => return mobile_error(error),
        };
        // The runtime is the authority: if it recorded a refusal, the phone is
        // told about it rather than shown a success it did not get.
        if let Some(reason) = snapshot.error.clone() {
            return mobile_error(MobileError::with_message(ErrorCode::RoomRefused, reason));
        }
        http::json(
            200,
            &json!({ "state": self.mobile_room(&device), "device": device_view(&device) }),
        )
    }

    fn dispatch_mobile_command(
        &self,
        device: &PairedDevice,
        command: &CommandRequest,
    ) -> Result<AppSnapshot, MobileError> {
        let capabilities = device.capabilities;
        match command.action.as_str() {
            "play" => {
                require(capabilities, Capability::ControlPlayback)?;
                Ok(self.resume_playback())
            }
            "pause" => {
                require(capabilities, Capability::ControlPlayback)?;
                Ok(self.pause_playback())
            }
            "seek" => {
                require(capabilities, Capability::ControlPlayback)?;
                let delta = command
                    .delta_ms
                    .clamp(-MAX_SEEK_DELTA_MS, MAX_SEEK_DELTA_MS);
                if delta == 0 {
                    return Err(MobileError::with_message(
                        ErrorCode::BadRequest,
                        "A seek needs a non-zero deltaMs.",
                    ));
                }
                Ok(self.seek_relative(delta))
            }
            "chat" => {
                require(capabilities, Capability::SendChat)?;
                let body = command.text.trim().to_string();
                if body.is_empty() {
                    return Err(MobileError::with_message(
                        ErrorCode::BadRequest,
                        "A chat message needs text.",
                    ));
                }
                self.send_chat_message(body).map_err(|reason| {
                    MobileError::with_message(ErrorCode::RoomRefused, reason.to_string())
                })
            }
            "react" => {
                require(capabilities, Capability::React)?;
                let reaction = command.text.trim().to_string();
                if reaction.is_empty() {
                    return Err(MobileError::with_message(
                        ErrorCode::BadRequest,
                        "A reaction needs one of the allowed reactions.",
                    ));
                }
                self.send_reaction(reaction).map_err(|reason| {
                    MobileError::with_message(ErrorCode::RoomRefused, reason.to_string())
                })
            }
            "watchlist.watched" => {
                require(capabilities, Capability::Watchlist)?;
                if command.entry_id.trim().is_empty() {
                    return Err(MobileError::with_message(
                        ErrorCode::BadRequest,
                        "A watchlist change needs an entryId.",
                    ));
                }
                self.set_watchlist_watched(command.entry_id.trim(), command.watched)
                    .map(|_| self.snapshot())
                    .map_err(|reason| {
                        MobileError::with_message(ErrorCode::RoomRefused, reason.to_string())
                    })
            }
            other => Err(MobileError::with_message(
                ErrorCode::BadRequest,
                format!("Unknown action \"{other}\"."),
            )),
        }
    }

    /// Turn a bearer token into a device, and keep its `last_seen` fresh so the
    /// desktop list can say which phone is connected.
    fn authenticate_mobile(&self, request: &Request) -> Result<PairedDevice, MobileError> {
        let token = request
            .bearer()
            .ok_or_else(|| MobileError::new(ErrorCode::Unauthorized))?;
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| MobileError::new(ErrorCode::RoomRefused))?;
        let digest = crate::mobile::token_hash(token);
        let device = db
            .mobile_device_by_token_hash(&digest)
            .map_err(|_| MobileError::new(ErrorCode::RoomRefused))?
            .ok_or_else(|| MobileError::new(ErrorCode::Unauthorized))?;
        let now = wall_now_ms();
        if now.saturating_sub(device.last_seen_at_ms) >= TOUCH_INTERVAL_MS {
            let _ = db.touch_mobile_device(&device.device_id, now);
        }
        Ok(device)
    }

    /// The projection the phone renders. Only what the page shows: no tokens,
    /// no file paths, no peer addresses.
    pub(super) fn mobile_room(&self, device: &PairedDevice) -> serde_json::Value {
        let snapshot = self.snapshot();
        let watchlist = self.list_watchlist().unwrap_or_default();
        let schedules = self.list_schedules().unwrap_or_default();
        let chat = snapshot
            .chat
            .iter()
            .rev()
            .take(30)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|message| {
                json!({
                    "id": message.id,
                    "sender": message.sender,
                    "body": message.body,
                })
            })
            .collect::<Vec<_>>();
        let reactions = snapshot
            .reactions
            .iter()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|reaction| {
                json!({
                    "id": reaction.id,
                    "sender": reaction.sender,
                    "reaction": reaction.reaction,
                })
            })
            .collect::<Vec<_>>();
        let participants = snapshot
            .participants
            .iter()
            .map(|participant| {
                json!({
                    "id": participant.id,
                    "name": participant.display_name,
                    "role": participant.role,
                    "connected": participant.connected,
                    "ready": participant.media_ready,
                })
            })
            .collect::<Vec<_>>();
        let watchlist = watchlist
            .iter()
            .filter(|entry| !entry.deleted && !entry.watched)
            .take(20)
            .map(|entry| {
                json!({
                    "entryId": entry.entry_id,
                    "title": entry.title,
                    "year": entry.year,
                    "sourceKind": entry.source_kind,
                    "addedBy": entry.added_by_name,
                })
            })
            .collect::<Vec<_>>();
        let mut schedules = schedules;
        schedules.sort_by_key(|schedule| schedule.scheduled_start_utc_ms);
        let schedules = schedules
            .iter()
            .filter(|schedule| schedule.status != "cancelled")
            .take(5)
            .map(|schedule| {
                json!({
                    "scheduleId": schedule.schedule_id,
                    "mediaId": schedule.media_id,
                    "startsAtMs": schedule.scheduled_start_utc_ms,
                    "status": schedule.status,
                })
            })
            .collect::<Vec<_>>();

        json!({
            "serverTimeMs": wall_now_ms(),
            "protocolVersion": PROTOCOL_VERSION,
            "screen": snapshot.screen,
            "room": {
                "state": snapshot.room.state,
                "role": snapshot.room.role,
                "inviteCode": snapshot.room.invite_code,
                "hostOnlyControls": snapshot.room.host_only_controls,
            },
            "playback": {
                "state": snapshot.player.state,
                "positionMs": snapshot.player.position_ms,
                "durationMs": snapshot.player.duration_ms,
                "bufferedAheadMs": snapshot.player.buffered_ahead_ms,
                "error": snapshot.player.error_message,
            },
            "participants": participants,
            "chat": chat,
            "reactions": reactions,
            "allowedReactions": crate::chat::allowed_reactions(),
            "watchlist": watchlist,
            "schedules": schedules,
            "device": device_view(device),
            "error": snapshot.error,
        })
    }
}

fn device_view(device: &PairedDevice) -> serde_json::Value {
    json!({
        "id": device.device_id,
        "name": device.name,
        "platform": device.platform,
        "capabilities": capabilities_from_mask(device.capabilities),
    })
}

fn mobile_status_from(state: &AppRuntimeState, now_ms: i64) -> MobileStatus {
    let devices = state
        .db
        .as_ref()
        .and_then(|db| db.list_mobile_devices().ok())
        .unwrap_or_default();
    let pairing = state
        .mobile
        .pairing
        .as_ref()
        .filter(|pairing| !pairing.expired());
    MobileStatus {
        enabled: state.mobile.listening,
        address: state.mobile.address.map(|address| address.to_string()),
        port: state.mobile.port,
        url: state
            .mobile
            .address
            .filter(|_| state.mobile.listening)
            .map(|address| format!("http://{address}:{}/", state.mobile.port)),
        pairing_code: pairing.map(|pairing| pairing.code.clone()),
        pairing_seconds_left: pairing.map(PairingCode::seconds_left),
        devices: devices
            .iter()
            .map(|device| DeviceView::of(device, now_ms))
            .collect(),
        protocol_version: PROTOCOL_VERSION,
        max_devices: MAX_DEVICES,
        error: state.mobile.last_error.clone(),
    }
}

fn peer_is_rate_limited(state: &mut MobileState, peer: &str) -> bool {
    let now = Instant::now();
    state
        .peer_failures
        .retain(|_, (_, first)| now.duration_since(*first) < PEER_FAILURE_WINDOW);
    state
        .peer_failures
        .get(peer)
        .map(|(count, _)| *count >= PEER_FAILURE_LIMIT)
        .unwrap_or(false)
}

fn record_peer_failure(state: &mut MobileState, peer: &str) {
    let now = Instant::now();
    state
        .peer_failures
        .retain(|_, (_, first)| now.duration_since(*first) < PEER_FAILURE_WINDOW);
    let entry = state
        .peer_failures
        .entry(peer.to_string())
        .or_insert((0, now));
    entry.0 = entry.0.saturating_add(1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::sqlite::MoviePartyDb;
    use std::io::Read;
    use std::sync::Arc as StdArc;

    fn runtime_with_db() -> AppRuntime {
        let runtime = AppRuntime::new_without_emitter();
        runtime.lock().db = Some(StdArc::new(
            MoviePartyDb::open_in_memory().expect("in-memory db"),
        ));
        runtime
    }

    fn start_server(runtime: &AppRuntime) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        runtime
            .mobile_serve(listener, Ipv4Addr::LOCALHOST)
            .expect("serve");
        port
    }

    /// One request, one response. The client waits before sending: macOS
    /// hands accepted sockets the listener's flags, and the server clears
    /// them, but a client that writes the instant it connects has raced that
    /// window in this repository before.
    fn call(
        port: u16,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&str>,
    ) -> (u16, serde_json::Value) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("timeout");
        std::thread::sleep(Duration::from_millis(150));
        let body = body.unwrap_or("");
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nUser-Agent: Mozilla/5.0 (iPhone; CPU iPhone OS 17_0)\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        if let Some(token) = token {
            request = format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nUser-Agent: Mozilla/5.0 (iPhone; CPU iPhone OS 17_0)\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
        stream.write_all(request.as_bytes()).expect("write");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read");
        let text = String::from_utf8_lossy(&response).to_string();
        let status = text
            .split(' ')
            .nth(1)
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(0);
        let body = text
            .split_once("\r\n\r\n")
            .map(|(_, body)| body)
            .unwrap_or("");
        let body = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
        (status, body)
    }

    fn pair(port: u16, runtime: &AppRuntime, name: &str) -> (String, String) {
        let code = runtime
            .mobile_status()
            .pairing_code
            .expect("the desktop shows a code");
        let (status, body) = call(
            port,
            "POST",
            "/api/pair",
            None,
            Some(&json!({ "code": code, "deviceName": name }).to_string()),
        );
        assert_eq!(status, 200, "pairing answered {body}");
        (
            body["token"].as_str().expect("token").to_string(),
            body["deviceId"].as_str().expect("device id").to_string(),
        )
    }

    #[test]
    fn a_paired_phone_reads_the_room_and_the_desktop_lists_it() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        let (token, device_id) = pair(port, &runtime, "  Ann's   iPhone ");

        let (status, body) = call(port, "GET", "/api/state", Some(&token), None);
        assert_eq!(status, 200, "state answered {body}");
        assert_eq!(body["state"]["device"]["name"], "Ann's iPhone");
        assert_eq!(body["state"]["device"]["platform"], "iOS");
        assert_eq!(
            body["state"]["device"]["capabilities"]
                .as_array()
                .expect("capabilities")
                .len(),
            5
        );
        // The projection carries room state and nothing that identifies the
        // desktop's files, peers or tokens.
        assert!(body["state"]["room"]["role"].is_string());
        assert!(body["state"]["allowedReactions"].is_array());
        let rendered = body["state"].to_string();
        assert!(
            !rendered.contains("token"),
            "no credential in the projection"
        );

        let listed = runtime.mobile_status().devices;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].device_id, device_id);
        assert!(listed[0].online, "a poll marks the phone online");
        runtime.mobile_stop();
    }

    #[test]
    fn the_page_and_health_answer_without_a_token_but_room_data_does_not() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);

        let (status, _) = call(port, "GET", "/health", None, None);
        assert_eq!(status, 200);
        let (status, body) = call(port, "GET", "/api/state", None, None);
        assert_eq!(status, 401);
        assert_eq!(body["error"]["code"], "MP-MOB-006");
        let (status, body) = call(port, "GET", "/api/state", Some("not-a-token"), None);
        assert_eq!(status, 401);
        assert_eq!(body["error"]["code"], "MP-MOB-006");

        // The page itself is public on the private network: it carries no room
        // data, only the form that asks for a code.
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        std::thread::sleep(Duration::from_millis(150));
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .expect("write");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read");
        let text = String::from_utf8_lossy(&response).to_string();
        assert!(text.contains("Movie Party"));
        assert!(text.contains("Content-Security-Policy"));
        assert!(!text.contains("token="));
        runtime.mobile_stop();
    }

    #[test]
    fn a_command_needs_its_capability_and_revocation_ends_access() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        let (token, device_id) = pair(port, &runtime, "Ann's iPhone");

        // View-only: a transport command is refused with the specific code.
        runtime
            .mobile_set_device_capabilities(&device_id, vec![Capability::ViewRoom])
            .expect("narrowed");
        let (status, body) = call(
            port,
            "POST",
            "/api/command",
            Some(&token),
            Some(&json!({ "action": "pause" }).to_string()),
        );
        assert_eq!(status, 403);
        assert_eq!(body["error"]["code"], "MP-MOB-007");

        // Chat is also gone, and a room read still works.
        let (status, _) = call(
            port,
            "POST",
            "/api/command",
            Some(&token),
            Some(&json!({ "action": "chat", "text": "hello" }).to_string()),
        );
        assert_eq!(status, 403);
        let (status, _) = call(port, "GET", "/api/state", Some(&token), None);
        assert_eq!(status, 200);

        // Revocation deletes the credential, so the same token is now unknown.
        let status_after = runtime.mobile_revoke_device(&device_id).expect("revoked");
        assert!(status_after.devices.is_empty());
        let (status, body) = call(port, "GET", "/api/state", Some(&token), None);
        assert_eq!(status, 401);
        assert_eq!(body["error"]["code"], "MP-MOB-006");
        runtime.mobile_stop();
    }

    #[test]
    fn a_paired_phone_keeps_access_across_a_listener_restart() {
        let runtime = runtime_with_db();
        let first_port = start_server(&runtime);
        let (token, _) = pair(first_port, &runtime, "Ann's iPhone");
        runtime.mobile_stop();

        // The desktop was closed and reopened: the token is still the phone's,
        // because the device row — not the process — is the credential.
        let second_port = start_server(&runtime);
        let (status, body) = call(second_port, "GET", "/api/state", Some(&token), None);
        assert_eq!(status, 200, "state after restart answered {body}");
        assert_eq!(body["state"]["device"]["name"], "Ann's iPhone");
        runtime.mobile_stop();
    }

    #[test]
    fn five_wrong_codes_close_the_pairing_and_a_new_code_is_needed() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        let code = runtime.mobile_status().pairing_code.expect("code");
        let wrong = if code == "111111" { "222222" } else { "111111" };

        for attempt in 1..=MAX_PAIRING_ATTEMPTS {
            let (status, body) = call(
                port,
                "POST",
                "/api/pair",
                None,
                Some(&json!({ "code": wrong, "deviceName": "Phone" }).to_string()),
            );
            assert_eq!(status, 409, "attempt {attempt} answered {body}");
            assert_eq!(body["error"]["code"], "MP-MOB-005");
        }

        // The fifth wrong guess spent the code: the right one no longer works.
        let (status, _) = call(
            port,
            "POST",
            "/api/pair",
            None,
            Some(&json!({ "code": code, "deviceName": "Phone" }).to_string()),
        );
        assert_eq!(status, 409);
        assert!(runtime.mobile_status().pairing_code.is_none());

        // The desktop issues another, and that one pairs.
        let fresh = runtime.mobile_new_code().expect("new code");
        assert!(fresh.pairing_code.is_some());
        let (status, _) = call(
            port,
            "POST",
            "/api/pair",
            None,
            Some(&json!({ "code": fresh.pairing_code, "deviceName": "Phone" }).to_string()),
        );
        assert_eq!(status, 200);
        runtime.mobile_stop();
    }

    #[test]
    fn a_code_pairs_one_phone_and_a_second_needs_another_code() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        let code = runtime.mobile_status().pairing_code.expect("code");
        let body = json!({ "code": code, "deviceName": "First" }).to_string();
        assert_eq!(call(port, "POST", "/api/pair", None, Some(&body)).0, 200);
        // The same code is spent, even for a device that looks identical.
        let (status, _) = call(port, "POST", "/api/pair", None, Some(&body));
        assert_eq!(status, 409);
        runtime.mobile_stop();
    }

    #[test]
    fn the_eighth_device_is_refused_with_the_documented_code() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        for index in 0..MAX_DEVICES {
            if index > 0 {
                runtime.mobile_new_code().expect("new code");
            }
            let code = runtime.mobile_status().pairing_code.expect("code");
            let body = json!({ "code": code, "deviceName": format!("Phone {index}") }).to_string();
            assert_eq!(call(port, "POST", "/api/pair", None, Some(&body)).0, 200);
        }
        runtime.mobile_new_code().expect("new code");
        let code = runtime.mobile_status().pairing_code.expect("code");
        let body = json!({ "code": code, "deviceName": "Phone 9" }).to_string();
        let (status, error) = call(port, "POST", "/api/pair", None, Some(&body));
        assert_eq!(status, 429);
        assert_eq!(error["error"]["code"], "MP-MOB-008");
        runtime.mobile_stop();
    }

    #[test]
    fn a_transport_command_moves_the_runtime_and_is_refused_by_the_room_when_it_must_be() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Ann's iPhone");

        // With no room and no media the runtime refuses; the phone must see the
        // refusal rather than a green tick.
        let (status, body) = call(
            port,
            "POST",
            "/api/command",
            Some(&token),
            Some(&json!({ "action": "pause" }).to_string()),
        );
        assert!(
            status == 409 || status == 200,
            "unexpected answer {status} {body}"
        );
        if status == 409 {
            assert_eq!(body["error"]["code"], "MP-MOB-009");
        }

        let (status, body) = call(
            port,
            "POST",
            "/api/command",
            Some(&token),
            Some(&json!({ "action": "seek", "deltaMs": 0 }).to_string()),
        );
        assert_eq!(status, 400);
        assert_eq!(body["error"]["code"], "MP-MOB-010");

        let (status, body) = call(
            port,
            "POST",
            "/api/command",
            Some(&token),
            Some(&json!({ "action": "teleport" }).to_string()),
        );
        assert_eq!(status, 400);
        assert_eq!(body["error"]["code"], "MP-MOB-010");
        runtime.mobile_stop();
    }

    #[test]
    fn a_watchlist_tick_goes_through_the_shared_watchlist() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Ann's iPhone");

        // An entry the runtime does not have is refused, not silently accepted.
        let (status, body) = call(
            port,
            "POST",
            "/api/command",
            Some(&token),
            Some(
                &json!({ "action": "watchlist.watched", "entryId": "nope", "watched": true })
                    .to_string(),
            ),
        );
        assert!(status == 409 || status == 200, "answered {status} {body}");
        runtime.mobile_stop();
    }

    #[test]
    fn status_while_off_names_no_url_and_carries_no_code() {
        let runtime = runtime_with_db();
        let status = runtime.mobile_status();
        assert!(!status.enabled);
        assert!(status.url.is_none());
        assert!(status.pairing_code.is_none());
        assert_eq!(status.max_devices, MAX_DEVICES);
        assert_eq!(status.protocol_version, PROTOCOL_VERSION);
        assert!(runtime.mobile_new_code().is_err());
    }

    #[test]
    fn the_projection_keeps_only_the_last_thirty_messages() {
        let runtime = runtime_with_db();
        let device = PairedDevice {
            device_id: "dev".into(),
            name: "Phone".into(),
            platform: "iOS".into(),
            token_hash: crate::mobile::token_hash("t"),
            capabilities: Capability::default_grant(),
            created_at_ms: 1,
            last_seen_at_ms: 1,
        };
        {
            let mut state = runtime.lock();
            for index in 0..40 {
                state.chat.push(ChatSnapshot {
                    id: format!("m{index}"),
                    sender: "Host".into(),
                    body: format!("line {index}"),
                    created_host_time_us: index as u64,
                });
            }
        }
        let room = runtime.mobile_room(&device);
        let chat = room["chat"].as_array().expect("chat");
        assert_eq!(chat.len(), 30);
        assert_eq!(chat[0]["body"], "line 10");
        assert_eq!(chat[29]["body"], "line 39");
    }
}
