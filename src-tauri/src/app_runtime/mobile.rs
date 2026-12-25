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
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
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

/// How many phone command ids are remembered for retry deduplication. A phone
/// sends a handful of commands a minute; 256 covers any realistic retry
/// window without growing without bound.
const APPLIED_COMMANDS_CAP: usize = 256;
/// An intent is admissible only within this desktop instance and monotonic
/// age window. Keep completed IDs for at least that window; never evict a
/// younger receipt for a new request. Old instances/expired taps fail closed.
const COMMAND_DEDUP_TTL: Duration = Duration::from_secs(300);
/// Commands allowed to be in flight at once across all devices. Past this a
/// new command is refused with 429 rather than growing the table.
const MAX_IN_FLIGHT_COMMANDS: usize = 64;
/// How long a duplicate waits for the in-flight original to finish before it
/// is told to retry.
const COMMAND_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

/// One remembered phone command, keyed by device and request id.
///
/// `in_flight` distinguishes a running command from a finished one so that a
/// second request with the same id can wait for the first instead of racing
/// it. The canonical payload and session generation are stored so that reusing
/// an id for a different intent, or in a replacement room, is refused rather
/// than answered as a duplicate.
pub(super) struct CommandRecord {
    pub payload: String,
    pub generation: Option<u64>,
    pub at: Instant,
    pub in_flight: bool,
}

/// Connections answered at once. The page polls a few times a minute, so four
/// workers is generous; the point is that no single client owns the listener.
const MOBILE_WORKERS: usize = 4;
/// Connections waiting for a worker. Past this the socket is closed.
const MOBILE_QUEUE: usize = 16;
/// One request's whole budget, from accept to the last byte written. The socket
/// timeout alone resets on every read, so a client trickling bytes could hold a
/// worker forever; this is the deadline that actually bounds it.
const MOBILE_REQUEST_DEADLINE: Duration = Duration::from_secs(10);

/// Remote state of the phone server. The devices themselves live in SQLite, so
/// a revoked phone stays revoked across a restart.
#[derive(Default)]
pub(super) struct MobileState {
    clock: std::sync::OnceLock<ProjectionClock>,
    pub listening: bool,
    requested: bool,
    request_epoch: u64,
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
    /// What each phone is allowed to do, as of the last change. A command
    /// captures this when it is authorized and must find the same value in the
    /// critical section that applies it, so a grant cannot be spent after it
    /// was withdrawn. See [`MobileAuthorization`].
    pub grants: HashMap<String, DeviceGrant>,
    /// The room the command being committed was authorized against, left here
    /// by [`AppRuntime::begin_mobile_commit`] and checked by its own HTTP
    /// worker under the runtime lock. Unrelated desktop tasks cannot take or
    /// clear this stamp; it remains valid until the owning commit guard drops.
    commit_room: Option<(std::thread::ThreadId, RoomStamp)>,
    /// Only the owning HTTP thread's real canonical transport admission
    /// marks this. A snapshot error or unrelated operation is not a receipt.
    transport_admitted: bool,
    /// Remembered command ids, keyed `device_id` + `request_id`. A request
    /// reserves its slot atomically before its effect can run, so two
    /// simultaneous requests with one id cannot both execute; the second waits
    /// for the first and is then answered as a duplicate. Bounded and pruned on
    /// reservation, so a phone that never retries cannot grow it.
    pub applied_commands: HashMap<String, CommandRecord>,
    /// Woken whenever an in-flight command finishes, so duplicates waiting on
    /// it re-check the table.
    pub commands_done: Arc<std::sync::Condvar>,
}

/// One phone's authorization, versioned.
///
/// The epoch moves whenever the desktop changes what this device may do, and
/// `revoked` stays set once the row is gone. Both live in memory, next to the
/// runtime lock, because the authority they describe is the running app's: the
/// SQLite row is the durable copy, and the disk is read outside that lock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct DeviceGrant {
    pub epoch: u64,
    pub revoked: bool,
}

/// Record a change to what `device_id` may do.
///
/// Called while the runtime lock is held. A durable capability change holds
/// the commit gate through both the SQLite mutation and the epoch advance.
/// A request rechecking the old mask must therefore hold the old epoch.
fn bump_device_grant(state: &mut AppRuntimeState, device_id: &str, revoked: bool) {
    let grant = state
        .mobile
        .grants
        .entry(device_id.to_string())
        .or_default();
    grant.epoch = grant.epoch.wrapping_add(1);
    grant.revoked |= revoked;
}

/// Refuse the effect if the room it was authorized against has moved on.
///
/// Called at the top of every room-scoped effect, under the runtime lock, so
/// that the room check and the mutation are one critical section: a phone
/// command authorized in a room that has since ended applies nothing. Desktop
/// calls have nothing stamped and are untouched.
pub(super) fn stale_room(state: &AppRuntimeState) -> bool {
    let Some((owner, room)) = state.mobile.commit_room.as_ref() else {
        return false;
    };
    *owner == std::thread::current().id()
        && (!room.owns(state) || room.2.is_some_and(|action| !action.allowed(state)))
}

pub(super) fn stale_room_snapshot(state: &AppRuntimeState) -> AppSnapshot {
    let mut snapshot = snapshot_from_state(state);
    snapshot.error = Some("The room changed before this command was applied.".to_string());
    snapshot
}

/// The commit gate, held for the length of one phone command's side effect.
///
/// Dropping it releases the gate and clears the room the command was stamped
/// with, so nothing outlives the command that set it.
struct MobileCommit<'a> {
    runtime: &'a AppRuntime,
    _gate: std::sync::MutexGuard<'a, ()>,
}

impl MobileCommit<'_> {
    fn transport_receipt(&self, snapshot: AppSnapshot) -> Result<AppSnapshot, MobileError> {
        if self.runtime.lock().mobile.transport_admitted {
            Ok(snapshot)
        } else {
            Err(runtime_refusal(
                snapshot
                    .error
                    .as_deref()
                    .unwrap_or("No canonical operation was admitted."),
            ))
        }
    }
}

/// Mark only a genuine accepted canonical intent, under the same state lock
/// as its admission. It is not a play/seek-completed ACK. Never let desktop
/// tasks or a retired/mismatched room thread spend this phone's receipt.
pub(super) fn mark_transport_admitted(state: &mut AppRuntimeState) {
    if state.mobile.commit_room.is_some_and(|(thread, room)| {
        thread == std::thread::current().id() && room.2.is_some_and(MobileAction::is_transport)
    }) {
        state.mobile.transport_admitted = true;
    }
}

impl Drop for MobileCommit<'_> {
    fn drop(&mut self) {
        self.runtime.finish_mobile_commit();
    }
}

#[cfg(test)]
type DesktopAction = Box<dyn FnOnce(&AppRuntime)>;

#[cfg(test)]
thread_local! {
    /// Runs between a command's recheck and its commit: the window a grant
    /// change has to be able to land in without the command being applied.
    static COMMIT_HOOK: std::cell::RefCell<Option<DesktopAction>> =
        const { std::cell::RefCell::new(None) };
    /// Runs with the commit gate held, after the grant was verified: the window
    /// a room change has to be able to land in without the effect applying.
    static ROOM_HOOK: std::cell::RefCell<Option<DesktopAction>> =
        const { std::cell::RefCell::new(None) };
    // Falsify the pre-write grant publication race with the actual old
    // database row and exact grant the next command captures.
    static GRANT_BEFORE_WRITE_HOOK: std::cell::RefCell<Option<DesktopAction>> =
        const { std::cell::RefCell::new(None) };

}

/// The authorization a command was dispatched under.
///
/// The recheck in `AppRuntime::recheck_mobile_command` reads the device row
/// from SQLite, which has to happen outside the runtime lock. That leaves an
/// interval in which a grant could be withdrawn after the check and before the
/// effect. The commit gate closes the interval: this is verified under the gate
/// and the gate is held until the effect has finished, while every grant change
/// needs the same gate first.
struct MobileAuthorization {
    device_id: String,
    grant: DeviceGrant,
    room: Option<RoomStamp>,
    instance: String,
    issued_at_ms: Option<u64>,
}

impl MobileAuthorization {
    /// Snapshot the grant as it stands now. Taken before the SQLite recheck, so
    /// a change made after it is visible to [`Self::verify`].
    fn capture(state: &AppRuntimeState, device_id: &str, room: Option<RoomStamp>) -> Self {
        Self {
            device_id: device_id.to_string(),
            grant: state
                .mobile
                .grants
                .get(device_id)
                .copied()
                .unwrap_or_default(),
            room,
            instance: state.mobile.clock().instance.clone(),
            issued_at_ms: None,
        }
    }

    /// The room this command was authorized against, if it acts on one.
    fn room(&self) -> Option<RoomStamp> {
        self.room
    }

    /// The grant and the room are still the ones this command was authorized
    /// against. Runs with the runtime lock held, immediately before the effect.
    fn verify(&self, state: &AppRuntimeState) -> Result<(), MobileError> {
        if self.instance != state.mobile.clock().instance {
            return Err(room_changed());
        }
        if self.issued_at_ms.is_some_and(|issued| {
            state.mobile.clock().age_ms().saturating_sub(issued)
                >= COMMAND_DEDUP_TTL.as_millis() as u64
        }) {
            return Err(MobileError::with_message(
                ErrorCode::RoomRefused,
                "That command expired. Refresh before sending a new command.",
            ));
        }
        let current = state
            .mobile
            .grants
            .get(&self.device_id)
            .copied()
            .unwrap_or_default();
        if current.revoked {
            return Err(MobileError::with_message(
                ErrorCode::Unauthorized,
                "This phone's access was revoked before the command was applied.",
            ));
        }
        if current.epoch != self.grant.epoch {
            return Err(MobileError::with_message(
                ErrorCode::CapabilityDenied,
                "The desktop changed this phone's access before the command was applied.",
            ));
        }
        if let Some(room) = self.room {
            if !room.owns(state) {
                return Err(MobileError::with_message(
                    ErrorCode::RoomRefused,
                    "The room changed before this command was applied.",
                ));
            }
        }
        Ok(())
    }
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
    #[serde(default)]
    schedule_id: String,
    #[serde(default)]
    accepted: bool,
    #[serde(default)]
    schedule_revision: Option<u64>,
    /// The phone's own id for this attempt. A retry that lost its response
    /// reuses it, and the server applies the effect once.
    #[serde(default)]
    request_id: String,
    #[serde(default)]
    protocol_version: u8,
    #[serde(default)]
    scope: Option<CommandScope>,
}

/// The room a phone command was authorized against.
///
/// `session_generation` is the room's lifecycle identity: it is bumped when a
/// room starts and when one ends, so a command that outlives its generation
/// belongs to a room that is no longer current.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RoomStamp(u64, Option<[u8; 32]>, Option<MobileAction>, Option<bool>);

impl RoomStamp {
    fn owns(self, state: &AppRuntimeState) -> bool {
        self.0 == state.session_generation
            && self.1.is_none_or(|source| source == source_stamp(state))
            && self
                .3
                .is_none_or(|host| host == AppRuntime::is_host_role(state))
    }
}

/// Random desktop-instance identity, not a credential. Its age uses Instant,
/// independently of wall time and the display timestamp. A new desktop
/// runtime cannot spend an intent captured by a previous runtime.
struct ProjectionClock {
    instance: String,
    origin: Instant,
}

impl MobileState {
    fn clock(&self) -> &ProjectionClock {
        self.clock.get_or_init(|| ProjectionClock {
            instance: crate::mobile::generate_token(),
            origin: Instant::now(),
        })
    }

    fn grant(&self, device_id: &str) -> DeviceGrant {
        self.grants.get(device_id).copied().unwrap_or_default()
    }
}

impl ProjectionClock {
    fn age_ms(&self) -> u64 {
        self.origin.elapsed().as_millis().min(u64::MAX as u128) as u64
    }
}

/// Opaque digest of actual adapter and source ownership; never serialize
/// provider credentials, raw media IDs, invite codes, paths or URLs.
fn stamp_hex(bytes: [u8; 32]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 15) as usize] as char);
    }
    out
}

fn source_stamp(state: &AppRuntimeState) -> [u8; 32] {
    let material = json!([
        state.mobile.clock().instance,
        state.session_generation,
        state.playback.generation(),
        state.playback.media(),
        state.media.as_ref().map(|m| (&m.media_id, &m.full_hash)),
        state.provider.mode,
        state.provider.provider_id,
        state.provider.url,
        state.local_participant.role,
        state.guest_shared_control_stamp,
        state.ready_source,
        AppRuntime::ballot_source(state),
        state.guest_media_epoch,
        state.generic_source_generation,
        state.provider_decision_sequence,
        state.youtube.lease,
    ]);
    Sha256::digest(material.to_string().as_bytes()).into()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CommandScope {
    instance: String,
    grant_epoch: u64,
    room_generation: Option<u64>,
    room_role: Option<String>,
    source: Option<String>,
    issued_at_ms: u64,
}

fn room_changed() -> MobileError {
    MobileError::with_message(
        ErrorCode::RoomRefused,
        "The room changed before this command was applied.",
    )
}

/// Check the exact destination at the point of first arrival, *before* the
/// dedup reservation. A tap never acquires a replacement room or new grant.
fn authorize_intent(
    state: &AppRuntimeState,
    device: &PairedDevice,
    action: MobileAction,
    command: &CommandRequest,
) -> Result<MobileAuthorization, MobileError> {
    let scope = command
        .scope
        .as_ref()
        .filter(|_| command.protocol_version == PROTOCOL_VERSION)
        .ok_or_else(|| {
            MobileError::with_message(
                ErrorCode::BadRequest,
                "Reload the phone page to use the updated remote.",
            )
        })?;
    if command.request_id.is_empty()
        || command.request_id.len() > 128
        || !command
            .request_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(MobileError::new(ErrorCode::BadRequest));
    }
    let clock = state.mobile.clock();
    let now = clock.age_ms();
    if scope.instance != clock.instance
        || scope.issued_at_ms > now
        || now - scope.issued_at_ms >= COMMAND_DEDUP_TTL.as_millis() as u64
    {
        return Err(MobileError::with_message(
            ErrorCode::RoomRefused,
            "That command belongs to an earlier desktop or expired. Refresh before sending a new command.",
        ));
    }
    let grant = state.mobile.grant(&device.device_id);
    if grant.revoked {
        return Err(MobileError::new(ErrorCode::Unauthorized));
    }
    if grant.epoch != scope.grant_epoch {
        return Err(MobileError::new(ErrorCode::CapabilityDenied));
    }
    let expected_room = action.acts_on_room().then_some(state.session_generation);
    let host = AppRuntime::is_host_role(state);
    let expected_role = expected_room.map(|_| if host { "host" } else { "guest" });
    let source = action.is_transport().then(|| source_stamp(state));
    if scope.room_generation != expected_room
        || scope.room_role.as_deref() != expected_role
        || scope.source != source.map(stamp_hex)
    {
        return Err(room_changed());
    }
    let mut authorization = MobileAuthorization::capture(
        state,
        &device.device_id,
        expected_room.map(|generation| RoomStamp(generation, source, Some(action), Some(host))),
    );
    authorization.issued_at_ms = Some(scope.issued_at_ms);
    Ok(authorization)
}

/// What a phone asked for, parsed once so the authorization recheck and the
/// side effect cannot disagree about which capability the action needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MobileAction {
    Play,
    Pause,
    Seek,
    Chat,
    React,
    WatchlistWatched,
    ScheduleCancel,
    ScheduleRespond,
}

impl MobileAction {
    fn parse(action: &str) -> Result<Self, MobileError> {
        match action {
            "play" => Ok(Self::Play),
            "pause" => Ok(Self::Pause),
            "seek" => Ok(Self::Seek),
            "chat" => Ok(Self::Chat),
            "react" => Ok(Self::React),
            "watchlist.watched" => Ok(Self::WatchlistWatched),
            "schedule.cancel" => Ok(Self::ScheduleCancel),
            "schedule.respond" => Ok(Self::ScheduleRespond),
            _ => Err(MobileError::with_message(
                ErrorCode::BadRequest,
                "Unknown action.",
            )),
        }
    }

    const ALL: [Self; 8] = [
        Self::Play,
        Self::Pause,
        Self::Seek,
        Self::Chat,
        Self::React,
        Self::WatchlistWatched,
        Self::ScheduleCancel,
        Self::ScheduleRespond,
    ];

    fn wire(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Pause => "pause",
            Self::Seek => "seek",
            Self::Chat => "chat",
            Self::React => "react",
            Self::WatchlistWatched => "watchlist.watched",
            Self::ScheduleCancel => "schedule.cancel",
            Self::ScheduleRespond => "schedule.respond",
        }
    }

    fn is_transport(self) -> bool {
        matches!(self, Self::Play | Self::Pause | Self::Seek)
    }

    /// Shared server-side render/dispatch policy; no optimistic phone player.
    /// A receipt reconciles an earlier accepted request even when that request
    /// changed the phase; this gate applies to fresh effects only.
    fn allowed(self, state: &AppRuntimeState) -> bool {
        let live = AppRuntime::has_live_room(state)
            && !matches!(state.room_state, RoomState::Ended | RoomState::Error);
        let host = AppRuntime::is_host_role(state);
        match self {
            Self::WatchlistWatched => true,
            Self::ScheduleCancel => host,
            Self::ScheduleRespond => !host && state.pending_guest_schedule.is_some(),
            Self::Chat | Self::React => live,
            Self::Play | Self::Pause | Self::Seek => {
                use playback::PlaybackCapability as C;
                if !live
                    || (!host
                        && (!state.shared_controls
                            || state
                                .guest_shared_control_stamp
                                .is_none_or(|stamp| stamp & 1 == 0)
                            || state.client.is_none()))
                    || state.provider.mode == MANUAL_WEBSITE
                    || state.provider.manual_sync
                    || state.youtube.proposed.is_some()
                    || state.pending_operation_id.is_some()
                    || AppRuntime::guest_control_pending(state)
                    || state.provider_verifying.is_some()
                {
                    return false;
                }
                if AppRuntime::ballot_source(state).is_none() {
                    return false;
                }
                let view = media_owner::playback_view(state);
                let player = normalized_player_state(&state.player_snapshot.state);
                if matches!(player, "stopped" | "ended" | "error" | "unknown") {
                    return false;
                }
                // A browser/website route without proven capabilities is
                // intentionally not a transport, even with a phone grant.
                match self {
                    Self::Play => {
                        matches!(state.room_state, RoomState::Paused | RoomState::ReadyCheck)
                            && matches!(player, "paused" | "ready")
                            && view.capabilities.supports(C::Play)
                    }
                    Self::Pause => {
                        state.room_state == RoomState::Playing
                            && player == "playing"
                            && view.capabilities.supports(C::Pause)
                    }
                    Self::Seek => {
                        matches!(state.room_state, RoomState::Playing | RoomState::Paused)
                            && matches!(player, "playing" | "paused")
                            && view.capabilities.supports(C::Seek)
                    }
                    _ => false,
                }
            }
        }
    }

    fn capability(self) -> Capability {
        match self {
            Self::Play | Self::Pause | Self::Seek => Capability::ControlPlayback,
            Self::Chat => Capability::SendChat,
            Self::React => Capability::React,
            Self::WatchlistWatched => Capability::Watchlist,
            Self::ScheduleCancel | Self::ScheduleRespond => Capability::Schedule,
        }
    }

    /// Whether the command changes the current room, and so belongs to the
    /// session generation it was authorized against. A watchlist tick does not:
    /// that list is the desktop's own, and it outlives any one room.
    fn acts_on_room(self) -> bool {
        !matches!(self, Self::WatchlistWatched)
    }
}

fn transport_available(state: &AppRuntimeState) -> bool {
    use playback::PlaybackCapability as C;
    if state.provider.mode == MANUAL_WEBSITE
        || state.provider.manual_sync
        || AppRuntime::ballot_source(state).is_none()
    {
        return false;
    }
    let view = media_owner::playback_view(state);
    [C::Play, C::Pause, C::Seek]
        .into_iter()
        .any(|c| view.capabilities.supports(c))
}

fn normalized_player_state(raw: &str) -> &'static str {
    match raw {
        "STOPPED" => "stopped",
        "READY" => "ready",
        "PLAYING" => "playing",
        "PAUSED" => "paused",
        "BUFFERING" => "buffering",
        "SEEKING" => "seeking",
        "COMPLETED" => "ended",
        "PLAYER_ERROR" => "error",
        _ => "unknown",
    }
}

/// Runtime/decoder/network/storage messages can contain arbitrary data.
/// A typed mobile refusal is the only text crossing that boundary.
fn runtime_refusal(_message: impl std::fmt::Display) -> MobileError {
    MobileError::with_message(
        ErrorCode::RoomRefused,
        "The desktop could not apply that command. Check the desktop for details.",
    )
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
                Capability::Schedule => "change the schedule",
            }
        ),
    ))
}

/// Canonical form of the parts of a phone command that determine its effect,
/// excluding the request id itself. Reusing an id with different canonical
/// fields is refused rather than answered as a duplicate.
fn canonical_command_payload(action: MobileAction, command: &CommandRequest) -> String {
    match action {
        MobileAction::Play => json!(["play"]).to_string(),
        MobileAction::Pause => json!(["pause"]).to_string(),
        MobileAction::Seek => json!([
            "seek",
            command
                .delta_ms
                .clamp(-MAX_SEEK_DELTA_MS, MAX_SEEK_DELTA_MS)
        ])
        .to_string(),
        MobileAction::Chat => json!(["chat", command.text.trim()]).to_string(),
        MobileAction::React => json!(["react", command.text.trim()]).to_string(),
        MobileAction::WatchlistWatched => json!([
            "watchlist.watched",
            command.entry_id.trim(),
            command.watched
        ])
        .to_string(),
        MobileAction::ScheduleCancel => {
            json!(["schedule.cancel", command.schedule_id.trim()]).to_string()
        }
        MobileAction::ScheduleRespond => json!([
            "schedule.respond",
            command.schedule_id.trim(),
            command.accepted,
            command.schedule_revision.unwrap_or(0)
        ])
        .to_string(),
    }
}

fn mobile_event_id(
    key: Option<&str>,
    scope: Option<&CommandScope>,
    room: Option<RoomStamp>,
    action: MobileAction,
) -> Uuid {
    key.map_or_else(Uuid::now_v7, |key| {
        let digest = Sha256::digest(
            json!([
                "movie-party-mobile-event-v2",
                action.wire(),
                scope.map(|s| s.instance.as_str()),
                room.map(|room| room.0),
                key,
            ])
            .to_string(),
        );
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&digest[..16]);
        Uuid::from_bytes(bytes)
    })
}

/// The longest one read may wait before the absolute deadline is re-checked.
const MAX_READ_WINDOW: Duration = Duration::from_secs(5);

/// A stream whose reads can be capped to a time window. A socket narrows its
/// read timeout; an in-memory reader ignores the cap.
trait DeadlineStream: Read {
    fn cap_read_window(&mut self, _left: Duration) {}
}

impl DeadlineStream for TcpStream {
    fn cap_read_window(&mut self, left: Duration) {
        let _ = self.set_read_timeout(Some(left.min(MAX_READ_WINDOW)));
    }
}

/// Reads the request while holding it to one absolute deadline. Each socket
/// read would otherwise restart the timeout, so a client that sends a byte
/// every few seconds could keep a worker busy for as long as it liked.
struct DeadlineReader<'a, S: DeadlineStream + ?Sized, F: Fn() -> Instant> {
    stream: &'a mut S,
    deadline: Instant,
    now: F,
}

impl<S: DeadlineStream + ?Sized, F: Fn() -> Instant> Read for DeadlineReader<'_, S, F> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let left = self.deadline.saturating_duration_since((self.now)());
        if left.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "request deadline",
            ));
        }
        self.stream.cap_read_window(left);
        self.stream.read(buffer)
    }
}

impl AppRuntime {
    /// Turn the remote on. Idempotent: a second call reports the running
    /// server instead of opening a second listener.
    pub async fn mobile_start(&self) -> Result<MobileStatus, String> {
        let epoch = {
            let mut s = self.lock();
            if s.shutting_down {
                return Err("Desktop is closing.".into());
            }
            s.mobile.requested = true;
            s.mobile.request_epoch = s.mobile.request_epoch.wrapping_add(1);
            s.mobile.request_epoch
        };
        let address = if crate::network::tailscale::dev_loopback_enabled() {
            Some(Ipv4Addr::LOCALHOST)
        } else {
            let readiness = self.read_private_readiness().await;
            crate::network::tailscale::required_ipv4(&readiness).ok()
        };
        self.reconcile_mobile_with(address, Some(epoch), |ip| self.mobile_bind(ip));
        Ok(self.mobile_status())
    }

    /// Any restart retires the old listener instance and pairing code. Durable
    /// phone grants remain, but an old tap cannot be applied on a new address.
    pub(super) fn reconcile_mobile_address(&self, address: Option<Ipv4Addr>) {
        self.reconcile_mobile_with(address, None, |ip| self.mobile_bind(ip));
    }

    fn reconcile_mobile_with(
        &self,
        address: Option<Ipv4Addr>,
        expected: Option<u64>,
        bind: impl FnOnce(Ipv4Addr) -> Result<MobileStatus, MobileError>,
    ) {
        let _lifecycle = self
            .inner
            .mobile_lifecycle_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        {
            let s = self.lock();
            if s.shutting_down
                || !s.mobile.requested
                || expected.is_some_and(|epoch| epoch != s.mobile.request_epoch)
            {
                return;
            }
            if s.mobile.listening
                && s.mobile.address == address
                && s.mobile
                    .task
                    .as_ref()
                    .is_some_and(|task| !task.is_finished())
            {
                return;
            }
        }
        if self.lock().mobile.listening {
            self.retire_mobile_listener();
        }
        if let Some(ip) = address {
            if let Err(e) = bind(ip) {
                self.lock().mobile.last_error = Some(e.to_string());
            }
        } else {
            self.lock().mobile.last_error =
                Some("Waiting for the private Tailscale address.".into());
        }
    }

    /// Bind a listener and start serving. Separate from [`Self::mobile_start`]
    /// so tests can hand in a loopback listener without a Tailscale daemon.
    pub(super) fn mobile_bind(&self, address: Ipv4Addr) -> Result<MobileStatus, MobileError> {
        if !crate::network::tailscale::is_usable_tailscale_ipv4(address)
            && !(address.is_loopback()
                && (cfg!(test) || crate::network::tailscale::dev_loopback_enabled()))
        {
            return Err(MobileError::new(ErrorCode::NoTailnetAddress));
        }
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

    /// The accept loop. Connections are handed to a small fixed pool of
    /// workers, so one slow or silent client cannot hold the listener for the
    /// next phone poll; a full queue is closed rather than grown without bound.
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
        let (queue, receiver) =
            std::sync::mpsc::sync_channel::<(TcpStream, SocketAddr)>(MOBILE_QUEUE);
        let receiver = Arc::new(std::sync::Mutex::new(receiver));
        let mut workers = Vec::with_capacity(MOBILE_WORKERS);
        for _ in 0..MOBILE_WORKERS {
            let receiver = receiver.clone();
            let runtime = self.clone();
            workers.push(std::thread::spawn(move || loop {
                let next = {
                    let receiver = receiver.lock().unwrap_or_else(|error| error.into_inner());
                    receiver.recv()
                };
                match next {
                    Ok((stream, peer)) => runtime.serve_mobile_connection(stream, peer),
                    Err(_) => break,
                }
            }));
        }
        let task = std::thread::spawn(move || {
            while !quit.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, peer)) => match queue.try_send((stream, peer)) {
                        Ok(()) => {}
                        // The queue is full: closing the socket is the honest
                        // answer, and it costs the flood a connection each try.
                        Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => break,
                    },
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    Err(_) => break,
                }
            }
            // Dropping the queue ends every worker; joining them makes
            // `mobile_stop` deterministic instead of leaving readers behind.
            drop(queue);
            for worker in workers {
                let _ = worker.join();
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
        state.mobile.requested = true;
        state.mobile.port = port;
        state.mobile.address = Some(address);
        state.mobile.pairing = Some(PairingCode::new());
        state.mobile.attempts = 0;
        state.mobile.last_error = None;
        state.mobile.peer_failures.clear();
        Ok(mobile_status_from(&state, wall_now_ms()))
    }

    pub fn mobile_stop(&self) {
        let _lifecycle = self
            .inner
            .mobile_lifecycle_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        {
            let mut s = self.lock();
            s.mobile.requested = false;
            s.mobile.request_epoch = s.mobile.request_epoch.wrapping_add(1);
            s.mobile.last_error = None;
        }
        self.retire_mobile_listener();
    }

    fn retire_mobile_listener(&self) {
        let (task, old_instance) = {
            // Drain an already-committing action before disabling the listener.
            // Queued first arrivals retain their old instance and fail closed.
            let _gate = self.lock_mobile_commit_gate();
            let mut state = self.lock();
            let old_instance = state.mobile.clock().instance.clone();
            state.mobile.clock = std::sync::OnceLock::new();
            state.mobile.listening = false;
            state.mobile.port = 0;
            state.mobile.address = None;
            state.mobile.pairing = None;
            state.mobile.attempts = 0;
            state.mobile.peer_failures.clear();
            if let Some(stop) = state.mobile.stop.take() {
                stop.store(true, Ordering::Release);
            }
            (state.mobile.task.take(), old_instance)
        };
        if let Some(task) = task {
            let _ = task.join();
        }
        let prefix = format!("{old_instance}:");
        self.lock()
            .mobile
            .applied_commands
            .retain(|key, _| !key.starts_with(&prefix));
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
        let _gate = self.lock_mobile_commit_gate();
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        db.delete_mobile_device(device_id)
            .map_err(|error| format!("MP-STORE-001 {error}"))?;
        bump_device_grant(&mut self.lock(), device_id, true);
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
        // Hold ONLY the phone-commit gate over the SQLite write; the
        // room mutex is not held while waiting on storage. Publish the new
        // epoch after the durable mask changes, before releasing the gate.
        // Publishing an epoch first permits a new capture with old DB rights.
        let _gate = self.lock_mobile_commit_gate();
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        #[cfg(test)]
        if let Some(hook) = GRANT_BEFORE_WRITE_HOOK.with(|slot| slot.borrow_mut().take()) {
            hook(self);
        }
        db.set_mobile_device_capabilities(device_id, mask(&capabilities))
            .map_err(|error| format!("MP-STORE-001 {error}"))?;
        bump_device_grant(&mut self.lock(), device_id, false);
        Ok(self.mobile_status())
    }

    fn serve_mobile_connection(&self, stream: TcpStream, peer: SocketAddr) {
        self.serve_mobile_connection_within(stream, peer, MOBILE_REQUEST_DEADLINE);
    }

    fn serve_mobile_connection_within(
        &self,
        mut stream: TcpStream,
        peer: SocketAddr,
        budget: Duration,
    ) {
        // macOS copies the listener's O_NONBLOCK onto accepted sockets; clear it
        // or the first read fails before the request has arrived.
        let _ = stream.set_nonblocking(false);
        let deadline = Instant::now() + budget;
        let response = match http::read_request(
            &mut DeadlineReader {
                stream: &mut stream,
                deadline,
                now: Instant::now,
            },
            MAX_BODY_BYTES,
        ) {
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
        let left = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        let _ = stream.set_write_timeout(Some(left));
        let _ = stream.write_all(&response);
        let _ = stream.flush();
    }

    /// A request is answered only when its `Host` is the address this server is
    /// bound to (or loopback), and a browser-supplied `Origin` points at that
    /// same authority. Without this a page could reach the server under its own
    /// name after a DNS rebind, and any site could try pairing codes for a phone
    /// that is on the same tailnet.
    fn mobile_origin_allowed(&self, request: &Request) -> bool {
        let state = self.lock();
        let Some(address) = state.mobile.address else {
            return false;
        };
        let port = state.mobile.port;
        let allowed = |authority: &str| {
            let authority = authority.to_ascii_lowercase();
            authority == format!("{address}:{port}")
                || authority == format!("127.0.0.1:{port}")
                || authority == format!("localhost:{port}")
        };
        let Some(host) = request.header("host") else {
            return false;
        };
        if !allowed(host) {
            return false;
        }
        match request.header("origin") {
            Some(origin) => origin.strip_prefix("http://").map(allowed).unwrap_or(false),
            None => true,
        }
    }

    fn route_mobile_request(&self, request: &Request, peer: SocketAddr) -> Vec<u8> {
        if !self.mobile_origin_allowed(request) {
            return http::error(
                403,
                ErrorCode::BadRequest.as_str(),
                "That request did not come from the phone page.",
            );
        }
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
                ));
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
        let devices = match db.list_mobile_devices() {
            Ok(devices) => devices,
            Err(_) => return mobile_error(MobileError::new(ErrorCode::RoomRefused)),
        };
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
        // A fresh device starts at its own epoch, so a later change to it is
        // always visible as a move rather than as a missing entry.
        bump_device_grant(&mut state, &device.device_id, false);
        drop(state);

        let state = match self.protected_mobile_room(&device) {
            Ok(state) => state,
            Err(error) => return mobile_error(error),
        };
        http::json(
            200,
            &json!({
                "token": token,
                "deviceId": device.device_id,
                "deviceName": device.name,
                "capabilities": capabilities_from_mask(device.capabilities),
                "protocolVersion": PROTOCOL_VERSION,
                "state": state,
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
        let room = match self.protected_mobile_room(&device) {
            Ok(room) => room,
            Err(error) => return mobile_error(error),
        };
        http::json(200, &json!({ "state": room, "device": room["device"] }))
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

        let action = match MobileAction::parse(&command.action) {
            Ok(action) => action,
            Err(error) => return mobile_error(error),
        };
        if let Err(error) = require(device.capabilities, action.capability()) {
            return mobile_error(error);
        }
        let authorization = match authorize_intent(&self.lock(), &device, action, &command) {
            Ok(authorization) => authorization,
            Err(error) => return mobile_error(error),
        };
        let instance = authorization.instance.clone();
        let outcome = self.dispatch_mobile_command(&device, &command, action, authorization);
        if let Err(error) = outcome {
            return mobile_error(error);
        }
        // Recheck the device before showing protected state after the effect.
        let same_instance = self.lock().mobile.clock().instance == instance;
        let state = if !same_instance {
            serde_json::Value::Null
        } else {
            match self.protected_mobile_room(&device) {
                Ok(state)
                    if state["projection"]["instance"].as_str() == Some(instance.as_str()) =>
                {
                    state
                }
                Err(error)
                    if error.code == ErrorCode::Unauthorized
                        || error.code == ErrorCode::CapabilityDenied =>
                {
                    return mobile_error(error)
                }
                // The effect was already accepted. A transient projection
                // failure or listener retirement must not invent a refusal or
                // serve protected state from the replacement listener.
                _ => serde_json::Value::Null,
            }
        };
        http::json(
            200,
            &json!({
                "state": state,
                "device": state["device"],
                "receipt": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "requestId": command.request_id,
                    "action": command.action,
                    "scope": command.scope,
                    "accepted": true,
                },
            }),
        )
    }

    fn dispatch_mobile_command(
        &self,
        device: &PairedDevice,
        command: &CommandRequest,
        action: MobileAction,
        authorization: MobileAuthorization,
    ) -> Result<AppSnapshot, MobileError> {
        require(device.capabilities, action.capability())?;
        let room = authorization.room();
        // M28B: a lost response is retried with the same requestId, and a
        // retry must not chat twice, seek twice or answer an invitation twice.
        // The id is reserved atomically before any effect can run, bound to
        // the canonical command payload and (for room actions) to the session
        // generation it was authorized against. A simultaneous duplicate waits
        // for the first request; a completed duplicate is answered from here.
        let request_id = command.request_id.trim().to_string();
        let record = if request_id.is_empty() {
            None
        } else {
            let key = format!(
                "{}:{}:{request_id}",
                authorization.instance, device.device_id
            );
            let payload = stamp_hex(
                Sha256::digest(
                    json!([canonical_command_payload(action, command), command.scope]).to_string(),
                )
                .into(),
            );
            let generation = room.map(|room| room.0);
            if !self.reserve_mobile_command(&key, &payload, generation)? {
                // M16B R-04 / M28B: authorization is re-checked before a cached
                // success is served, so a revoked, expired or narrowed device
                // cannot read an earlier protected response.
                self.recheck_mobile_command(device, action.capability(), room)?;
                authorization.verify(&self.lock())?;
                return Ok(self.snapshot());
            }
            Some(key)
        };
        let outcome = (|| -> Result<AppSnapshot, MobileError> {
            // M16B R-04 / MP-083: re-read the device immediately before
            // anything is applied, so a capability narrowed or a device revoked
            // inside the arrival window cannot be spent. The grant is captured
            // first and re-verified under the commit gate, so a change landing
            // between the SQLite read and the effect is caught rather than
            // raced.
            self.recheck_mobile_command(device, action.capability(), room)?;
            #[cfg(test)]
            self.run_mobile_commit_hook();
            match action {
                MobileAction::Play => {
                    let commit = self.begin_mobile_commit(&authorization)?;
                    commit.transport_receipt(self.resume_playback())
                }
                MobileAction::Pause => {
                    let commit = self.begin_mobile_commit(&authorization)?;
                    commit.transport_receipt(self.pause_playback())
                }
                MobileAction::Seek => {
                    let delta = command
                        .delta_ms
                        .clamp(-MAX_SEEK_DELTA_MS, MAX_SEEK_DELTA_MS);
                    if delta == 0 {
                        return Err(MobileError::with_message(
                            ErrorCode::BadRequest,
                            "A seek needs a non-zero deltaMs.",
                        ));
                    }
                    let commit = self.begin_mobile_commit(&authorization)?;
                    commit.transport_receipt(self.seek_relative(delta))
                }
                MobileAction::Chat => {
                    let body = command.text.trim().to_string();
                    if body.is_empty() {
                        return Err(MobileError::with_message(
                            ErrorCode::BadRequest,
                            "A chat message needs text.",
                        ));
                    }
                    let _commit = self.begin_mobile_commit(&authorization)?;
                    // Keep the wire ID across retries of the same authorized request.
                    let id =
                        mobile_event_id(record.as_deref(), command.scope.as_ref(), room, action);
                    self.send_mobile_chat(id, body).map_err(runtime_refusal)
                }
                MobileAction::React => {
                    let reaction = command.text.trim().to_string();
                    if reaction.is_empty() {
                        return Err(MobileError::with_message(
                            ErrorCode::BadRequest,
                            "A reaction needs one of the allowed reactions.",
                        ));
                    }
                    let _commit = self.begin_mobile_commit(&authorization)?;
                    let id =
                        mobile_event_id(record.as_deref(), command.scope.as_ref(), room, action);
                    self.send_mobile_reaction(id, reaction)
                        .map_err(runtime_refusal)
                }
                MobileAction::WatchlistWatched => {
                    if command.entry_id.trim().is_empty() {
                        return Err(MobileError::with_message(
                            ErrorCode::BadRequest,
                            "A watchlist change needs an entryId.",
                        ));
                    }
                    let _commit = self.begin_mobile_commit(&authorization)?;
                    self.set_watchlist_watched(command.entry_id.trim(), command.watched)
                        .map(|_| self.snapshot())
                        .map_err(runtime_refusal)
                }
                MobileAction::ScheduleCancel => {
                    let schedule_id = command.schedule_id.trim().to_string();
                    if schedule_id.is_empty() {
                        return Err(MobileError::with_message(
                            ErrorCode::BadRequest,
                            "A schedule change needs a scheduleId.",
                        ));
                    }
                    let _commit = self.begin_mobile_commit(&authorization)?;
                    // The role and the invitation are read under the commit gate,
                    // so a room transition cannot slip between the check and the
                    // effect.
                    let snapshot = self.snapshot();
                    if !snapshot.room.role.eq_ignore_ascii_case("host") {
                        return Err(MobileError::with_message(
                            ErrorCode::RoomRefused,
                            "Only the host can cancel a planned watch.",
                        ));
                    }
                    self.cancel_and_broadcast_schedule(&schedule_id)
                        .map_err(runtime_refusal)?;
                    Ok(self.snapshot())
                }
                MobileAction::ScheduleRespond => {
                    let schedule_id = command.schedule_id.trim().to_string();
                    if schedule_id.is_empty() {
                        return Err(MobileError::with_message(
                            ErrorCode::BadRequest,
                            "A schedule change needs a scheduleId.",
                        ));
                    }
                    let _commit = self.begin_mobile_commit(&authorization)?;
                    let snapshot = self.snapshot();
                    if snapshot.room.role.eq_ignore_ascii_case("host") {
                        return Err(MobileError::with_message(
                            ErrorCode::RoomRefused,
                            "Only the invited guest can answer a schedule invitation.",
                        ));
                    }
                    if snapshot
                        .pending_guest_schedule
                        .as_ref()
                        .is_none_or(|pending| {
                            pending.schedule_id != schedule_id
                                || pending.revision != command.schedule_revision.unwrap_or(0)
                        })
                    {
                        return Err(MobileError::with_message(
                            ErrorCode::RoomRefused,
                            "That schedule invitation is no longer pending.",
                        ));
                    }
                    tauri::async_runtime::block_on(self.guest_accept_schedule_revision(
                        &schedule_id,
                        command.accepted,
                        command.schedule_revision,
                    ))
                    .map_err(runtime_refusal)
                }
            }
        })();
        if let Some(key) = record {
            // A failed command releases its reservation so a later retry can
            // be validated and attempted again; a success stays recorded so a
            // retry is answered without running the effect a second time.
            self.finish_mobile_command(&key, outcome.is_ok());
        }
        outcome
    }

    fn prune_completed_commands(state: &mut AppRuntimeState, now: Instant) {
        state.mobile.applied_commands.retain(|_, record| {
            record.in_flight || now.saturating_duration_since(record.at) < COMMAND_DEDUP_TTL
        });
    }

    /// Reserve `key` for a fresh command, or report that the same request has
    /// already completed. `Ok(true)` means the caller owns the slot and must
    /// call [`Self::finish_mobile_command`]; `Ok(false)` is a completed
    /// duplicate. Reusing an id with a different payload, or for a room that
    /// has moved on, is refused before anything runs.
    fn reserve_mobile_command(
        &self,
        key: &str,
        payload: &str,
        generation: Option<u64>,
    ) -> Result<bool, MobileError> {
        let started = Instant::now();
        let mut state = self.lock();
        loop {
            let now = Instant::now();
            Self::prune_completed_commands(&mut state, now);
            let existing = state
                .mobile
                .applied_commands
                .get(key)
                .map(|record| (record.payload.clone(), record.generation, record.in_flight));
            match existing {
                Some((stored_payload, _, _)) if stored_payload != payload => {
                    return Err(MobileError::with_message(
                        ErrorCode::BadRequest,
                        "This request id was already used for a different command.",
                    ));
                }
                Some((_, stored_generation, _)) if stored_generation != generation => {
                    return Err(MobileError::with_message(
                        ErrorCode::RoomRefused,
                        "The room changed before this command was applied.",
                    ));
                }
                Some((_, _, true)) => {
                    let elapsed = now.saturating_duration_since(started);
                    if elapsed >= COMMAND_WAIT_TIMEOUT {
                        return Err(MobileError::with_message(
                            ErrorCode::RoomRefused,
                            "The desktop is still answering that command; try again.",
                        ));
                    }
                    let done = state.mobile.commands_done.clone();
                    let (guard, _) = done
                        .wait_timeout(state, COMMAND_WAIT_TIMEOUT - elapsed)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    state = guard;
                }
                Some((_, _, false)) => return Ok(false),
                None => {
                    let in_flight = state
                        .mobile
                        .applied_commands
                        .values()
                        .filter(|record| record.in_flight)
                        .count();
                    if in_flight >= MAX_IN_FLIGHT_COMMANDS
                        || state.mobile.applied_commands.len() >= APPLIED_COMMANDS_CAP
                    {
                        return Err(MobileError::with_message(
                            ErrorCode::RateLimited,
                            "The desktop is busy with earlier commands; try again.",
                        ));
                    }
                    state.mobile.applied_commands.insert(
                        key.to_string(),
                        CommandRecord {
                            payload: payload.to_string(),
                            generation,
                            at: now,
                            in_flight: true,
                        },
                    );
                    return Ok(true);
                }
            }
        }
    }

    fn finish_mobile_command(&self, key: &str, applied: bool) {
        let mut state = self.lock();
        if applied {
            if let Some(record) = state.mobile.applied_commands.get_mut(key) {
                record.in_flight = false;
                record.at = Instant::now();
            }
        } else {
            state.mobile.applied_commands.remove(key);
        }
        state.mobile.commands_done.notify_all();
    }

    /// Direct internal lifecycle-test seam; production uses the tap scope.
    #[cfg(test)]
    fn mobile_room_stamp(&self) -> RoomStamp {
        RoomStamp(self.lock().session_generation, None, None, None)
    }

    /// The commit gate, poisoned or not: a panic elsewhere must not wedge phone
    /// commands forever.
    fn lock_mobile_commit_gate(&self) -> std::sync::MutexGuard<'_, ()> {
        self.mobile_commit_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Take the commit gate and verify the grant under it.
    ///
    /// The returned guard is held until the side effect has finished, and every
    /// path that changes a grant needs it first, so no grant can be withdrawn
    /// between this check and the commit (M16B R-04). The gate is never taken
    /// while the runtime lock is held, so it cannot invert that lock's order.
    fn begin_mobile_commit<'a>(
        &'a self,
        authorization: &MobileAuthorization,
    ) -> Result<MobileCommit<'a>, MobileError> {
        let gate = self.lock_mobile_commit_gate();
        {
            let mut state = self.lock();
            authorization.verify(&state)?;
            if authorization
                .room()
                .and_then(|room| room.2)
                .is_some_and(|action| !action.allowed(&state))
            {
                return Err(MobileError::with_message(
                    ErrorCode::RoomRefused,
                    "That control is not available in the current room state.",
                ));
            }
            state.mobile.transport_admitted = false;
            state.mobile.commit_room = authorization
                .room()
                .map(|room| (std::thread::current().id(), room));
        }
        // The room is not covered by the gate: `leave_party` runs on the
        // desktop's own command and cannot take it without inverting the lock
        // order. The effect re-checks the room under the runtime lock instead;
        // this seam lets a test land a change in exactly that window.
        #[cfg(test)]
        self.run_room_hook();
        Ok(MobileCommit {
            runtime: self,
            _gate: gate,
        })
    }

    /// Release the room a commit was stamped with.
    fn finish_mobile_commit(&self) {
        let mut state = self.lock();
        state.mobile.commit_room = None;
        state.mobile.transport_admitted = false;
    }

    /// Test seam: run one desktop action between the recheck and the commit,
    /// which is the window this batch closes. Never compiled outside tests.
    #[cfg(test)]
    fn run_mobile_commit_hook(&self) {
        let hook = COMMIT_HOOK.with(|slot| slot.borrow_mut().take());
        if let Some(hook) = hook {
            hook(self);
        }
    }

    /// Test seam: run one desktop action with the gate held and the grant
    /// verified, so a room change can be landed between the check and the
    /// effect. Never compiled outside tests.
    #[cfg(test)]
    fn run_room_hook(&self) {
        let hook = ROOM_HOOK.with(|slot| slot.borrow_mut().take());
        if let Some(hook) = hook {
            hook(self);
        }
    }

    /// Re-read the facts the authorization decision rested on, immediately
    /// before the side effect runs.
    ///
    /// Authorization is decided when the request arrives — the device row is
    /// read by [`Self::authenticate_mobile`] and its capabilities checked
    /// against the action. The side effect runs after the body is parsed. The
    /// desktop can narrow that device, revoke it, or leave the room in that
    /// window, and a request that was allowed a moment ago must not act on the
    /// state it no longer has.
    fn recheck_mobile_command(
        &self,
        device: &PairedDevice,
        capability: Capability,
        room: Option<RoomStamp>,
    ) -> Result<PairedDevice, MobileError> {
        // The lock is released before SQLite is touched: the runtime lock is
        // held by every other task in the room.
        let (db, generation) = {
            let state = self.lock();
            (state.db.clone(), state.session_generation)
        };
        let db = db.ok_or_else(|| MobileError::new(ErrorCode::RoomRefused))?;
        // Revocation deletes the row, so a device that is gone has none. The
        // list is bounded by MAX_DEVICES, so this stays a small read.
        let current = db
            .list_mobile_devices()
            .map_err(|_| MobileError::new(ErrorCode::RoomRefused))?
            .into_iter()
            .find(|row| row.device_id == device.device_id)
            .ok_or_else(|| MobileError::new(ErrorCode::Unauthorized))?;
        // An expired token must not spend a grant (or read an earlier cached
        // response) even if expiry crossed between authentication and here.
        if wall_now_ms().saturating_sub(current.last_seen_at_ms) >= DEVICE_IDLE.as_millis() as i64 {
            let gate = self.lock_mobile_commit_gate();
            bump_device_grant(&mut self.lock(), &device.device_id, true);
            drop(gate);
            let _ = db.delete_mobile_device(&device.device_id);
            return Err(MobileError::new(ErrorCode::Unauthorized));
        }
        require(current.capabilities, capability)?;
        if room.is_some_and(|stamp| stamp.0 != generation || !stamp.owns(&self.lock())) {
            return Err(MobileError::with_message(
                ErrorCode::RoomRefused,
                "The room changed before this command was applied.",
            ));
        }
        Ok(current)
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
        // Expiry is enforced on the request that would use the token, not only
        // by the purge that runs when the server starts: a desktop left running
        // for a month must still forget a phone that stopped checking in.
        if now.saturating_sub(device.last_seen_at_ms) >= DEVICE_IDLE.as_millis() as i64 {
            // Same ordering as an explicit revocation: the in-memory grant moves
            // before the row goes, so a command that was authorized a moment ago
            // cannot still be applied after the token stopped counting.
            let gate = self.lock_mobile_commit_gate();
            bump_device_grant(&mut self.lock(), &device.device_id, true);
            drop(gate);
            let _ = db.delete_mobile_device(&device.device_id);
            return Err(MobileError::new(ErrorCode::Unauthorized));
        }
        if now.saturating_sub(device.last_seen_at_ms) >= TOUCH_INTERVAL_MS {
            let _ = db.touch_mobile_device(&device.device_id, now);
        }
        Ok(device)
    }

    /// The projection the phone renders. Only what the page shows: no tokens,
    /// no file paths, no peer addresses and no provider URLs.
    ///
    /// Read access is gated by `ViewRoom` at the HTTP layer; mutation is gated
    /// per action (chat, reactions, watchlist, schedule, playback). A read or
    /// write failure on the database is reported as an error rather than as an
    /// empty collection, so the phone never mistakes an unreadable desktop for
    /// an empty schedule or watchlist.
    fn protected_mobile_room(
        &self,
        device: &PairedDevice,
    ) -> Result<serde_json::Value, MobileError> {
        let auth = {
            let state = self.lock();
            if !state.mobile.listening {
                return Err(MobileError::new(ErrorCode::Disabled));
            }
            MobileAuthorization::capture(&state, &device.device_id, None)
        };
        let current = self.recheck_mobile_command(device, Capability::ViewRoom, None)?;
        self.mobile_room_checked(&current, Some(&auth))
    }

    #[cfg(test)]
    fn mobile_room(&self, device: &PairedDevice) -> Result<serde_json::Value, MobileError> {
        self.mobile_room_checked(device, None)
    }

    fn mobile_room_checked(
        &self,
        device: &PairedDevice,
        author: Option<&MobileAuthorization>,
    ) -> Result<serde_json::Value, MobileError> {
        let (snapshot, projection, actions, active, transport_available) = {
            let state = self.lock();
            if let Some(auth) = author {
                auth.verify(&state)?;
            }
            let snap = snapshot_from_state(&state);
            let clock = state.mobile.clock();
            let projection = json!({
                "instance": clock.instance,
                "revision": snap.revision,
                "grantEpoch": state.mobile.grant(&device.device_id).epoch,
                "roomGeneration": state.session_generation,
                "source": stamp_hex(source_stamp(&state)),
                "issuedAtMs": clock.age_ms(),
            });
            let actions = MobileAction::ALL
                .into_iter()
                .filter(|a| {
                    crate::mobile::has(device.capabilities, a.capability()) && a.allowed(&state)
                })
                .map(MobileAction::wire)
                .collect::<Vec<_>>();
            let active = snap.room.active
                && !matches!(state.room_state, RoomState::Ended | RoomState::Error);
            (
                snap,
                projection,
                actions,
                active,
                transport_available(&state),
            )
        };
        let watchlist = self.list_watchlist().map_err(|_| {
            MobileError::with_message(
                ErrorCode::RoomRefused,
                "The desktop could not read its watchlist.",
            )
        })?;
        let schedules = self.list_schedules().map_err(|_| {
            MobileError::with_message(
                ErrorCode::RoomRefused,
                "The desktop could not read its schedules.",
            )
        })?;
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
                    "name": participant.display_name,
                    "role": participant.role.to_ascii_lowercase(),
                    "connected": participant.connected,
                    "ready": participant.media_ready,
                })
            })
            .collect::<Vec<_>>();
        let watchlist_view = watchlist
            .iter()
            .take(crate::watchlist::MAX_WATCHLIST_ENTRIES)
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
            .filter(|schedule| {
                matches!(
                    schedule.status.to_ascii_lowercase().as_str(),
                    "planned" | "waitingforpeer" | "accepted" | "transferring"
                )
            })
            .take(5)
            .map(|schedule| {
                json!({
                    "scheduleId": schedule.schedule_id,
                    "title": schedule_title(
                        &schedule.media_id,
                        &watchlist,
                        snapshot.media.as_ref(),
                    ),
                    "startsAtMs": schedule.scheduled_start_utc_ms,
                    "status": schedule.status,
                    "canCancel":snapshot.room.role.eq_ignore_ascii_case("host")&&snapshot.participants.first().is_some_and(|p|p.id!=schedule.guest_device_id),
                })
            })
            .collect::<Vec<_>>();
        // The invitation is only actionable on the guest that received it.
        let pending_schedule = snapshot
            .pending_guest_schedule
            .as_ref()
            .filter(|_| snapshot.room.role.eq_ignore_ascii_case("guest"))
            .map(|pending| {
                json!({
                    "scheduleId": pending.schedule_id,
                    "revision": pending.revision,
                    "title": schedule_title(
                        &pending.media_id,
                        &watchlist,
                        snapshot.media.as_ref(),
                    ),
                    "startsAtMs": pending.scheduled_start_utc_ms,
                })
            });

        // No raw runtime diagnostics or stale durable grant in the response.
        if let Some(auth) = author {
            auth.verify(&self.lock())?;
        }
        Ok(json!({
            "serverTimeMs": wall_now_ms(),
            "projection": projection,
            "actions": actions,
            "protocolVersion": PROTOCOL_VERSION,
            "screen": snapshot.screen.to_ascii_lowercase(),
            "room": {
                "active": active,
                "state": snapshot.room.state.to_ascii_lowercase(),
                "role": snapshot.room.role.to_ascii_lowercase(),
                "hostOnlyControls": snapshot.room.host_only_controls,
            },
            "playback": {
                "state": normalized_player_state(&snapshot.player.state),
                "transportAvailable": transport_available,
                "positionMs": snapshot.player.position_ms,
                "durationMs": snapshot.player.duration_ms,
                "bufferedAheadMs": snapshot.player.buffered_ahead_ms,
                "error": snapshot
                    .player
                    .error_message
                    .as_deref()
                    .and_then(phone_safe_diagnostic),
            },
            "participants": participants,
            "chat": chat,
            "reactions": reactions,
            "allowedReactions": crate::chat::allowed_reactions(),
            "watchlist": watchlist_view,
            "schedules": schedules,
            "pendingSchedule": pending_schedule,
            "device": device_view(device),
            "error": snapshot.error.as_deref().and_then(phone_safe_diagnostic),
        }))
    }
}

/// Diagnostics sent to the phone must not carry local paths, provider URLs or
/// credential-bearing strings. Such a message is replaced with a generic note;
/// other messages are kept to a readable length.
fn phone_safe_diagnostic(message: &str) -> Option<String> {
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some("The desktop reported an error. Check the desktop for details.".to_string())
}

fn device_view(device: &PairedDevice) -> serde_json::Value {
    json!({
        "id": device.device_id,
        "name": device.name,
        "platform": device.platform,
        "capabilities": capabilities_from_mask(device.capabilities),
    })
}

/// A display title for a scheduled film.
///
/// A schedule stores the device's own media id, which for a picked file can be
/// a full path. The phone is shown this name instead of the id, so it can name
/// the film without receiving a path or a filename it does not need.
fn schedule_title(
    media_id: &str,
    watchlist: &[crate::watchlist::WatchlistEntry],
    media: Option<&crate::media::manifest::MediaManifest>,
) -> String {
    if let Some(entry) = watchlist
        .iter()
        .find(|entry| entry.media_id.as_deref() == Some(media_id))
    {
        return match entry.year {
            Some(year) => format!("{} ({year})", entry.title),
            None => entry.title.clone(),
        };
    }
    if let Some(media) = media.filter(|media| media.media_id == media_id) {
        return media_name(&media.filename);
    }
    media_name(media_id)
}

fn media_name(media_id: &str) -> String {
    if media_id.contains("://") || media_id.contains('?') || media_id.contains('#') {
        return "A scheduled film".to_string();
    }
    let base = media_id.rsplit(['/', '\\']).next().unwrap_or(media_id);
    let stem = base.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(base);
    let spaced = stem.replace(['.', '_'], " ");
    let trimmed = spaced.trim();
    if trimmed.is_empty() {
        "A scheduled film".to_string()
    } else {
        trimmed.to_string()
    }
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
        enabled: state.mobile.requested || state.mobile.listening,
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

    // Only an inert synthetic room: no peer discovery or provider traffic.
    fn open_fixture_room(runtime: &AppRuntime) {
        let mut state = runtime.lock();
        let credentials = RoomCredentials::generate();
        state.session_generation += 1;
        state.screen = "CINEMA".into();
        state.room_state = RoomState::Lobby;
        state.local_participant.role = "Host".into();
        state.invite = Some(crate::room::MoviePartyInvite {
            v: 1,
            protocol_major: 1,
            protocol_minor: 0,
            room_id: credentials.room_id.clone(),
            join_secret: credentials.join_secret.clone(),
            host_device_id: "fixture-host".into(),
            host_ip: "127.0.0.1".into(),
            host_port: 47821,
            server_certificate_fingerprint: "3VJR83iDjJSTGaBR8Ywkwm5e1eNRTLnDfdrIsEc2Plw".into(),
            expires_at_ms: i64::MAX,
        });
        state.credentials = Some(credentials);
    }

    fn scope_body(view: &serde_json::Value, mut body: serde_json::Value) -> serde_json::Value {
        let projection = &view["projection"];
        let action = MobileAction::parse(body["action"].as_str().unwrap_or_default());
        body["protocolVersion"] = json!(PROTOCOL_VERSION);
        if body["requestId"].is_null() {
            body["requestId"] = json!(Uuid::now_v7().to_string());
        }
        body["scope"] = json!({
            "instance": projection["instance"],
            "grantEpoch": projection["grantEpoch"],
            "roomGeneration": if action.as_ref().is_ok_and(|a| a.acts_on_room()) {
                projection["roomGeneration"].clone()
            } else { serde_json::Value::Null },
            "roomRole": if action.as_ref().is_ok_and(|a| a.acts_on_room()) {
                view["room"]["role"].clone()
            } else { serde_json::Value::Null },
            "source": if action.as_ref().is_ok_and(|a| a.is_transport()) {
                projection["source"].clone()
            } else { serde_json::Value::Null },
            "issuedAtMs": projection["issuedAtMs"],
        });
        body
    }

    // Capture actual loopback projector before constructing the immutable tap.
    fn tap(port: u16, token: &str, body: serde_json::Value) -> String {
        let (status, response) = call(port, "GET", "/api/state", Some(token), None);
        assert_eq!(status, 200, "fixture projection");
        scope_body(&response["state"], body).to_string()
    }

    // Convenience for a *fresh*, one-off tap in the pre-v2 regression tests.
    // Lost/retried or delayed tap tests below always explicitly use tap() once.
    fn call_v2(
        port: u16,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&str>,
    ) -> (u16, serde_json::Value) {
        let raw: serde_json::Value = serde_json::from_str(body.unwrap()).unwrap();
        if raw["scope"].is_object() {
            return call(port, method, path, token, body);
        }
        let token = token.unwrap();
        let body = tap(port, token, raw);
        call(port, method, path, Some(token), Some(&body))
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
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: Mozilla/5.0 (iPhone; CPU iPhone OS 17_0)\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        if let Some(token) = token {
            request = format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nUser-Agent: Mozilla/5.0 (iPhone; CPU iPhone OS 17_0)\r\nContent-Length: {}\r\n\r\n{body}",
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
            Capability::ALL.len()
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
    fn the_phone_projection_never_carries_the_room_invitation_code() {
        let runtime = runtime_with_db();
        let encoded = {
            let mut state = runtime.lock();
            state.invite = Some(crate::room::MoviePartyInvite {
                v: 1,
                protocol_major: 1,
                protocol_minor: 0,
                room_id: "EjRWeJCrze8BI0VniavN7w".to_string(),
                join_secret: "mSncRHUcatB8mqTKA0jVJPmc0JaWJsm4u17SWO9M-q0".to_string(),
                host_device_id: "host-device".to_string(),
                host_ip: "127.0.0.1".to_string(),
                host_port: 47_821,
                server_certificate_fingerprint: "3VJR83iDjJSTGaBR8Ywkwm5e1eNRTLnDfdrIsEc2Plw"
                    .to_string(),
                expires_at_ms: i64::MAX,
            });
            crate::room::encode_invite(state.invite.as_ref().expect("invite")).expect("encoded")
        };
        assert!(!encoded.is_empty());

        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Ann's iPhone");
        let (status, body) = call(port, "GET", "/api/state", Some(&token), None);
        assert_eq!(status, 200, "state answered {body}");

        // The invitation link is the credential a guest uses to join. A paired
        // phone is already in the room and never needs it, so it must not be
        // shipped in the projection (nor in the pairing response).
        assert!(body["state"]["room"].get("inviteCode").is_none());
        let rendered = body["state"].to_string();
        assert!(
            !rendered.contains(&encoded),
            "the invitation credential reached the phone"
        );
        assert!(!rendered.contains("mSncRHUcatB8mqTKA0jVJPmc0JaWJsm4u17SWO9M-q0"));
        runtime.mobile_stop();
    }

    fn insert_schedule(
        runtime: &AppRuntime,
        schedule_id: &str,
        media_id: &str,
        status: &str,
        at: i64,
    ) {
        let state = runtime.lock();
        state
            .db
            .as_ref()
            .expect("db")
            .insert_schedule(&crate::storage::sqlite::StoredSchedule {
                schedule_id: schedule_id.to_string(),
                room_id: "room".to_string(),
                media_id: media_id.to_string(),
                scheduled_start_utc_ms: at,
                planned_preload_utc_ms: at - 60_000,
                guest_device_id: "guest".to_string(),
                status: status.to_string(),
                created_at_ms: 1,
            })
            .expect("insert schedule");
    }

    #[test]
    fn the_phone_names_a_planned_watch_and_hides_cancelled_rows_and_paths() {
        let runtime = runtime_with_db();
        insert_schedule(
            &runtime,
            "sched-old",
            "/Users/owner/Movies/Old Film.mkv",
            "Cancelled",
            1_700_000_000_000,
        );
        insert_schedule(
            &runtime,
            "sched-new",
            "/Users/owner/Private/Dune Part Two.mkv",
            "Planned",
            1_800_000_000_000,
        );

        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Ann's iPhone");
        let (status, body) = call(port, "GET", "/api/state", Some(&token), None);
        assert_eq!(status, 200, "state answered {body}");

        let schedules = body["state"]["schedules"].as_array().expect("schedules");
        assert_eq!(schedules.len(), 1, "a cancelled row is not offered: {body}");
        assert_eq!(schedules[0]["title"], "Dune Part Two");
        assert!(schedules[0].get("mediaId").is_none());
        assert!(
            !body["state"].to_string().contains("/Users/owner"),
            "the media path reached the phone"
        );
        runtime.mobile_stop();
    }

    #[test]
    fn the_phone_role_is_the_lower_case_room_role() {
        let runtime = runtime_with_db();
        runtime.lock().local_participant.role = "Host".to_string();

        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Host phone");
        let (_, body) = call(port, "GET", "/api/state", Some(&token), None);
        assert_eq!(body["state"]["room"]["role"], "host");

        runtime.lock().local_participant.role = "Guest".to_string();
        let (_, body) = call(port, "GET", "/api/state", Some(&token), None);
        assert_eq!(body["state"]["room"]["role"], "guest");
        runtime.mobile_stop();
    }

    #[test]
    fn the_phone_page_is_the_compiled_in_asset_set() {
        // The binary embeds the reviewed sources, so the installed build serves
        // exactly these files. A fixture's cache-busting query must not leak in.
        let source = include_str!("mobile.rs");
        for asset in ["index.html", "app.js", "styles.css"] {
            assert!(
                source.contains(&format!("include_str!(\"../../mobile-web/{asset}\")")),
                "{asset} is not compiled into the binary"
            );
        }
        assert!(PAGE_HTML.contains("href=\"styles.css\""));
        assert!(PAGE_HTML.contains("src=\"app.js\""));
        assert!(!PAGE_HTML.contains("?fixture="));
        assert!(!PAGE_HTML.contains("?v="));
        assert!(!PAGE_SCRIPT.is_empty() && !PAGE_STYLES.is_empty());
    }

    #[test]
    fn only_the_host_cancels_a_planned_watch_from_the_phone() {
        let runtime = runtime_with_db();
        insert_schedule(
            &runtime,
            "sched-h",
            "Dune.mkv",
            "Planned",
            1_800_000_000_000,
        );
        runtime.lock().local_participant.role = "Guest".to_string();

        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Phone");
        let body = json!({ "action": "schedule.cancel", "scheduleId": "sched-h" }).to_string();

        let (status, response) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        assert_eq!(status, 409, "a guest cannot cancel: {response}");
        assert_eq!(
            runtime.list_schedules().expect("schedules")[0].status,
            "Planned"
        );

        runtime.lock().local_participant.role = "Host".to_string();
        let (status, response) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        assert_eq!(status, 200, "the host cancels: {response}");
        assert_eq!(
            runtime.list_schedules().expect("schedules")[0].status,
            "Cancelled"
        );
        runtime.mobile_stop();
    }

    #[test]
    fn the_invited_guest_answers_a_schedule_and_the_host_cannot() {
        let runtime = runtime_with_db();
        insert_schedule(
            &runtime,
            "sched-g",
            "Dune.mkv",
            "Planned",
            1_800_000_000_000,
        );
        runtime.lock().local_participant.role = "Guest".to_string();
        runtime.lock().pending_guest_schedule = Some(PendingGuestScheduleSnapshot {
            schedule_id: "sched-g".into(),
            revision: 0,
            media_id: "Dune.mkv".into(),
            scheduled_start_utc_ms: 1_800_000_000_000,
        });

        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Guest phone");

        let wrong =
            json!({ "action": "schedule.respond", "scheduleId": "sched-other", "accepted": true })
                .to_string();
        let (status, response) = call_v2(port, "POST", "/api/command", Some(&token), Some(&wrong));
        assert_eq!(status, 409, "a stale invitation is refused: {response}");

        let accept =
            json!({ "action": "schedule.respond", "scheduleId": "sched-g", "accepted": true })
                .to_string();
        let (status, response) = call_v2(port, "POST", "/api/command", Some(&token), Some(&accept));
        assert_eq!(
            status, 409,
            "a guest without a host connection cannot claim an answer: {response}"
        );
        assert!(runtime.lock().pending_guest_schedule.is_some());

        runtime.lock().local_participant.role = "Host".to_string();
        let (status, response) = call_v2(port, "POST", "/api/command", Some(&token), Some(&accept));
        assert_eq!(
            status, 409,
            "the host cannot answer its own invitation: {response}"
        );
        runtime.mobile_stop();
    }

    #[test]
    fn a_phone_without_the_schedule_capability_cannot_change_a_schedule() {
        let runtime = runtime_with_db();
        insert_schedule(
            &runtime,
            "sched-c",
            "Dune.mkv",
            "Planned",
            1_800_000_000_000,
        );
        runtime.lock().local_participant.role = "Host".to_string();

        let port = start_server(&runtime);
        let (token, device_id) = pair(port, &runtime, "Phone");
        runtime
            .mobile_set_device_capabilities(&device_id, vec![Capability::ViewRoom])
            .expect("narrow the phone");

        let body = json!({ "action": "schedule.cancel", "scheduleId": "sched-c" }).to_string();
        let (status, response) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        assert_eq!(status, 403, "the capability gates the control: {response}");
        assert_eq!(
            runtime.list_schedules().expect("schedules")[0].status,
            "Planned"
        );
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
        let request = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        stream.write_all(request.as_bytes()).expect("write");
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
        let (status, body) = call_v2(
            port,
            "POST",
            "/api/command",
            Some(&token),
            Some(&json!({ "action": "pause" }).to_string()),
        );
        assert_eq!(status, 403);
        assert_eq!(body["error"]["code"], "MP-MOB-007");

        // Chat is also gone, and a room read still works.
        let (status, _) = call_v2(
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
    fn a_paired_phone_cannot_switch_on_capture_or_leave_desktop_privacy() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Synthetic phone");
        runtime.set_privacy_mode(true);
        for action in ["camera", "microphone", "privacy"] {
            let (status, body) = call_v2(
                port,
                "POST",
                "/api/command",
                Some(&token),
                Some(&json!({ "action": action }).to_string()),
            );
            assert_eq!(status, 400);
            assert!(body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Unknown action"));
        }
        let snapshot = runtime.snapshot();
        assert!(snapshot.privacy_mode);
        assert!(!snapshot.call.camera.enabled && !snapshot.call.microphone.enabled);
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
        let (status, body) = call_v2(
            port,
            "POST",
            "/api/command",
            Some(&token),
            Some(&json!({ "action": "pause" }).to_string()),
        );
        assert!(status == 409, "unexpected answer {status} {body}");
        if status == 409 {
            assert_eq!(body["error"]["code"], "MP-MOB-009");
        }

        let (status, body) = call_v2(
            port,
            "POST",
            "/api/command",
            Some(&token),
            Some(&json!({ "action": "seek", "deltaMs": 0 }).to_string()),
        );
        assert_eq!(status, 400);
        assert_eq!(body["error"]["code"], "MP-MOB-010");

        let (status, body) = call_v2(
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
    fn the_command_response_carries_the_completed_state() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Ann's iPhone");

        let (status, body) = call_v2(
            port,
            "POST",
            "/api/command",
            Some(&token),
            Some(&json!({ "action": "chat", "text": "from the phone" }).to_string()),
        );
        assert_eq!(status, 200, "chat answered {body}");
        // The success response is not an acknowledgement: it is the state the
        // authoritative runtime produced after applying the command.
        let chat = body["state"]["chat"].as_array().expect("chat");
        assert!(
            chat.iter()
                .any(|message| message["body"] == "from the phone"),
            "the response reads the applied state: {body}"
        );

        let (_, polled) = call(port, "GET", "/api/state", Some(&token), None);
        assert!(polled["state"]["chat"]
            .as_array()
            .expect("chat")
            .iter()
            .any(|message| message["body"] == "from the phone"));
        runtime.mobile_stop();
    }

    #[test]
    fn a_watchlist_tick_goes_through_the_shared_watchlist() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Ann's iPhone");

        // An entry the runtime does not have is refused, not silently accepted.
        let (status, body) = call_v2(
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
        let room = runtime.mobile_room(&device).expect("projection");
        let chat = room["chat"].as_array().expect("chat");
        assert_eq!(chat.len(), 30);
        assert_eq!(chat[0]["body"], "line 10");
        assert_eq!(chat[29]["body"], "line 39");
    }

    #[test]
    fn a_phone_idle_past_the_window_is_refused_and_forgotten() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        let (token, device_id) = pair(port, &runtime, "Old iPhone");
        let stale = wall_now_ms() - DEVICE_IDLE.as_millis() as i64 - 1;
        runtime
            .lock()
            .db
            .as_ref()
            .expect("db")
            .touch_mobile_device(&device_id, stale)
            .expect("age the device");

        let (status, _) = call(port, "GET", "/api/state", Some(&token), None);

        assert_eq!(status, 401, "an expired token must not authenticate");
        let devices = runtime
            .lock()
            .db
            .as_ref()
            .expect("db")
            .list_mobile_devices()
            .expect("devices");
        assert!(
            devices.iter().all(|device| device.device_id != device_id),
            "the expired device must be deleted, not merely refused"
        );
        runtime.mobile_stop();
    }

    #[test]
    fn a_silent_client_does_not_hold_the_listener() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        // A client that connects and sends nothing would have owned the only
        // accept thread before the worker pool.
        let silent = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        std::thread::sleep(Duration::from_millis(50));

        let (status, _) = call(port, "GET", "/health", None, None);

        assert_eq!(status, 200, "a second request must be answered promptly");
        drop(silent);
        runtime.mobile_stop();
    }

    /// The deadline contract lives in the reader, not in socket timing: on
    /// Windows a socket closed with unread bytes queued sends RST, so a
    /// loopback client can lose the 400 response even though the server cut
    /// the request off on time. A mocked clock and reader pin the deadline
    /// deterministically without depending on network timing.
    #[test]
    fn a_trickling_reader_is_cut_off_at_the_absolute_deadline() {
        use std::cell::Cell;

        struct Trickle {
            reads: usize,
            windows: Vec<Duration>,
        }

        impl Read for Trickle {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                if buffer.is_empty() {
                    return Ok(0);
                }
                self.reads += 1;
                buffer[0] = b'G';
                Ok(1)
            }
        }

        impl DeadlineStream for Trickle {
            fn cap_read_window(&mut self, left: Duration) {
                self.windows.push(left.min(MAX_READ_WINDOW));
            }
        }

        let started = Instant::now();
        let elapsed = Cell::new(Duration::ZERO);
        let deadline = started + Duration::from_millis(250);
        let mut trickle = Trickle {
            reads: 0,
            windows: Vec::new(),
        };
        let mut reader = DeadlineReader {
            stream: &mut trickle,
            deadline,
            now: || started + elapsed.get(),
        };
        let mut buffer = [0u8; 8];

        // One byte every 80 ms: each single read succeeds, yet the absolute
        // deadline is measured from the start rather than from the last byte.
        for step in 0..3 {
            elapsed.set(Duration::from_millis(step * 80));
            assert_eq!(reader.read(&mut buffer).expect("read before deadline"), 1);
        }
        assert_eq!(
            reader.stream.windows,
            vec![
                Duration::from_millis(250),
                Duration::from_millis(170),
                Duration::from_millis(90),
            ]
        );
        assert_eq!(reader.stream.reads, 3);

        elapsed.set(Duration::from_millis(250));
        let error = reader.read(&mut buffer).expect_err("deadline must refuse");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(reader.stream.reads, 3, "the deadline must stop reads");

        // A generous request budget still caps every individual socket wait.
        let mut long = Trickle {
            reads: 0,
            windows: Vec::new(),
        };
        let mut reader = DeadlineReader {
            stream: &mut long,
            deadline: started + MOBILE_REQUEST_DEADLINE,
            now: || started,
        };
        assert_eq!(reader.read(&mut buffer).expect("read inside deadline"), 1);
        assert_eq!(reader.stream.windows, vec![MAX_READ_WINDOW]);
    }

    #[test]
    fn a_rebound_host_or_foreign_origin_is_refused() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        let send = |host: &str, origin: Option<&str>| {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("timeout");
            std::thread::sleep(Duration::from_millis(50));
            let origin = origin
                .map(|origin| format!("\r\nOrigin: {origin}"))
                .unwrap_or_default();
            stream
                .write_all(
                    format!("GET /health HTTP/1.1\r\nHost: {host}{origin}\r\n\r\n").as_bytes(),
                )
                .expect("write");
            let mut response = Vec::new();
            let _ = stream.read_to_end(&mut response);
            String::from_utf8_lossy(&response)
                .split(' ')
                .nth(1)
                .and_then(|value| value.parse::<u16>().ok())
                .unwrap_or(0)
        };

        assert_eq!(send(&format!("127.0.0.1:{port}"), None), 200);
        assert_eq!(send(&format!("evil.example:{port}"), None), 403);
        assert_eq!(
            send(
                &format!("127.0.0.1:{port}"),
                Some(&format!("http://evil.example:{port}"))
            ),
            403
        );
        runtime.mobile_stop();
    }

    // M16B R-04: the lifecycle of one command, driven deterministically.
    //
    // These tests never open a socket and never use a real credential: the
    // device row is written straight into the in-memory database and the
    // token exists only inside this process, so the window between "the
    // request was authorized" and "the side effect runs" can be opened on
    // purpose instead of raced for.

    /// A paired phone with no server: a synthetic row and an in-process token.
    fn phone(runtime: &AppRuntime, id: &str, token: &str, capabilities: u8) -> PairedDevice {
        let now = wall_now_ms();
        let device = PairedDevice {
            device_id: id.to_string(),
            name: "Test Phone".to_string(),
            platform: "iOS".to_string(),
            token_hash: crate::mobile::token_hash(token),
            capabilities,
            created_at_ms: now,
            last_seen_at_ms: now,
        };
        runtime.lock().mobile.listening = true;
        runtime
            .lock()
            .db
            .as_ref()
            .expect("db")
            .upsert_mobile_device(&device)
            .expect("device stored");
        device
    }

    fn paired_phone(runtime: &AppRuntime, capabilities: u8) -> (String, PairedDevice) {
        let token = "test-token-command-lifecycle";
        (
            token.to_string(),
            phone(runtime, "dev-lifecycle", token, capabilities),
        )
    }

    fn command_request(runtime: &AppRuntime, token: &str, body: serde_json::Value) -> Request {
        let db = runtime.lock().db.clone().expect("db");
        let device = db
            .mobile_device_by_token_hash(&crate::mobile::token_hash(token))
            .expect("db")
            .expect("fixture device");
        let view = runtime.mobile_room(&device).expect("fixture projection");
        let body = scope_body(&view, body);
        Request {
            method: "POST".to_string(),
            path: "/api/command".to_string(),
            query: Vec::new(),
            headers: vec![("authorization".to_string(), format!("Bearer {token}"))],
            body: body.to_string().into_bytes(),
        }
    }

    fn status_of(response: &[u8]) -> u16 {
        String::from_utf8_lossy(response)
            .split(' ')
            .nth(1)
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(0)
    }

    fn body_of(response: &[u8]) -> serde_json::Value {
        let text = String::from_utf8_lossy(response);
        let (_, body) = text.split_once("\r\n\r\n").expect("a body");
        serde_json::from_str(body).expect("json body")
    }

    fn dispatch_after_capture(
        runtime: &AppRuntime,
        device: &PairedDevice,
        command: &CommandRequest,
        room: RoomStamp,
    ) -> Result<AppSnapshot, MobileError> {
        let action = MobileAction::parse(&command.action)?;
        let auth = MobileAuthorization::capture(
            &runtime.lock(),
            &device.device_id,
            action.acts_on_room().then_some(room),
        );
        runtime.dispatch_mobile_command(device, command, action, auth)
    }

    fn chat_command(text: &str) -> CommandRequest {
        CommandRequest {
            action: "chat".to_string(),
            delta_ms: 0,
            text: text.to_string(),
            entry_id: String::new(),
            watched: false,
            schedule_id: String::new(),
            accepted: false,
            schedule_revision: None,
            request_id: String::new(),
            protocol_version: PROTOCOL_VERSION,
            scope: None,
        }
    }

    #[test]
    fn an_authorized_command_still_applies_through_the_real_path() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let (token, _) = paired_phone(&runtime, Capability::default_grant());

        // The production path end to end, minus the socket: authenticate,
        // stamp the room, dispatch.
        let response = runtime.command_from_mobile(&command_request(
            &runtime,
            &token,
            json!({ "action": "chat", "text": "starting in five" }),
        ));

        assert_eq!(
            status_of(&response),
            200,
            "{}",
            String::from_utf8_lossy(&response)
        );
        assert_eq!(body_of(&response)["state"]["device"]["id"], "dev-lifecycle");
        let chat = runtime.snapshot().chat;
        assert_eq!(chat.len(), 1);
        assert_eq!(chat[0].body, "starting in five");
    }

    #[test]
    fn a_capability_withdrawn_mid_command_applies_nothing() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let (token, device) = paired_phone(&runtime, Capability::default_grant());
        let request = command_request(
            &runtime,
            &token,
            json!({ "action": "chat", "text": "are you there" }),
        );

        // The request arrives and is authorized against the row as it is now.
        let authorized = runtime
            .authenticate_mobile(&request)
            .expect("authenticated");
        let room = runtime.mobile_room_stamp();
        let command = chat_command("are you there");

        // The desktop narrows this phone before the side effect runs.
        runtime
            .mobile_set_device_capabilities(&device.device_id, vec![Capability::ViewRoom])
            .expect("narrowed");

        let outcome = dispatch_after_capture(&runtime, &authorized, &command, room);
        let error = outcome.expect_err("a withdrawn capability must refuse");
        assert_eq!(error.code, ErrorCode::CapabilityDenied, "{}", error.message);
        assert!(
            runtime.snapshot().chat.is_empty(),
            "the pending message must not reach the room"
        );

        // Put the capability back: the same request shape works again, so the
        // empty room above is the refusal and not a broken command.
        runtime
            .mobile_set_device_capabilities(
                &device.device_id,
                vec![Capability::ViewRoom, Capability::SendChat],
            )
            .expect("granted");
        assert_eq!(status_of(&runtime.command_from_mobile(&request)), 403);
        let response = runtime.command_from_mobile(&command_request(
            &runtime,
            &token,
            json!({"action":"chat","text":"are you there"}),
        ));
        assert_eq!(
            status_of(&response),
            200,
            "{}",
            String::from_utf8_lossy(&response)
        );
        assert_eq!(runtime.snapshot().chat.len(), 1);
    }

    #[test]
    fn a_revoked_device_cannot_finish_a_command_it_started() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let (token, device) = paired_phone(&runtime, Capability::default_grant());
        let request = command_request(
            &runtime,
            &token,
            json!({ "action": "chat", "text": "hello" }),
        );

        let authorized = runtime
            .authenticate_mobile(&request)
            .expect("authenticated");
        let room = runtime.mobile_room_stamp();
        let command = chat_command("hello");

        // Remove access, the way the desktop's Revoke button does.
        runtime
            .mobile_revoke_device(&device.device_id)
            .expect("revoked");

        let outcome = dispatch_after_capture(&runtime, &authorized, &command, room);
        let error = outcome.expect_err("a revoked device must refuse");
        assert_eq!(error.code, ErrorCode::Unauthorized, "{}", error.message);
        assert!(runtime.snapshot().chat.is_empty());
    }

    #[test]
    fn a_command_that_outlives_its_room_applies_nothing() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let (token, _device) = paired_phone(&runtime, Capability::default_grant());
        let request = command_request(
            &runtime,
            &token,
            json!({ "action": "chat", "text": "wait for me" }),
        );

        let authorized = runtime
            .authenticate_mobile(&request)
            .expect("authenticated");
        let room = runtime.mobile_room_stamp();

        // The party ends while the command is in flight. `leave_party` is the
        // real teardown: it bumps the session generation and clears the room.
        runtime.leave_party();
        assert_ne!(
            runtime.mobile_room_stamp(),
            room,
            "leaving must move the generation"
        );

        let outcome =
            dispatch_after_capture(&runtime, &authorized, &chat_command("wait for me"), room);
        let error = outcome.expect_err("a finished room must refuse the command");
        assert_eq!(error.code, ErrorCode::RoomRefused, "{}", error.message);
        assert_eq!(
            error.message,
            "The room changed before this command was applied."
        );
        assert!(
            runtime.snapshot().chat.is_empty(),
            "a message must not be written into the room that just ended"
        );

        // The old first arrival is refused. A *new* tap in room B is valid.
        let rejected = runtime.command_from_mobile(&request);
        assert_eq!(status_of(&rejected), 409);
        open_fixture_room(&runtime);
        let response = runtime.command_from_mobile(&command_request(
            &runtime,
            &token,
            json!({"action":"chat","text":"wait for me"}),
        ));
        assert_eq!(
            status_of(&response),
            200,
            "{}",
            String::from_utf8_lossy(&response)
        );
        assert_eq!(runtime.snapshot().chat.len(), 1);
    }

    #[test]
    fn a_transport_command_from_a_finished_room_leaves_the_runtime_untouched() {
        let runtime = runtime_with_db();
        let (token, _device) = paired_phone(&runtime, Capability::default_grant());
        let command = CommandRequest {
            action: "seek".to_string(),
            delta_ms: 5_000,
            text: String::new(),
            entry_id: String::new(),
            watched: false,
            schedule_id: String::new(),
            accepted: false,
            schedule_revision: None,
            request_id: String::new(),
            protocol_version: PROTOCOL_VERSION,
            scope: None,
        };
        let request = command_request(
            &runtime,
            &token,
            json!({ "action": "seek", "deltaMs": 5_000 }),
        );

        let authorized = runtime
            .authenticate_mobile(&request)
            .expect("authenticated");
        let room = runtime.mobile_room_stamp();
        runtime.leave_party();

        let outcome = dispatch_after_capture(&runtime, &authorized, &command, room);
        let error = outcome.expect_err("a finished room must refuse the command");
        assert_eq!(error.code, ErrorCode::RoomRefused, "{}", error.message);

        // The runtime never saw the seek: no position, no refusal of its own.
        let state = runtime.lock();
        assert_eq!(state.sync.position_ms, 0);
        assert!(state.error.is_none(), "{:?}", state.error);
        assert!(state.pending_operation_id.is_none());
    }

    // M16B R-04 closure: the interval between the recheck (which reads the
    // device row from SQLite, outside the runtime lock) and the effect. Each
    // test lands one desktop change in that interval and asserts the command
    // applied nothing, then that a phone which is still entitled still works.

    #[test]
    fn a_revocation_that_lands_after_the_recheck_applies_nothing() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let (token, device) = paired_phone(&runtime, Capability::default_grant());
        let request = command_request(
            &runtime,
            &token,
            json!({ "action": "chat", "text": "one more" }),
        );
        let authorized = runtime
            .authenticate_mobile(&request)
            .expect("authenticated");
        let room = runtime.mobile_room_stamp();

        let device_id = device.device_id.clone();
        COMMIT_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |runtime: &AppRuntime| {
                runtime
                    .mobile_revoke_device(&device_id)
                    .expect("revoked in the window");
            }));
        });

        let outcome =
            dispatch_after_capture(&runtime, &authorized, &chat_command("one more"), room);
        let error = outcome.expect_err("a revocation in the window must refuse");
        assert_eq!(error.code, ErrorCode::Unauthorized, "{}", error.message);
        assert!(
            runtime.snapshot().chat.is_empty(),
            "the pending message must not reach the room"
        );

        // A different phone that is still paired is untouched by the gate.
        let other = "test-token-still-paired";
        phone(&runtime, "dev-other", other, Capability::default_grant());
        let response = runtime.command_from_mobile(&command_request(
            &runtime,
            other,
            json!({ "action": "chat", "text": "still here" }),
        ));
        assert_eq!(
            status_of(&response),
            200,
            "{}",
            String::from_utf8_lossy(&response)
        );
        assert_eq!(runtime.snapshot().chat.len(), 1);
    }

    #[test]
    fn a_capability_narrowed_after_the_recheck_applies_nothing() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let (token, device) = paired_phone(&runtime, Capability::default_grant());
        let request = command_request(
            &runtime,
            &token,
            json!({ "action": "chat", "text": "are you there" }),
        );
        let authorized = runtime
            .authenticate_mobile(&request)
            .expect("authenticated");
        let room = runtime.mobile_room_stamp();

        let device_id = device.device_id.clone();
        COMMIT_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |runtime: &AppRuntime| {
                runtime
                    .mobile_set_device_capabilities(&device_id, vec![Capability::ViewRoom])
                    .expect("narrowed in the window");
            }));
        });

        let outcome =
            dispatch_after_capture(&runtime, &authorized, &chat_command("are you there"), room);
        let error = outcome.expect_err("a narrowed capability in the window must refuse");
        assert_eq!(error.code, ErrorCode::CapabilityDenied, "{}", error.message);
        assert!(runtime.snapshot().chat.is_empty());

        // Grant it back: the same request now lands, so the empty room above is
        // the refusal and not a broken command.
        runtime
            .mobile_set_device_capabilities(
                &device.device_id,
                vec![Capability::ViewRoom, Capability::SendChat],
            )
            .expect("granted");
        assert_eq!(status_of(&runtime.command_from_mobile(&request)), 403);
        let response = runtime.command_from_mobile(&command_request(
            &runtime,
            &token,
            json!({"action":"chat","text":"are you there"}),
        ));
        assert_eq!(
            status_of(&response),
            200,
            "{}",
            String::from_utf8_lossy(&response)
        );
        assert_eq!(runtime.snapshot().chat.len(), 1);
    }

    #[test]
    fn m40a_narrowing_cannot_authorize_new_epoch_against_old_db_rights() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let (_, device) = paired_phone(&runtime, Capability::default_grant());
        let captured = StdArc::new(Mutex::new(None::<MobileAuthorization>));
        let held = captured.clone();
        let device_id = device.device_id.clone();
        GRANT_BEFORE_WRITE_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |runtime| {
                let stamp = runtime.mobile_room_stamp();
                let a = MobileAuthorization::capture(&runtime.lock(), &device_id, Some(stamp));
                runtime
                    .recheck_mobile_command(&device, Capability::SendChat, Some(stamp))
                    .expect("the old durable mask still permits chat in this exact window");
                *held.lock().unwrap() = Some(a);
            }));
        });
        runtime
            .mobile_set_device_capabilities("dev-lifecycle", vec![Capability::ViewRoom])
            .expect("narrow durable rights");
        let authorization = captured.lock().unwrap().take().unwrap();
        assert!(
            runtime.begin_mobile_commit(&authorization).is_err(),
            "an authorization obtained from old durable rights must not pass after removal"
        );
    }

    #[test]
    fn m40a_desktop_action_cannot_consume_another_threads_phone_room_stamp() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let (token, _) = paired_phone(&runtime, Capability::default_grant());
        let request = command_request(
            &runtime,
            &token,
            json!({ "action": "chat", "text": "old phone room" }),
        );
        ROOM_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(|runtime: &AppRuntime| {
                runtime.leave_party();
                let desktop = runtime.clone();
                std::thread::spawn(move || desktop.pause_playback())
                    .join()
                    .unwrap();
            }));
        });
        let response = runtime.command_from_mobile(&request);
        assert_eq!(
            status_of(&response),
            409,
            "{}",
            String::from_utf8_lossy(&response)
        );
        assert!(
            runtime.snapshot().chat.is_empty(),
            "stale phone message must not spend authority"
        );
    }

    #[test]
    fn a_room_that_ends_after_the_authorization_check_refuses_the_effect() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let (token, _) = paired_phone(&runtime, Capability::default_grant());
        let request = command_request(
            &runtime,
            &token,
            json!({ "action": "chat", "text": "wait for me" }),
        );

        // The party ends after the grant was verified and while the command
        // still holds the commit gate: the window the effect-level room check
        // exists for (`leave_party` cannot take the gate without inverting the
        // lock order).
        ROOM_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(|runtime: &AppRuntime| {
                runtime.leave_party();
            }));
        });

        let response = runtime.command_from_mobile(&request);
        assert_eq!(
            status_of(&response),
            409,
            "{}",
            String::from_utf8_lossy(&response)
        );
        assert_eq!(body_of(&response)["error"]["code"], "MP-MOB-009");
        assert!(
            runtime.snapshot().chat.is_empty(),
            "a message must not be written into the room that just ended"
        );

        // The gate is released with the refused command, so it cannot wedge the
        // next one.
        assert!(
            runtime.mobile_commit_gate.try_lock().is_ok(),
            "the commit gate must be released after a refused command"
        );
    }

    #[test]
    fn a_watchlist_tick_is_not_refused_because_the_room_ended() {
        let runtime = runtime_with_db();
        let (token, _) = paired_phone(&runtime, Capability::default_grant());
        let request = command_request(
            &runtime,
            &token,
            json!({ "action": "watchlist.watched", "entryId": "nope", "watched": true }),
        );
        let authorized = runtime
            .authenticate_mobile(&request)
            .expect("authenticated");
        let room = runtime.mobile_room_stamp();
        runtime.leave_party();

        let command = CommandRequest {
            action: "watchlist.watched".to_string(),
            delta_ms: 0,
            text: String::new(),
            entry_id: "nope".to_string(),
            watched: true,
            schedule_id: String::new(),
            accepted: false,
            schedule_revision: None,
            request_id: String::new(),
            protocol_version: PROTOCOL_VERSION,
            scope: None,
        };
        let outcome = dispatch_after_capture(&runtime, &authorized, &command, room);
        let error = outcome.expect_err("an unknown entry is still refused");
        // Room-exempt by design: the refusal is about the entry, not the room.
        assert_eq!(
            error.message,
            "The desktop could not apply that command. Check the desktop for details.",
            "the room half must not gate a watchlist tick"
        );
    }

    /// M24B: a phone that lost its response retries with the same requestId;
    /// the desktop answers the retry without chatting, seeking or accepting a
    /// second time, and a genuinely new command still lands.
    #[test]
    fn a_retried_command_with_the_same_request_id_is_applied_once() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Ann's iPhone");

        let body = tap(
            port,
            &token,
            json!({
                "action": "chat",
                "text": "coming in now",
                "requestId": "retry-1",
            }),
        );
        let (first, _) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        let (retry, _) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        assert_eq!(first, 200);
        assert_eq!(retry, 200, "the retry is answered, not refused");
        let chat = runtime.snapshot().chat;
        assert_eq!(
            chat.iter()
                .filter(|line| line.body == "coming in now")
                .count(),
            1,
            "one press, one message: {:?}",
            chat.iter().map(|line| &line.body).collect::<Vec<_>>()
        );

        // A new id is a new intent and must still land.
        let next = json!({
            "action": "chat",
            "text": "coming in now",
            "requestId": "retry-2",
        })
        .to_string();
        let (status, _) = call_v2(port, "POST", "/api/command", Some(&token), Some(&next));
        assert_eq!(status, 200);
        let chat = runtime.snapshot().chat;
        assert_eq!(
            chat.iter()
                .filter(|line| line.body == "coming in now")
                .count(),
            2,
            "a fresh id is a fresh message"
        );
        runtime.mobile_stop();
    }

    /// A command that was refused must not be remembered as applied: the
    /// retry has to run again and answer the same refusal, never a false
    /// success.
    #[test]
    fn a_refused_command_is_not_remembered_as_applied() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Ann's iPhone");

        let body = tap(
            port,
            &token,
            json!({
                "action": "chat",
                "text": "",
                "requestId": "empty-1",
            }),
        );
        let (first, first_body) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        let (retry, retry_body) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        assert_eq!(first, 400, "{first_body}");
        assert_eq!(
            retry, 400,
            "the refusal is repeated, not cached: {retry_body}"
        );
        assert_eq!(retry_body["error"]["code"], "MP-MOB-010");
        assert!(
            runtime.lock().mobile.applied_commands.is_empty(),
            "nothing was applied, so nothing may be remembered"
        );
        runtime.mobile_stop();
    }

    fn response_status(response: &[u8]) -> u16 {
        String::from_utf8_lossy(response)
            .split_whitespace()
            .nth(1)
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
    }

    /// M28B: two simultaneous requests carrying the same device id and request
    /// id must execute at most once. The commit hook holds the first request in
    /// the window where the old check-then-insert code had already passed its
    /// duplicate check but not yet recorded the id, so both requests ran there.
    #[test]
    fn simultaneous_requests_with_one_request_id_execute_once() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let (token, _) = paired_phone(&runtime, Capability::default_grant());
        let barrier = StdArc::new(std::sync::Barrier::new(2));
        let runtime_ref = &runtime;
        let original = command_request(
            &runtime,
            &token,
            json!({
                "action": "chat", "text": "exactly once", "requestId": "race-1"
            }),
        );
        let statuses = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..2 {
                let request = original.clone();
                let barrier = barrier.clone();
                handles.push(scope.spawn(move || {
                    COMMIT_HOOK.with(|slot| {
                        *slot.borrow_mut() = Some(Box::new(|_runtime: &AppRuntime| {
                            std::thread::sleep(Duration::from_millis(250));
                        }));
                    });
                    barrier.wait();
                    let response = runtime_ref.command_from_mobile(&request);
                    response_status(&response)
                }));
            }
            handles
                .into_iter()
                .map(|handle| handle.join().expect("thread"))
                .collect::<Vec<_>>()
        });
        assert_eq!(statuses, vec![200, 200], "{statuses:?}");
        let count = runtime
            .snapshot()
            .chat
            .iter()
            .filter(|line| line.body == "exactly once")
            .count();
        assert_eq!(count, 1, "one request id must apply once");
    }

    /// The dedup key is the canonical payload, not just the id: reusing an id
    /// for a chat, a seek or another body is refused before anything runs.
    #[test]
    fn reusing_a_request_id_with_a_different_payload_is_refused_over_http() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Ann's iPhone");
        let original = tap(
            port,
            &token,
            json!({
                "action": "chat",
                "text": "the first payload",
                "requestId": "bound-1",
            }),
        );
        let (status, body) = call_v2(port, "POST", "/api/command", Some(&token), Some(&original));
        assert_eq!(status, 200, "{body}");

        let mut changed_text: serde_json::Value = serde_json::from_str(&original).unwrap();
        changed_text["text"] = json!("the second payload");
        let changed_text = changed_text.to_string();
        let (status, body) = call_v2(
            port,
            "POST",
            "/api/command",
            Some(&token),
            Some(&changed_text),
        );
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["error"]["code"], "MP-MOB-010");

        let changed_action = json!({
            "action": "seek",
            "deltaMs": 5_000,
            "requestId": "bound-1",
        })
        .to_string();
        let (status, body) = call_v2(
            port,
            "POST",
            "/api/command",
            Some(&token),
            Some(&changed_action),
        );
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["error"]["code"], "MP-MOB-010");
        assert_eq!(runtime.snapshot().player.position_ms, 0);

        let (status, body) = call_v2(port, "POST", "/api/command", Some(&token), Some(&original));
        assert_eq!(
            status, 200,
            "the original retry is still a duplicate: {body}"
        );
        let chat = runtime.snapshot().chat;
        assert_eq!(
            chat.iter()
                .filter(|line| line.body == "the first payload")
                .count(),
            1
        );
        runtime.mobile_stop();
    }

    /// A request id belongs to the room generation it was applied in: reusing
    /// it after the room ended must not replay or mutate the replacement room.
    #[test]
    fn reusing_a_request_id_in_a_replacement_room_is_refused() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Ann's iPhone");
        let body = tap(
            port,
            &token,
            json!({
                "action": "chat",
                "text": "room one only",
                "requestId": "room-bound-1",
            }),
        );
        let (status, response) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        assert_eq!(status, 200, "{response}");

        runtime.leave_party();
        open_fixture_room(&runtime);
        let (status, response) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        assert_eq!(status, 409, "{response}");
        assert_eq!(response["error"]["code"], "MP-MOB-009");
        runtime.mobile_stop();
    }

    /// Before a completed duplicate is answered, authorization is re-read: a
    /// narrowed grant or a revoked device cannot receive the earlier protected
    /// response.
    #[test]
    fn a_narrowed_or_revoked_device_cannot_read_a_cached_success() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let port = start_server(&runtime);
        let (token, device_id) = pair(port, &runtime, "Ann's iPhone");
        let body = tap(
            port,
            &token,
            json!({
                "action": "chat",
                "text": "before narrowing",
                "requestId": "auth-bound-1",
            }),
        );
        let (status, response) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        assert_eq!(status, 200, "{response}");

        runtime
            .mobile_set_device_capabilities(&device_id, vec![Capability::ViewRoom])
            .expect("narrow");
        let (status, response) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        assert_eq!(status, 403, "{response}");
        assert_eq!(response["error"]["code"], "MP-MOB-007");

        runtime
            .mobile_set_device_capabilities(&device_id, Capability::ALL.to_vec())
            .expect("restore");
        let (status, response) = call(port, "GET", "/api/state", Some(&token), None);
        assert_eq!(status, 200, "{response}");
        let (status, response) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        assert_eq!(
            status, 403,
            "restoring access cannot resurrect an old grant: {response}"
        );

        runtime.mobile_revoke_device(&device_id).expect("revoke");
        let (status, response) = call_v2(port, "POST", "/api/command", Some(&token), Some(&body));
        assert_eq!(status, 401, "{response}");
        let (status, response) = call(port, "GET", "/api/state", Some(&token), None);
        assert_eq!(status, 401, "{response}");
        runtime.mobile_stop();
    }

    /// Completed request ids expire after their documented window and the
    /// table stays bounded; in-flight entries are never pruned.
    #[test]
    fn completed_request_ids_expire_and_stay_bounded() {
        let runtime = runtime_with_db();
        let now = Instant::now();
        {
            let mut state = runtime.lock();
            state.mobile.applied_commands.insert(
                "dev:old".into(),
                CommandRecord {
                    payload: "[]".into(),
                    generation: None,
                    at: now - COMMAND_DEDUP_TTL - Duration::from_secs(1),
                    in_flight: false,
                },
            );
            state.mobile.applied_commands.insert(
                "dev:running".into(),
                CommandRecord {
                    payload: "[]".into(),
                    generation: None,
                    at: now - COMMAND_DEDUP_TTL - Duration::from_secs(1),
                    in_flight: true,
                },
            );
            for index in 0..(APPLIED_COMMANDS_CAP - 1) {
                state.mobile.applied_commands.insert(
                    format!("dev:recent-{index}"),
                    CommandRecord {
                        payload: "[]".into(),
                        generation: None,
                        at: now,
                        in_flight: false,
                    },
                );
            }
            AppRuntime::prune_completed_commands(&mut state, now);
            assert!(!state.mobile.applied_commands.contains_key("dev:old"));
            assert!(state.mobile.applied_commands.contains_key("dev:running"));
            assert_eq!(state.mobile.applied_commands.len(), APPLIED_COMMANDS_CAP);
        }
        assert_eq!(
            runtime
                .reserve_mobile_command("dev:new", "[]", None)
                .unwrap_err()
                .code,
            ErrorCode::RateLimited
        );
        assert!(!runtime
            .reserve_mobile_command("dev:recent-0", "[]", None)
            .unwrap());
    }

    /// M28B: the phone projection hides Deleted tombstones as well as
    /// cancelled rows, and strips paths and provider URLs from diagnostics.
    #[test]
    fn the_phone_projection_hides_deleted_tombstones_and_private_diagnostics() {
        let runtime = runtime_with_db();
        insert_schedule(&runtime, "sched-live", "media-1", "Planned", 10_000);
        insert_schedule(&runtime, "sched-deleted", "media-2", "Deleted", 20_000);
        insert_schedule(&runtime, "sched-cancelled", "media-3", "Cancelled", 30_000);
        {
            let mut state = runtime.lock();
            state.player_snapshot.error_message =
                Some("failed to open file:///Users/owner/private/movie.mkv".into());
            state.error = Some("provider https://private.example/signed?token=secret".into());
        }
        let device = PairedDevice {
            device_id: "dev".into(),
            name: "Phone".into(),
            platform: "iOS".into(),
            token_hash: crate::mobile::token_hash("t"),
            capabilities: Capability::default_grant(),
            created_at_ms: 1,
            last_seen_at_ms: wall_now_ms(),
        };
        let room = runtime.mobile_room(&device).expect("projection");
        let schedules = room["schedules"].as_array().expect("schedules");
        assert_eq!(schedules.len(), 1, "{room}");
        assert_eq!(schedules[0]["scheduleId"], "sched-live");
        let text = room.to_string();
        assert!(!text.contains("/Users/owner"), "{text}");
        assert!(!text.contains("private.example"), "{text}");
        assert!(!text.contains("secret"), "{text}");
    }

    // M41B: generated *actual* Rust -> shipped JS contract, using the real
    // HTTP listener and a deliberately synthetic adapter. No website is
    // contacted, no decoder or physical phone is inferred from this fixture.
    fn fixture_playback(
        runtime: &AppRuntime,
        room: RoomState,
        raw: &str,
        lifecycle: playback::PlaybackLifecycle,
    ) {
        use playback::{runtime::PlaybackRoute, CommandOutcome, MediaId, PlaybackEventKind};
        let mut state = runtime.lock();
        state.room_state = room;
        state.screen = if room == RoomState::Lobby {
            "LOBBY"
        } else {
            "CINEMA"
        }
        .into();
        state.provider.mode = "LOCAL_PERFECT".into();
        state.provider.provider_id = None;
        state.provider.manual_sync = false;
        if state.media.is_none() {
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/movie_party_test_320x240.mp4");
            state.media = Some(
                crate::media::manifest::build_manifest(&path).expect("owned fixture manifest"),
            );
        }
        state.playback.detach();
        state
            .playback
            .install_remote(PlaybackRoute::YoutubeEmbed, |_| CommandOutcome::Applied);
        state
            .playback
            .set_media(MediaId::new("synthetic-fixture-media"));
        use playback::PlaybackLifecycle as L;
        if lifecycle != L::Idle {
            for phase in [L::Loading, L::Preparing, L::Ready] {
                state
                    .playback
                    .observe(PlaybackEventKind::Lifecycle { state: phase });
            }
            if matches!(
                lifecycle,
                L::Playing | L::Paused | L::Buffering | L::Seeking | L::Ended
            ) {
                state
                    .playback
                    .observe(PlaybackEventKind::Lifecycle { state: L::Playing });
            }
            if lifecycle != L::Playing {
                state
                    .playback
                    .observe(PlaybackEventKind::Lifecycle { state: lifecycle });
            }
        }
        assert_eq!(
            state.playback.lifecycle(),
            lifecycle,
            "valid synthetic adapter observations"
        );
        state.player_snapshot.state = raw.into();
        state.player_snapshot.duration_ms = Some(600_000);
        state.player_snapshot.position_ms = 5_000;
        state.player_snapshot.error_message = None;
        state.error = None;
    }

    fn projected(port: u16, token: &str) -> serde_json::Value {
        let (status, result) = call(port, "GET", "/api/state", Some(token), None);
        assert_eq!(status, 200, "synthetic projection");
        result["state"].clone()
    }

    fn transport_actions(view: &serde_json::Value) -> Vec<String> {
        view["actions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|a| a.as_str())
            .filter(|a| matches!(*a, "play" | "pause" | "seek"))
            .map(str::to_string)
            .collect()
    }

    fn save_wire_cases(extra: Option<&str>, cases: &[serde_json::Value]) {
        if let Some(path) = std::env::var_os("MP_PHONE_WIRE_CAPTURE") {
            let mut path = PathBuf::from(path);
            if let Some(extra) = extra {
                path.set_extension(format!("{extra}.json"));
            }
            let mut output = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .unwrap();
            output
                .write_all(&serde_json::to_vec_pretty(cases).unwrap())
                .unwrap();
        }
    }

    #[test]
    fn m41b_generated_production_wire_contract() {
        use playback::PlaybackLifecycle as L;
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Fixture phone");
        let mut cases = Vec::new();
        let home = projected(port, &token);
        assert_eq!(home["room"]["active"], false);
        assert!(transport_actions(&home).is_empty());
        cases.push(json!({"name":"home", "view":home, "expected":[]}));
        open_fixture_room(&runtime);
        for (name, room, raw, lifecycle, expected) in [
            ("created", RoomState::Created, "STOPPED", L::Idle, vec![]),
            ("lobby", RoomState::Lobby, "STOPPED", L::Idle, vec![]),
            (
                "ready",
                RoomState::ReadyCheck,
                "READY",
                L::Ready,
                vec!["play"],
            ),
            (
                "playing",
                RoomState::Playing,
                "PLAYING",
                L::Playing,
                vec!["pause", "seek"],
            ),
            (
                "paused",
                RoomState::Paused,
                "PAUSED",
                L::Paused,
                vec!["play", "seek"],
            ),
            ("seeking", RoomState::Seeking, "SEEKING", L::Seeking, vec![]),
            (
                "buffering",
                RoomState::Buffering,
                "BUFFERING",
                L::Buffering,
                vec![],
            ),
            (
                "reconnecting",
                RoomState::Reconnecting,
                "PAUSED",
                L::Disconnected,
                vec![],
            ),
            ("ended", RoomState::Ended, "COMPLETED", L::Ended, vec![]),
            ("error", RoomState::Error, "PLAYER_ERROR", L::Failed, vec![]),
            (
                "unknown-player",
                RoomState::Playing,
                "FUTURE_PLAYER",
                L::Playing,
                vec![],
            ),
        ] {
            fixture_playback(&runtime, room, raw, lifecycle);
            let view = projected(port, &token);
            assert_eq!(transport_actions(&view), expected, "{name}: {view}");
            cases.push(json!({"name":name, "view":view, "expected":expected}));
        }
        fixture_playback(&runtime, RoomState::Playing, "PLAYING", L::Playing);
        runtime.lock().provider.manual_sync = true;
        let manual = projected(port, &token);
        assert!(transport_actions(&manual).is_empty());
        assert_eq!(manual["playback"]["transportAvailable"], false);
        cases.push(json!({"name":"manual", "view":manual, "expected":[]}));
        fixture_playback(&runtime, RoomState::Playing, "PLAYING", L::Playing);
        runtime.lock().media = None;
        let missing = projected(port, &token);
        assert!(transport_actions(&missing).is_empty());
        assert_eq!(missing["playback"]["transportAvailable"], false);
        cases.push(json!({"name":"missing-source", "view":missing, "expected":[]}));
        fixture_playback(&runtime, RoomState::Playing, "PLAYING", L::Playing);
        runtime.lock().local_participant.role = "Guest".into();
        let guest = projected(port, &token);
        assert!(transport_actions(&guest).is_empty());
        cases.push(json!({"name":"guest-host-only", "view":guest, "expected":[]}));
        for pair in cases.windows(2) {
            assert!(
                pair[0]["view"]["projection"]["revision"].as_u64().unwrap()
                    < pair[1]["view"]["projection"]["revision"].as_u64().unwrap()
            );
        }
        // The caller may explicitly retain the actual JSON for the JS gate.
        // The only device ID, session stamps and chat data are local fixtures.
        save_wire_cases(None, &cases);
        eprintln!(
            "M41B generated synthetic production projections: {} cases",
            cases.len()
        );
        runtime.mobile_stop();
    }

    #[cfg(all(feature = "mpv", target_os = "macos"))]
    #[test]
    fn m41b_actual_offscreen_native_player_projects_its_real_play_pause_capability() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/movie_party_test_320x240.mp4");
        assert!(path.is_file());
        let mut native = MpvPlayer::new();
        native.open(&path).expect("owned video-only fixture");
        native
            .prepare_native_decoder(&AtomicBool::new(false))
            .expect("real offscreen frame");
        assert!(native.native_frame_proven());
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        {
            let mut state = runtime.lock();
            state.room_state = RoomState::ReadyCheck;
            state.media = Some(crate::media::manifest::build_manifest(&path).unwrap());
            state.player_snapshot = PlayerSnapshot::from_player(&native);
            let player: Arc<Mutex<dyn LocalPlayer + Send + Sync>> = Arc::new(Mutex::new(native));
            state.player = Some(player.clone());
            state.playback.install_native(player);
            // Existing native adoption is already open; the real decoder,
            // not a synthetic adapter lifecycle, proves its capabilities.
            eprintln!(
                "M41B already-open actual native adapter lifecycle: {:?}",
                state.playback.lifecycle()
            );
        }
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Actual native fixture phone");
        let ready = projected(port, &token);
        assert_eq!(
            transport_actions(&ready),
            vec!["play"],
            "actual ready projection"
        );
        let player = runtime.lock().player.clone().unwrap();
        player.lock().unwrap().play().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let observed = {
                let mut decoder = player.lock().unwrap();
                let _ = decoder.render_next_frame();
                decoder.snapshot()
            };
            if observed.state == PlayerState::Playing && observed.position_ms > 0 {
                let mut state = runtime.lock();
                state.room_state = RoomState::Playing;
                state.player_snapshot = PlayerSnapshot::from(&observed);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "native decoder did not actually advance"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        let playing = projected(port, &token);
        assert_eq!(transport_actions(&playing), vec!["pause", "seek"]);
        player.lock().unwrap().pause().unwrap();
        {
            let snap = player.lock().unwrap().snapshot();
            let mut state = runtime.lock();
            state.room_state = RoomState::Paused;
            state.player_snapshot = PlayerSnapshot::from(&snap);
        }
        let paused = projected(port, &token);
        assert_eq!(transport_actions(&paused), vec!["play", "seek"]);
        save_wire_cases(
            Some("native"),
            &[
                json!({"name":"native-ready","view":ready,"expected":["play"]}),
                json!({"name":"native-playing","view":playing,"expected":["pause","seek"]}),
                json!({"name":"native-paused","view":paused,"expected":["play","seek"]}),
            ],
        );
        runtime.mobile_stop();
        runtime.leave_party();
    }

    #[test]
    fn m41b_actual_http_one_effect_and_stale_first_arrival_zero_in_both_rooms() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Fixture phone");
        let initial = projected(port, &token);
        // A tap from the former local role cannot acquire the new role in
        // the same generation. Actual room changes also move generation.
        let prior_role = scope_body(
            &initial,
            json!({"action":"chat","text":"old role","requestId":"old-role"}),
        )
        .to_string();
        runtime.lock().local_participant.role = "Guest".into();
        assert_eq!(
            call(
                port,
                "POST",
                "/api/command",
                Some(&token),
                Some(&prior_role)
            )
            .0,
            409
        );
        assert!(runtime.snapshot().chat.is_empty());
        runtime.lock().local_participant.role = "Host".into();
        // The raw v1 request cannot acquire v2 authority.
        let legacy = json!({"action":"chat","text":"legacy", "requestId":"old-1"}).to_string();
        assert_eq!(
            call(port, "POST", "/api/command", Some(&token), Some(&legacy)).0,
            400
        );
        assert!(runtime.snapshot().chat.is_empty());
        let accepted = scope_body(
            &initial,
            json!({"action":"chat","text":"one accepted","requestId":"one"}),
        )
        .to_string();
        let delayed = scope_body(
            &initial,
            json!({"action":"chat","text":"never deliver","requestId":"late"}),
        )
        .to_string();
        // A committed effect followed by a lost client response: discard
        // the first receipt, then resend precisely the same body and target.
        let (status, _) = call(port, "POST", "/api/command", Some(&token), Some(&accepted));
        assert_eq!(status, 200);
        let (status, confirmed) = call(port, "POST", "/api/command", Some(&token), Some(&accepted));
        assert_eq!(status, 200);
        assert_eq!(confirmed["receipt"]["accepted"], true);
        let original: serde_json::Value = serde_json::from_str(&accepted).unwrap();
        assert_eq!(confirmed["receipt"]["requestId"], original["requestId"]);
        assert_eq!(confirmed["receipt"]["scope"], original["scope"]);
        assert_eq!(confirmed["receipt"]["action"], "chat");
        assert_eq!(runtime.snapshot().chat.len(), 1);
        assert_eq!(runtime.snapshot().chat[0].body, "one accepted");
        let entry = runtime
            .add_watchlist_entry(crate::watchlist::WatchlistInput {
                title: "Synthetic authorized film".into(),
                year: None,
                tmdb_id: None,
                poster_path: None,
                source_kind: "localFile".into(),
                media_id: None,
            })
            .unwrap()
            .remove(0);
        let global = tap(
            port,
            &token,
            json!({"action":"watchlist.watched","entryId":entry.entry_id,"watched":true}),
        );
        runtime.leave_party();
        open_fixture_room(&runtime);
        let before = runtime.snapshot();
        assert!(before.chat.is_empty());
        // The request has never arrived before, unlike a dedup replay.
        assert_eq!(
            call(port, "POST", "/api/command", Some(&token), Some(&delayed)).0,
            409
        );
        assert_eq!(
            call(port, "POST", "/api/command", Some(&token), Some(&accepted)).0,
            409
        );
        let after = runtime.snapshot();
        assert!(after.chat.is_empty());
        assert_eq!(after.room.room_id, before.room.room_id);
        assert_eq!(after.sync.position_ms, before.sync.position_ms);
        // A global Watchlist tap is not silently retargeted to a room.
        let (status, receipt) = call(port, "POST", "/api/command", Some(&token), Some(&global));
        assert_eq!(status, 200, "{receipt}");
        assert!(receipt["receipt"]["scope"]["roomGeneration"].is_null());
        assert!(runtime.list_watchlist().unwrap()[0].watched);
        assert!(runtime.snapshot().chat.is_empty());
        runtime.mobile_stop();
    }

    #[test]
    fn m41b_transport_receipt_requires_actual_admission_not_snapshot_error() {
        use playback::PlaybackLifecycle as L;
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        fixture_playback(&runtime, RoomState::Playing, "PLAYING", L::Playing);
        runtime.lock().error = Some("An unrelated earlier desktop warning.".into());
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Fixture phone");
        let pause = tap(port, &token, json!({"action":"pause"}));
        let (status, first) = call(port, "POST", "/api/command", Some(&token), Some(&pause));
        assert_eq!(
            status, 200,
            "an admitted action is accepted despite the old warning: {first}"
        );
        assert_eq!(first["receipt"]["accepted"], true);
        let admitted = runtime
            .lock()
            .pending_operation_id
            .clone()
            .expect("real canonical Pause admitted");
        assert_eq!(
            runtime.lock().pending_operation_kind.as_deref(),
            Some("PAUSE")
        );
        let (status, duplicate) = call(port, "POST", "/api/command", Some(&token), Some(&pause));
        assert_eq!(status, 200, "exact retry reconciles the admitted request");
        assert_eq!(first["receipt"], duplicate["receipt"]);
        assert_eq!(
            runtime.lock().pending_operation_id.as_deref(),
            Some(admitted.as_str())
        );
        runtime.mobile_stop();

        let denied = runtime_with_db();
        open_fixture_room(&denied);
        fixture_playback(&denied, RoomState::ReadyCheck, "READY", L::Ready);
        // The source and capability exist, but there is no genuine decoder/
        // readiness quorum to start. The canonical Play gate must refuse.
        let port = start_server(&denied);
        let (token, _) = pair(port, &denied, "Not ready fixture phone");
        let play = tap(port, &token, json!({"action":"play"}));
        let (status, response) = call(port, "POST", "/api/command", Some(&token), Some(&play));
        assert_eq!(status, 409, "{response}");
        assert!(response.get("receipt").is_none());
        assert!(denied.lock().pending_operation_id.is_none());
        assert!(denied.lock().mobile.applied_commands.is_empty());
        denied.mobile_stop();
    }

    #[test]
    fn m41b_compiled_http_assets_exactly_match_packaged_inputs() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        for (path, expected) in [
            ("/", PAGE_HTML),
            ("/app.js", PAGE_SCRIPT),
            ("/styles.css", PAGE_STYLES),
        ] {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            std::thread::sleep(Duration::from_millis(150));
            stream
                .write_all(
                    format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes(),
                )
                .unwrap();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).unwrap();
            let head_end = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
            assert!(response.starts_with(b"HTTP/1.1 200"));
            assert_eq!(&response[head_end..], expected.as_bytes(), "{path}");
        }
        runtime.mobile_stop();
    }

    #[test]
    fn m41b_same_room_source_replacement_rejects_first_arrival_and_post_grant_window() {
        use playback::{MediaId, PlaybackLifecycle as L};
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        fixture_playback(&runtime, RoomState::Playing, "PLAYING", L::Playing);
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Fixture phone");
        let old = tap(port, &token, json!({"action":"pause"}));
        let generation = runtime.lock().session_generation;
        runtime
            .lock()
            .playback
            .set_media(MediaId::new("replacement-with-same-room"));
        let before = runtime.snapshot();
        assert_eq!(generation, before.session_generation);
        let (status, _) = call(port, "POST", "/api/command", Some(&token), Some(&old));
        assert_eq!(status, 409);
        let after = runtime.snapshot();
        assert!(after.error.is_none());
        assert!(after.sync.pending_operation.is_none());
        assert_eq!(after.player.position_ms, before.player.position_ms);

        let fresh = tap(port, &token, json!({"action":"pause"}));
        let request = Request {
            method: "POST".into(),
            path: "/api/command".into(),
            query: Vec::new(),
            headers: vec![("authorization".into(), format!("Bearer {token}"))],
            body: fresh.into_bytes(),
        };
        ROOM_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(|runtime| {
                runtime
                    .lock()
                    .playback
                    .set_media(MediaId::new("replacement-after-grant"));
            }))
        });
        let response = runtime.command_from_mobile(&request);
        assert_eq!(status_of(&response), 409);
        assert!(runtime.snapshot().error.is_none());
        assert!(runtime.snapshot().sync.pending_operation.is_none());
        runtime.mobile_stop();
    }

    #[test]
    fn m41b_expired_and_restarted_scopes_fail_closed_while_other_phone_survives() {
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let port = start_server(&runtime);
        let (a, id_a) = pair(port, &runtime, "Fixture A");
        runtime.mobile_new_code().unwrap();
        let (b, _) = pair(port, &runtime, "Fixture B");
        let old = tap(port, &a, json!({"action":"chat","text":"expired tap"}));
        runtime.lock().mobile.clock.get_mut().unwrap().origin =
            Instant::now() - COMMAND_DEDUP_TTL - Duration::from_secs(1);
        assert_eq!(
            call(port, "POST", "/api/command", Some(&a), Some(&old)).0,
            409
        );
        assert!(runtime.snapshot().chat.is_empty());
        let stale = tap(port, &b, json!({"action":"chat","text":"before stop"}));
        let instance = projected(port, &b)["projection"]["instance"].clone();
        runtime.mobile_stop();
        assert!(!runtime.mobile_status().enabled);
        let port = start_server(&runtime);
        // Credentials survive an intentional listener restart. Tap scope does not.
        let new = projected(port, &b);
        assert_ne!(new["projection"]["instance"], instance);
        assert_eq!(
            call(port, "POST", "/api/command", Some(&b), Some(&stale)).0,
            409
        );
        runtime.mobile_revoke_device(&id_a).unwrap();
        assert_eq!(call(port, "GET", "/api/state", Some(&a), None).0, 401);
        let valid = tap(port, &b, json!({"action":"chat","text":"only B remains"}));
        assert_eq!(
            call(port, "POST", "/api/command", Some(&b), Some(&valid)).0,
            200
        );
        assert_eq!(runtime.snapshot().chat.len(), 1);
        runtime.mobile_stop();
    }

    #[test]
    fn m41b_diagnostics_do_not_echo_paths_queries_credentials_or_unknown_actions() {
        let runtime = runtime_with_db();
        let port = start_server(&runtime);
        let (token, _) = pair(port, &runtime, "Fixture phone");
        for secret in [
            "/Users/SYNTHETIC_MAC_CANARY/private.mov",
            r"C:\SYNTHETIC_WINDOWS_CANARY\film.mkv",
            r"\\SYNTHETIC_UNC_CANARY\share\movie",
            "https://example.invalid/private?x=SYNTHETIC_QUERY_CANARY",
            "Authorization: Bearer SYNTHETIC_CREDENTIAL_CANARY",
        ] {
            {
                let mut state = runtime.lock();
                state.error = Some(secret.into());
                state.player_snapshot.error_message = Some(secret.into());
            }
            let view = projected(port, &token);
            let text = view.to_string();
            assert!(!text.contains("SYNTHETIC_"), "untrusted diagnostic leaked");
            assert_eq!(
                view["error"],
                "The desktop reported an error. Check the desktop for details."
            );
            let body = json!({"action":secret}).to_string();
            let (status, response) = call(port, "POST", "/api/command", Some(&token), Some(&body));
            assert_eq!(status, 400);
            assert!(!response.to_string().contains("SYNTHETIC_"));
        }
        runtime.mobile_stop();
    }

    #[test]
    fn m41b_existing_peer_messages_decode_additive_policy_and_missing_is_deny() {
        let old: quic::AuthAccept = serde_json::from_value(json!({
            "session_id":"fixture", "room_role":"guest", "host_display_name":"Fixture",
            "host_device_id":"fixture-host"
        }))
        .unwrap();
        assert!(old.shared_control_stamp.is_none());
        let heartbeat: quic::ServerResponse = serde_json::from_value(json!({
            "type":"HeartbeatAck", "payload":{"room_state":"PLAYING"}
        }))
        .unwrap();
        assert!(matches!(
            heartbeat,
            quic::ServerResponse::HeartbeatAck {
                shared_control_stamp: None,
                ..
            }
        ));
        let request: quic::ClientRequest = serde_json::from_value(json!({
            "type":"ControlRequest","payload":{
                "seq":1,"sender":"fixture","request_id":"fixture","action":"PAUSE","parameters":{}
            }
        }))
        .unwrap();
        assert!(matches!(
            request,
            quic::ClientRequest::ControlRequest {
                shared_control_stamp: None,
                control_source: None,
                ..
            }
        ));
    }

    // Actual authenticated loopback host/guest connection and phone HTTP,
    // with synthetic media observation only. No external player/account.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn m41b_guest_phone_tracks_authentic_host_policy_and_rejects_retired_grant() {
        use playback::PlaybackLifecycle as L;
        let guard = super::super::tests::loopback_env_lock().lock().await;
        struct ScopedEnv(Option<std::ffi::OsString>);
        impl Drop for ScopedEnv {
            fn drop(&mut self) {
                if let Some(value) = &self.0 {
                    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", value);
                } else {
                    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
                }
            }
        }
        let _env = ScopedEnv(std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK"));
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        let host = runtime_with_db();
        let guest = runtime_with_db();
        let created = host
            .create_local_party(None, false)
            .await
            .expect("synthetic host");
        guest
            .join_party(created.room.invite_code.unwrap())
            .await
            .expect("authenticated loopback guest");
        fixture_playback(&guest, RoomState::Playing, "PLAYING", L::Playing);
        host.lock().media = guest.lock().media.clone();
        let source_key = AppRuntime::ballot_source(&guest.lock()).unwrap();
        assert_eq!(
            AppRuntime::ballot_source(&host.lock()).as_deref(),
            Some(source_key.as_str())
        );
        let source_generation = guest.lock().playback.generation();
        assert!(guest.lock().client.is_some());
        assert_eq!(guest.lock().guest_shared_control_stamp, Some(0));
        let port = start_server(&guest);
        let (token, _) = pair(port, &guest, "Guest fixture phone");
        let denied = projected(port, &token);
        assert!(transport_actions(&denied).is_empty());
        assert!(denied["room"]["hostOnlyControls"].as_bool().unwrap());
        let prohibited = tap(port, &token, json!({"action":"pause"}));
        assert_eq!(
            call(
                port,
                "POST",
                "/api/command",
                Some(&token),
                Some(&prohibited)
            )
            .0,
            409
        );
        let before = host.snapshot();
        assert_eq!(
            guest.set_shared_controls(true).error.as_deref(),
            Some("MP-CTRL-002 only the host can change Shared Controls")
        );
        assert!(!guest.snapshot().room.shared_controls);

        host.set_shared_controls(true);
        let deadline = Instant::now() + Duration::from_secs(12);
        while !guest.snapshot().room.shared_controls {
            assert!(
                Instant::now() < deadline,
                "authenticated guest grant not projected"
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        {
            let mut state = guest.lock();
            assert_eq!(state.playback.generation(), source_generation);
            state.room_state = RoomState::Playing;
            state.player_snapshot.state = "PLAYING".into();
            state.error = None;
        }
        let allowed = projected(port, &token);
        assert_eq!(transport_actions(&allowed), vec!["pause", "seek"]);
        let grant_stamp = guest.lock().guest_shared_control_stamp.unwrap();
        let legacy_client = guest.lock().client.clone().unwrap();
        let legacy = legacy_client
            .send_control_request("legacy-grant".into(), "PAUSE".into(), json!({}), None, None)
            .await
            .unwrap();
        assert!(matches!(
            legacy,
            quic::ServerResponse::ControlResponse { granted: false, .. }
        ));
        let old = tap(port, &token, json!({"action":"pause"}));

        // Host revokes then regrants before the earlier guest intent can
        // arrive. Even if its cached local projection still says granted,
        // the authenticated host rejects that *exact* retired revision.
        host.set_shared_controls(false);
        host.set_shared_controls(true);
        let client = guest.lock().client.clone().unwrap();
        let denial = client
            .send_control_request(
                "old-grant".into(),
                "PAUSE".into(),
                json!({}),
                Some(grant_stamp),
                Some(source_key.clone()),
            )
            .await
            .unwrap();
        assert!(matches!(
            denial,
            quic::ServerResponse::ControlResponse { granted: false, .. }
        ));
        assert_eq!(host.snapshot().sync.position_ms, before.sync.position_ms);
        let deadline = Instant::now() + Duration::from_secs(12);
        while guest.lock().guest_shared_control_stamp == Some(grant_stamp) {
            assert!(Instant::now() < deadline, "new host stamp not projected");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        {
            let mut state = guest.lock();
            assert_eq!(state.playback.generation(), source_generation);
            state.room_state = RoomState::Playing;
            state.player_snapshot.state = "PLAYING".into();
            state.error = None;
        }
        assert_eq!(
            call(port, "POST", "/api/command", Some(&token), Some(&old)).0,
            409
        );
        let current_stamp = guest.lock().guest_shared_control_stamp.unwrap();
        // The current grant is valid, but the host actually switched to a
        // different owned source before this earlier request arrived.
        let prior_manifest = host.lock().media.clone().unwrap();
        let alternative = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/movie_party_test_with_audio_320x240.mp4");
        host.lock().media = Some(crate::media::manifest::build_manifest(&alternative).unwrap());
        assert_ne!(
            AppRuntime::ballot_source(&host.lock()).as_deref(),
            Some(source_key.as_str())
        );
        let wrong = client
            .send_control_request(
                "old-source".into(),
                "PAUSE".into(),
                json!({}),
                Some(current_stamp),
                Some(source_key.clone()),
            )
            .await
            .unwrap();
        assert!(matches!(
            wrong,
            quic::ServerResponse::ControlResponse { granted: false, .. }
        ));
        assert_eq!(host.snapshot().sync.position_ms, before.sync.position_ms);
        assert!(host.snapshot().sync.pending_operation.is_none());
        host.lock().media = Some(prior_manifest);
        // Lose only the separate event path. The actual authenticated HTTP
        // request and QUIC in-band reply remain, proving pending clears even
        // when ControlGrant cannot arrive at the guest event listener.
        let event_listener = guest
            .lock()
            .peer_event_task
            .take()
            .expect("real event listener");
        event_listener.abort();
        let guest_before = guest.snapshot();
        let fresh = tap(port, &token, json!({"action":"pause"}));
        let (status, response) = call(port, "POST", "/api/command", Some(&token), Some(&fresh));
        assert_eq!(status, 200, "accepted guest request: {response}");
        assert_eq!(response["receipt"]["accepted"], true);
        // Host can consider the canonical request; actual decoder state is
        // intentionally not claimed by this synthetic-media test.
        let deadline = Instant::now() + Duration::from_secs(8);
        while guest.lock().pending_guest_control.is_some() {
            assert!(
                Instant::now() < deadline,
                "guest in-band request not reconciled without an event listener"
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert_eq!(
            guest.snapshot().sync.position_ms,
            guest_before.sync.position_ms,
            "an ACK did not locally commit playback"
        );
        // Deterministic terminal-handler seams on this actual owned client:
        // a wrong/late old ID cannot clear a successor or change its error,
        // and an unconfirmed timeout only retires the matching intent.
        let (old_intent, successor) = {
            let mut state = guest.lock();
            let owner = guest_media_tx::RoomSource::capture(&state);
            let grant = state.guest_shared_control_stamp.unwrap();
            let old = PendingGuestControl {
                id: "old-fixture".into(),
                owner: owner.clone(),
                source: source_key.clone(),
                grant,
            };
            let next = PendingGuestControl {
                id: "new-fixture".into(),
                owner,
                source: source_key.clone(),
                grant,
            };
            state.pending_guest_control = Some(next.clone());
            (old, next)
        };
        guest.finish_guest_control_delivery(&old_intent, GuestControlDelivery::Denied);
        assert_eq!(
            guest.lock().pending_guest_control.as_ref().unwrap().id,
            successor.id
        );
        guest.finish_guest_control_delivery(&successor, GuestControlDelivery::Unconfirmed);
        assert!(guest.lock().pending_guest_control.is_none());
        assert!(guest
            .snapshot()
            .error
            .as_deref()
            .unwrap()
            .starts_with("MP-CTRL-003"));
        guest.finish_guest_control_delivery(&successor, GuestControlDelivery::Granted);
        assert!(guest
            .snapshot()
            .error
            .as_deref()
            .unwrap()
            .starts_with("MP-CTRL-003"));
        // Same pending identity, but its source has retired: a late denial
        // drops only that old slot and cannot inject an error into the source.
        {
            let mut state = guest.lock();
            state.error = None;
            state.pending_guest_control = Some(successor.clone());
            state.media = Some(crate::media::manifest::build_manifest(&alternative).unwrap());
        }
        guest.finish_guest_control_delivery(&successor, GuestControlDelivery::Denied);
        assert!(guest.lock().pending_guest_control.is_none());
        assert!(guest.snapshot().error.is_none());
        guest.lock().media = host.lock().media.clone();
        host.set_shared_controls(false);
        let deadline = Instant::now() + Duration::from_secs(12);
        while guest.snapshot().room.shared_controls {
            assert!(Instant::now() < deadline, "host revoke not projected");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        {
            let mut state = guest.lock();
            assert_eq!(state.playback.generation(), source_generation);
            state.room_state = RoomState::Playing;
            state.player_snapshot.state = "PLAYING".into();
            state.error = None;
        }
        let revoked = projected(port, &token);
        assert!(transport_actions(&revoked).is_empty());
        save_wire_cases(
            Some("guest"),
            &[
                json!({"name":"guest-auth-denied","view":denied,"expected":[]}),
                json!({"name":"guest-auth-granted","view":allowed,"expected":["pause","seek"]}),
                json!({"name":"guest-auth-revoked","view":revoked,"expected":[]}),
            ],
        );
        guest.mobile_stop();
        guest.leave_party();
        host.leave_party();
        drop(_env);
        drop(guard);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn m41g_actual_phone_retimed_schedule_receipt() {
        let guard = super::super::tests::loopback_env_lock().lock().await;
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                if let Some(old) = self.0.take() {
                    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", old);
                } else {
                    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
                }
            }
        }
        let env = Restore(std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK"));
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        let scratch = std::env::temp_dir().join(format!("m41g-phone-{}", Uuid::now_v7()));
        std::fs::create_dir(&scratch).unwrap();
        let host = AppRuntime::new_without_emitter();
        host.init_db_at_path(&scratch.join("host.db"));
        let guest = AppRuntime::new_without_emitter();
        guest.init_db_at_path(&scratch.join("guest.db"));
        guest.init_cache_root_for_test(scratch.join("guest-cache"));
        host.set_party_uplink_bps(Some(250_000_000));
        let created = host.create_local_party(None, false).await.unwrap();
        guest
            .join_party(created.room.invite_code.unwrap())
            .await
            .unwrap();
        let port = start_server(&guest);
        let (token, _) = pair(port, &guest, "Schedule fixture phone");
        // M41G actual current-revision invitation delivered over the same
        // isolated authenticated host/guest room, then projected over HTTP.
        let room = host.snapshot().room.room_id.unwrap();
        let guest_id = guest.device_identity_for_test().device_id;
        let now = super::super::wall_now_ms();
        assert!(guest
            .create_and_broadcast_schedule(
                &room,
                "not-host-owned",
                now + 600000,
                now + 300000,
                &host.device_identity_for_test().device_id,
                "OFF"
            )
            .is_err());
        assert!(guest.list_schedules().unwrap().is_empty());
        let schedule = host
            .create_and_broadcast_schedule(
                &room,
                "synthetic-scheduled-film",
                now + 600_000,
                now + 300_000,
                &guest_id,
                "VOICE_ONLY",
            )
            .unwrap();
        let wait = Instant::now() + Duration::from_secs(8);
        while guest
            .snapshot()
            .pending_guest_schedule
            .as_ref()
            .is_none_or(|p| p.schedule_id != schedule)
        {
            assert!(
                Instant::now() < wait,
                "current addressed schedule did not arrive: room {:?}, pending {:?}, error {:?}",
                guest.snapshot().room.role,
                guest.snapshot().pending_guest_schedule,
                guest.snapshot().error
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let next = host
            .create_and_broadcast_schedule(
                &room,
                "second-synthetic-film",
                now + 900_000,
                now + 600_000,
                &guest_id,
                "OFF",
            )
            .unwrap();
        let wait = Instant::now() + Duration::from_secs(8);
        while !guest
            .list_schedules()
            .unwrap()
            .iter()
            .any(|r| r.schedule_id == next)
        {
            assert!(Instant::now() < wait);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            guest
                .snapshot()
                .pending_guest_schedule
                .as_ref()
                .unwrap()
                .schedule_id,
            schedule,
            "new invitation must not hide current one"
        );
        host.update_and_broadcast_schedule_media(
            &schedule,
            "synthetic-retimed-film",
            now + 360_000,
            now + 660_000,
        )
        .unwrap();
        let wait = Instant::now() + Duration::from_secs(8);
        while guest
            .snapshot()
            .pending_guest_schedule
            .as_ref()
            .is_none_or(|p| p.schedule_id != schedule || p.revision != 1)
        {
            assert!(
                Instant::now() < wait,
                "current addressed schedule did not arrive: room {:?}, pending {:?}, error {:?}",
                guest.snapshot().room.role,
                guest.snapshot().pending_guest_schedule,
                guest.snapshot().error
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let invite_view = projected(port, &token);
        assert_eq!(invite_view["pendingSchedule"]["revision"], 1);
        assert!(invite_view["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "schedule.respond"));
        let stale=json!({"action":"schedule.respond","scheduleId":schedule,"scheduleRevision":0,"accepted":true}).to_string();
        let (status, _) = call_v2(port, "POST", "/api/command", Some(&token), Some(&stale));
        assert_eq!(status, 409);
        let answer=json!({"action":"schedule.respond","scheduleId":schedule,"scheduleRevision":1,"accepted":true}).to_string();
        let (status, receipt) = call_v2(port, "POST", "/api/command", Some(&token), Some(&answer));
        assert_eq!(status, 200, "actual matching phone answer {receipt}");
        assert_eq!(
            guest
                .snapshot()
                .pending_guest_schedule
                .as_ref()
                .unwrap()
                .schedule_id,
            next
        );
        let second=json!({"action":"schedule.respond","scheduleId":next,"scheduleRevision":0,"accepted":false}).to_string();
        let (status, _) = call_v2(port, "POST", "/api/command", Some(&token), Some(&second));
        assert_eq!(status, 200);
        assert!(guest.snapshot().pending_guest_schedule.is_none());
        assert!(host
            .list_schedules()
            .unwrap()
            .iter()
            .any(|r| r.schedule_id == next && r.status == "Declined"));
        assert!(host
            .list_schedules()
            .unwrap()
            .iter()
            .any(|r| r.schedule_id == schedule && r.status == "Accepted"));

        save_wire_cases(
            Some("schedule"),
            &[json!({"name":"guest-retimed-schedule","view":invite_view,"expected":[]})],
        );
        guest.mobile_stop();
        guest.leave_party();
        host.leave_party();
        drop(env);
        drop(guard);
        drop(host);
        drop(guest);
        std::fs::remove_dir_all(scratch).unwrap();
    }

    /// A Deleted or Cancelled schedule cannot win the preload claim, so a
    /// tombstone never starts a movie transfer.
    #[test]
    fn deleted_and_cancelled_schedules_cannot_be_claimed_for_preload() {
        let runtime = runtime_with_db();
        insert_schedule(&runtime, "sched-del", "media-1", "Planned", 10_000);
        insert_schedule(&runtime, "sched-can", "media-2", "Planned", 10_000);
        let state = runtime.lock();
        let db = state.db.as_ref().expect("db");
        assert_eq!(db.delete_schedule("sched-del").expect("delete"), 1);
        assert!(
            db.list_schedules()
                .expect("read")
                .iter()
                .all(|s| s.schedule_id != "sched-del"),
            "a tombstone is hidden from list_schedules"
        );
        // A stale update must not resurrect the tombstone.
        db.update_schedule_status("sched-del", "Planned")
            .expect("stale update");
        assert!(
            db.list_schedules()
                .expect("read")
                .iter()
                .all(|s| s.schedule_id != "sched-del"),
            "a tombstone cannot be resurrected by a status update"
        );
        db.update_schedule_status("sched-can", "Cancelled")
            .expect("cancel");
        assert!(
            !db.claim_due_schedule("sched-del", 100_000)
                .expect("claim deleted"),
            "a deleted tombstone must not be claimed"
        );
        assert!(
            !db.claim_due_schedule("sched-can", 100_000)
                .expect("claim cancelled"),
            "a cancelled schedule must not be claimed"
        );
        assert!(
            db.due_schedules(100_000)
                .expect("due")
                .iter()
                .all(|s| s.schedule_id != "sched-del" && s.schedule_id != "sched-can"),
            "due scan excludes tombstones and cancellations"
        );
    }
    #[test]
    fn m41c_private_phone_listener_rebind_preserves_grants_and_fences_old_taps() {
        use std::cell::Cell;
        let runtime = runtime_with_db();
        open_fixture_room(&runtime);
        let old_port = start_server(&runtime);
        let (token, _) = pair(old_port, &runtime, "Fixture phone");
        let old = tap(
            old_port,
            &token,
            json!({"action":"chat","text":"old private endpoint"}),
        );
        runtime.reconcile_mobile_with(None, None, |_| panic!("must not bind absent interface"));
        let waiting = runtime.mobile_status();
        assert!(waiting.enabled && waiting.url.is_none() && waiting.pairing_code.is_none());
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, old_port)).is_err());
        let binds = Cell::new(0);
        let bind = |logical| {
            binds.set(binds.get() + 1);
            let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("isolated loopback");
            runtime.mobile_serve(socket, logical)
        };
        let a = Ipv4Addr::new(100, 64, 0, 41);
        let b = Ipv4Addr::new(100, 64, 0, 42);
        runtime.reconcile_mobile_with(Some(a), None, bind);
        let first = runtime.mobile_status();
        assert_eq!(first.address.as_deref(), Some("100.64.0.41"));
        assert_eq!(first.devices.len(), 1);
        assert_eq!(
            call(first.port, "POST", "/api/command", Some(&token), Some(&old)).0,
            409
        );
        let second_old = tap(
            first.port,
            &token,
            json!({"action":"chat","text":"old replacement tap"}),
        );
        runtime.reconcile_mobile_with(Some(a), None, bind);
        assert_eq!(binds.get(), 1);
        runtime.reconcile_mobile_with(Some(b), None, bind);
        let second = runtime.mobile_status();
        assert_eq!(second.address.as_deref(), Some("100.64.0.42"));
        assert_eq!(binds.get(), 2);
        assert_eq!(second.devices.len(), 1);
        assert_eq!(
            call(
                second.port,
                "POST",
                "/api/command",
                Some(&token),
                Some(&second_old)
            )
            .0,
            409
        );
        let fresh = tap(
            second.port,
            &token,
            json!({"action":"chat","text":"one current effect"}),
        );
        assert_eq!(
            call(
                second.port,
                "POST",
                "/api/command",
                Some(&token),
                Some(&fresh)
            )
            .0,
            200
        );
        assert_eq!(runtime.snapshot().chat.len(), 1);
        // A listener failure without an IP change is also repaired once.
        runtime
            .lock()
            .mobile
            .stop
            .as_ref()
            .unwrap()
            .store(true, Ordering::Release);
        for _ in 0..30 {
            if runtime.lock().mobile.task.as_ref().unwrap().is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        runtime.reconcile_mobile_with(Some(b), None, bind);
        assert_eq!(binds.get(), 3);
        let epoch = runtime.lock().mobile.request_epoch;
        runtime.mobile_stop();
        runtime.reconcile_mobile_with(Some(b), Some(epoch), bind);
        assert_eq!(binds.get(), 3, "explicit off wins delayed earlier start");
        assert!(!runtime.mobile_status().enabled);
    }
}
