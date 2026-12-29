use crate::media::direct::DirectIdentity;
#[cfg(test)]
use crate::media::direct::{DIRECT_VERSION, DIRECT_WEBM_VERSION};
use crate::providers::link_capability::DirectCapabilities;
use crate::providers::selection::{
    ProviderRoomAuthority, ProviderRoomDescriptor, ProviderSelection, SelectionAck,
    SELECTION_VERSION,
};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use quinn::{
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
    ClientConfig, Connection, Endpoint, ServerConfig,
};
use rand::RngCore;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::chat::{validate_received_chat_message, validate_received_reaction};
use crate::identity::{verify_auth_request_signature, DeviceIdentity};
#[path = "file_stamp.rs"]
mod file_stamp;
#[path = "served_chunk.rs"]
mod served_chunk;
#[path = "served_source.rs"]
mod served_source;
use crate::protocol::{
    SequenceTracker, ENVELOPE_V_MAJOR, ENVELOPE_V_MINOR, MAX_CONTROL_MESSAGE_BYTES,
};
use crate::sync::clock::ClockSample;
#[cfg(test)]
use file_stamp::FileStamp;
use served_source::{bound_served_manifest, ServedManifest};

pub const QUIC_TRANSPORT_NAME: &str = "quic";
pub const MOVIE_PARTY_ALPN: &[&[u8]] = &[b"movieparty-v1"];
/// PROTOCOL_SPEC §5: any control message (request, response, or event
/// envelope) larger than 256 KiB must be rejected with MP-PROTO-004. This
/// limit is shared by both directions of the framed JSON control channel.
const MAX_CONTROL_FRAME_BYTES: usize = MAX_CONTROL_MESSAGE_BYTES;
/// Hard cap for binary-adjacent reads that are NOT control messages — the
/// chunk-stream fallback path that may carry an oversized JSON error after
/// the MPCK magic check, and similar raw-stream diagnostics. Movie chunks
/// travel on dedicated QUIC streams and are exempt from the control limit
/// (§5), so they only need a DoS-bounding frame cap.
const MAX_RAW_STREAM_BYTES: usize = 2 * 1024 * 1024;
const MAX_AUTH_NONCES: usize = 4_096;
/// MP-15: bound on remembered `device_id -> public key` bindings. Neither map
/// may grow without limit, but neither is ever cleared wholesale: a cleared
/// replay window or binding pin is an authorization failure, not a memory fix.
/// A one-guest room holds one or two entries in practice.
const MAX_BOUND_IDENTITIES: usize = 4_096;
/// Longest lifetime any invite can still be presented within. Room invites last
/// 24 hours and friend invites 7 days, so spent nonces older than that cannot
/// possibly be replayed and are the only ones eviction may forget.
const MAX_INVITE_LIFETIME_MS: i64 = 8 * 24 * 60 * 60 * 1_000;
/// M13: the hard transport ceiling for a group party — one host plus up to
/// `MAX_GUESTS` authenticated guests. This is the number the *build* enforces;
/// it is not the number the UI advertises. A host's effective capacity is
/// lower when its uplink cannot carry that many streams (ADR-0008 §2).
pub const MAX_GUESTS: usize = 5;
/// The two-person party (host + 1 guest) stays the default and first-class
/// mode, so a room that has not opted into a larger party admits exactly one
/// guest — V1 behaviour, unchanged.
pub const DEFAULT_MAX_GUESTS: usize = 1;
/// MP-19: a connection that has not completed application authentication by
/// this deadline is closed, so a tailnet peer cannot hold a pre-auth connection
/// (and its per-connection task) open indefinitely.
const AUTH_DEADLINE: Duration = Duration::from_secs(10);
/// MP-19: upper bound on simultaneously live connections the accept loop will
/// spawn tasks for. M13 sizes it from the seat ceiling: every authenticated
/// guest needs a connection, and a reconnecting or stale connection can briefly
/// coexist with its replacement, so headroom is kept above the seat count.
/// Beyond it, new incoming connections are refused instead of growing the task
/// set without bound.
const MAX_CONCURRENT_CONNECTIONS: usize = MAX_GUESTS + 8;
/// Application close code sent when the auth deadline expires. Arbitrary
/// protocol-private value; the reason bytes are what a client surfaces.
const AUTH_DEADLINE_CLOSE_CODE: u32 = 0x4D50;
/// M13: close code sent to a guest the host removed from the party. The guest
/// surfaces the reason bytes ("removed_from_party") and must not silently
/// reconnect — the seat is also refused on the authorization boundary.
const MEMBER_REMOVED_CLOSE_CODE: u32 = 0x4D51;
/// M13: how many live connection handles the host keeps for removal. Bounded
/// well above the seat count so reconnects (which replace a handle) cannot grow
/// the map without limit across a long party.
const MAX_TRACKED_CONNECTIONS: usize = 64;

/// Wraps a [`ServerEvent`] with metadata identifying the originating peer and
/// the monotonic time at which the event was scheduled by the sender.
///
/// `EventEnvelope` is the unit that the Guest receives from the Host over
/// server-opened bidirectional QUIC streams. The `event` payload by itself
/// remains the protocol message; the envelope metadata is used by the runtime
/// for sequence enforcement (duplicate/stale rejection) and for converting the
/// host's monotonic schedule time into the guest's monotonic timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    /// PROTOCOL_SPEC §10 envelope version. Same major required; a newer
    /// minor from the peer is tolerated (§6) because every added field has
    /// so far been ignorable.
    pub v_major: u16,
    pub v_minor: u16,
    /// Room the event belongs to (§10). Empty is only legal pre-auth.
    pub room_id: String,
    pub seq: u64,
    pub sender: String,
    pub sent_mono_us: u64,
    pub event: ServerEvent,
}

/// Conservative integer overhead uses max u64, not JSON guesses.
pub(crate) fn watchlist_request_pages(
    sender: &str,
    entries: &[crate::watchlist::WatchlistEntry],
) -> Result<Vec<Vec<crate::watchlist::WatchlistEntry>>, crate::watchlist::WatchlistError> {
    let base = ClientRequest::WatchlistSync {
        seq: u64::MAX,
        sender: sender.into(),
        entries: vec![],
    };
    let bytes = serde_json::to_vec(&base)
        .map_err(|_| crate::watchlist::WatchlistError::InvalidPage)?
        .len();
    crate::watchlist::sync_pages(entries, bytes)
}

pub(crate) fn watchlist_event_pages(
    room: &str,
    sender: &str,
    entries: &[crate::watchlist::WatchlistEntry],
) -> Result<Vec<Vec<crate::watchlist::WatchlistEntry>>, crate::watchlist::WatchlistError> {
    let base = EventEnvelope {
        v_major: ENVELOPE_V_MAJOR,
        v_minor: ENVELOPE_V_MINOR,
        room_id: room.into(),
        seq: u64::MAX,
        sender: sender.into(),
        sent_mono_us: u64::MAX,
        event: ServerEvent::WatchlistSync { entries: vec![] },
    };
    let bytes = serde_json::to_vec(&base)
        .map_err(|_| crate::watchlist::WatchlistError::InvalidPage)?
        .len();
    crate::watchlist::sync_pages(entries, bytes)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomCredentials {
    pub room_id: String,
    pub join_secret: String,
}

impl RoomCredentials {
    pub fn generate() -> Self {
        let mut room_id = [0_u8; 16];
        let mut join_secret = [0_u8; 32];
        rand::rng().fill_bytes(&mut room_id);
        rand::rng().fill_bytes(&mut join_secret);

        Self {
            room_id: URL_SAFE_NO_PAD.encode(room_id),
            join_secret: URL_SAFE_NO_PAD.encode(join_secret),
        }
    }

    pub fn new_for_tests() -> Self {
        Self {
            room_id: "EjRWeJCrze8BI0VniavN7w".to_string(),
            join_secret: "test-secret".to_string(),
        }
    }

    fn join_secret_hash(&self) -> String {
        hash_secret(&self.join_secret)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloPayload {
    pub device_id: String,
    pub display_name: String,
    pub platform: String,
    pub arch: String,
    pub app_version: String,
    pub protocol_major: u16,
    pub protocol_minor: u16,
    pub public_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_selection_version: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_video_version: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_webm_version: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_exact_version: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_hls_version: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_hls_long_version: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_hls_master_version: Option<u16>,
}

impl HelloPayload {
    pub fn local(display_name: impl Into<String>, identity: &DeviceIdentity) -> Self {
        let direct = DirectCapabilities::local();
        Self {
            device_id: identity.device_id.clone(),
            display_name: display_name.into(),
            platform: current_platform().to_string(),
            arch: std::env::consts::ARCH.to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_major: crate::PROTOCOL_MAJOR,
            protocol_minor: crate::PROTOCOL_MINOR,
            public_key: identity.public_key_base64(),
            provider_selection_version: Some(SELECTION_VERSION),
            direct_video_version: direct.mp4,
            direct_webm_version: direct.webm,
            direct_hls_version: direct.hls,
            direct_hls_long_version: direct.hls_long,
            direct_hls_master_version: direct.hls_master,
            direct_exact_version: direct.exact,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthRequest {
    pub room_id: String,
    pub join_secret_hash: String,
    pub invite_nonce: String,
    pub device_signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthAccept {
    pub session_id: String,
    pub room_role: String,
    pub host_display_name: String,
    pub host_device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_room: Option<ProviderRoomDescriptor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_video: Option<DirectIdentity>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub manual_website: bool,
    /// Authenticated host grant revision; absence on an older host is deny.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_control_stamp: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readiness_round: Option<u64>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// A host-authenticated monotonic readiness retraction, scoped to the exact
/// selected source. Initial quorum has round zero and no retraction source.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadinessRound {
    pub number: u64,
    pub source: Option<String>,
}

/// Public identity and a stable intent number; retries get new transport sequences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadinessBallot {
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u64>,
    pub room: String,
    pub source: String,
    pub ready: bool,
    pub buffer_ms: Option<u64>,
    #[serde(default)]
    pub complete_tail: bool,
    pub adapter_ready: bool,
    pub direct: Option<DirectIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload")]
pub enum ClientRequest {
    ProviderSelectionGet {
        seq: u64,
        sender: String,
    },
    /// M18A: the guest asks for the host's generic website source descriptor.
    /// A peer that predates this asks nothing and is simply never sent one.
    GenericSourceGet {
        seq: u64,
        sender: String,
    },
    ProviderSelectionAck {
        seq: u64,
        sender: String,
        acknowledgement: SelectionAck,
    },
    HelloAuth {
        hello: Box<HelloPayload>,
        auth: Box<AuthRequest>,
    },
    Heartbeat {
        seq: u64,
        sender: String,
        sent_mono_us: u64,
        room_state: String,
        last_seen_peer_seq: u64,
    },
    Ping {
        seq: u64,
        sender: String,
        sent_mono_us: u64,
        probe_id: u64,
        t0_us: u64,
    },
    ThroughputUpload {
        seq: u64,
        sender: String,
        sent_mono_us: u64,
        bytes: u64,
    },
    ScopedReady {
        seq: u64,
        sender: String,
        ballot: ReadinessBallot,
    },
    ReadyState {
        seq: u64,
        sender: String,
        ready: bool,
        buffer_ahead_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        direct_video: Option<DirectIdentity>,
    },
    BufferStatus {
        seq: u64,
        sender: String,
        position_ms: u64,
        buffer_ahead_ms: u64,
        stalled: bool,
    },
    /// M20B: a guest's answer to a room-wide rendition announcement.
    RenditionReply {
        seq: u64,
        sender: String,
        switch_id: String,
        ready: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// M25A: a guest applied a rendition commit and is playing it. The host
    /// keeps this per-switch so a commit is never assumed delivered: an
    /// unacknowledged seat is re-sent the commit, and the panel never claims
    /// a convergence it has not seen.
    RenditionCommitAck {
        seq: u64,
        sender: String,
        switch_id: String,
        media_id: String,
    },
    PlayReady {
        seq: u64,
        sender: String,
        operation_id: String,
        ready: bool,
        position_ms: u64,
        buffer_ahead_ms: u64,
    },
    PauseReady {
        seq: u64,
        sender: String,
        operation_id: String,
        ready: bool,
    },
    SeekReady {
        seq: u64,
        sender: String,
        operation_id: String,
        ready: bool,
        buffer_ahead_ms: u64,
    },
    ClockResult {
        seq: u64,
        sender: String,
        offset_to_host_us: i64,
        rtt_us: u64,
        sample_count: u64,
        quality: String,
    },
    ChatMessage {
        seq: u64,
        sender: String,
        message_id: String,
        body: String,
        created_host_time_us: u64,
    },
    /// M9B: the sender's shared watchlist (live entries; tombstones travel in
    /// the host broadcast). The host merges under last-writer-wins and
    /// rebroadcasts the converged list.
    WatchlistSync {
        seq: u64,
        sender: String,
        entries: Vec<crate::watchlist::WatchlistEntry>,
    },
    /// M12: the sender's social state — recommendations, the watch history it
    /// is allowed to share, opt-in statistics and episode playlists. The host
    /// merges it deterministically and rebroadcasts the converged state, so
    /// offline edits made before the party converge once it connects.
    SocialSync {
        seq: u64,
        sender: String,
        snapshot: crate::social::SocialSnapshot,
    },
    Reaction {
        seq: u64,
        sender: String,
        reaction_id: String,
        reaction: String,
    },
    ControlRequest {
        seq: u64,
        sender: String,
        request_id: String,
        action: String,
        parameters: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shared_control_stamp: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        control_source: Option<String>,
    },
    CallSignal {
        seq: u64,
        sender: String,
        signal_type: String,
        data: String,
        /// M13: where this signal should go. Absent means "the room's host" —
        /// which is what every two-person call did implicitly, so an older
        /// client's signal is still routed correctly by a group host.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_device_id: Option<String>,
    },
    /// M3: Guest requests the media manifest for Local Perfect transfer.
    ManifestRequest {
        seq: u64,
        sender: String,
        /// M20B: name the rendition under consideration instead of the active
        /// file. Absent means "whatever the host is serving", which is what
        /// every pre-M20B guest asks for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        media_id: Option<String>,
    },
    /// M3: Guest requests a specific chunk by index.
    ChunkRequest {
        seq: u64,
        sender: String,
        media_id: String,
        chunk_index: u64,
    },
    /// (§56): guest accepts a host-created schedule. The host
    /// relays the acknowledgement back as a ScheduleAccept broadcast.
    ScheduleAccept {
        seq: u64,
        sender: String,
        schedule_id: String,
        accepted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload")]
pub enum ServerResponse {
    ProviderSelectionSnapshot {
        descriptor: ProviderRoomDescriptor,
    },
    /// M18A: the host's generic website source, or nothing when it has not
    /// published one for this room.
    GenericSourceSnapshot {
        descriptor: Option<crate::providers::generic_source::GenericSourceDescriptor>,
    },
    ProviderSelectionAckResult {
        accepted: bool,
    },
    AuthAccept(AuthAccept),
    AuthReject {
        code: String,
    },
    HeartbeatAck {
        room_state: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shared_control_stamp: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        readiness_round: Option<ReadinessRound>,
    },
    Pong {
        probe_id: u64,
        t0_us: u64,
        host_receive_us: u64,
        host_send_us: u64,
    },
    ThroughputResult {
        bytes: u64,
        elapsed_us: u128,
        goodput_bps: u64,
    },
    ScopedReadyAck {
        revision: u64,
        accepted: bool,
    },
    ReadyAck {
        ready: bool,
    },
    /// M20B: the host recorded a guest's answer to a rendition announcement.
    RenditionAck {
        switch_id: String,
        recorded: bool,
    },
    BufferAck {
        accepted: bool,
    },
    PlayReadyAck {
        operation_id: String,
        accepted: bool,
    },
    PauseReadyAck {
        operation_id: String,
        accepted: bool,
    },
    SeekReadyAck {
        operation_id: String,
        accepted: bool,
    },
    ClockResultAck {
        accepted: bool,
    },
    ChatAccepted {
        message_id: String,
    },
    /// Old hosts acknowledged enqueue only. A new host sets committed only
    /// after the exact authenticated page has durably merged.
    WatchlistAck {
        accepted: bool,
        #[serde(default)]
        committed: bool,
    },
    /// M12: the host took the social sync (it merges and rebroadcasts the
    /// converged state as a `ServerEvent::SocialSync`).
    SocialAck {
        accepted: bool,
    },
    /// MP-14: the host refused a chat message that failed validation. The
    /// message is NOT relayed to the room.
    ChatRejected {
        message_id: String,
        code: String,
    },
    ReactionAccepted {
        reaction_id: String,
    },
    /// MP-14: the host refused a reaction that failed validation.
    ReactionRejected {
        reaction_id: String,
        code: String,
    },
    ControlResponse {
        request_id: String,
        granted: bool,
        reason: Option<String>,
    },
    /// (§56): the host acknowledged the guest's schedule acceptance.
    ScheduleAcceptAck {
        schedule_id: String,
        accepted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u64>,
    },
    /// M3: Host sends the media manifest to the guest.
    ManifestResponse {
        manifest: crate::media::manifest::MediaManifest,
    },
    /// M3: Host indicates the requested chunk is not available.
    ChunkUnavailable {
        media_id: String,
        chunk_index: u64,
    },
    /// M3: Media transfer error.
    MediaError {
        code: String,
        message: String,
        operation_id: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativePlaybackObservation {
    pub operation_id: String,
    pub observed_host_mono_us: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload")]
/// `Eq` is deliberately NOT derived: `PreloadState.progress` is an `f64`
/// (§57), and no code compares whole ServerEvents for identity — ordering
/// is the envelope seq, not the payload.
pub enum ServerEvent {
    ProviderPlayback {
        context: crate::providers::selection::SelectionContext,
        event: Box<ServerEvent>,
    },
    ProviderSelection {
        selection: ProviderSelection,
        /// §M5B: the host's limited (manually synchronized) mode, carried with
        /// the selection so a guest's snapshot is honest about who is driving
        /// playback. `serde(default)` keeps a selection from an older host
        /// meaning "fully automatic", which is the safe direction: the guest
        /// still reports position and never commands the provider player.
        #[serde(default)]
        manual_sync: bool,
    },
    PlayPrepare {
        operation_id: String,
        target_position_ms: u64,
        minimum_buffer_ms: u64,
    },
    PlayCommit {
        operation_id: String,
        target_position_ms: u64,
        execute_at_host_mono_us: u64,
        presentation_epoch: u64,
    },
    PausePrepare {
        operation_id: String,
        reason: String,
        target_position_ms: u64,
    },
    PauseCommit {
        operation_id: String,
        target_position_ms: u64,
        execute_at_host_mono_us: u64,
    },
    SeekPrepare {
        operation_id: String,
        target_position_ms: u64,
        initiator: String,
    },
    SeekCommit {
        operation_id: String,
        target_position_ms: u64,
        execute_at_host_mono_us: u64,
        resume_after_seek: bool,
    },
    BufferLow {
        position_ms: u64,
        buffer_ahead_ms: u64,
    },
    BufferRecovered {
        buffer_ahead_ms: u64,
    },
    RoomStateUpdate {
        state: String,
        position_ms: u64,
        /// Additive native observation, scoped to the already committed play.
        /// Older guests may read the legacy position but cannot invent this
        /// real-clock anchor. Other room-state updates remain unchanged.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        observation: Option<NativePlaybackObservation>,
    },
    /// M13: the host ended the party on purpose. Sent to every seated guest
    /// before the host tears the room down, so a guest sees "the host ended the
    /// party" immediately instead of discovering it through a heartbeat
    /// timeout. An older client that cannot parse this variant simply never
    /// receives it and behaves as before (heartbeat loss).
    RoomClosed {
        reason: String,
        host_display_name: String,
    },
    CoordinatorStateUpdate {
        host_ready: bool,
        guest_ready: bool,
        coordinator_play_state: String,
        buffer_ahead_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        readiness_round: Option<ReadinessRound>,
    },
    ChatMessage {
        message_id: String,
        sender: String,
        body: String,
        created_host_time_us: u64,
    },
    /// M9B: the host's converged watchlist, broadcast after every merge so
    /// each peer holds the same list without a central store.
    WatchlistSync {
        entries: Vec<crate::watchlist::WatchlistEntry>,
    },
    /// M12: the host's converged social state, broadcast after every merge.
    SocialSync {
        snapshot: crate::social::SocialSnapshot,
    },
    /// M12: the host advanced an episodic playlist. Guests load exactly this
    /// episode and ignore anything out of order (`should_apply_advance`).
    EpisodeAdvance {
        playlist_id: String,
        episode_id: String,
        ordinal: u32,
        from_episode_id: Option<String>,
        /// M19A: the announced source every participant verifies against its
        /// own copy before it tears down the old session.
        #[serde(default)]
        source: Option<crate::social::episodes::EpisodeSourceIdentity>,
        /// M19A: names this transition so a late or replayed frame is refused.
        #[serde(default)]
        transition_id: Option<String>,
    },
    /// M20B: the host is deciding on a room-wide rendition switch. Every
    /// seated guest fetches exactly this rendition and answers with
    /// `ClientRequest::RenditionReply` before anyone leaves the original.
    RenditionPrepare {
        announcement: crate::playback::rendition::RenditionAnnouncement,
    },
    /// M20B: every guest proved it can read the rendition; the room moves to
    /// it at this position and play state.
    RenditionCommit {
        switch_id: String,
        media_id: String,
        position_ms: u64,
        was_playing: bool,
    },
    /// M20B: the switch will not happen. The room stays on the original — no
    /// participant has left it, so nothing has to be restored.
    RenditionAbort {
        switch_id: String,
        code: String,
        reason: String,
    },
    Reaction {
        reaction_id: String,
        sender: String,
        reaction: String,
    },
    ControlGrant {
        request_id: String,
        action: String,
    },
    ControlDeny {
        request_id: String,
        reason: String,
    },
    SyncError {
        code: String,
        message: String,
        operation_id: Option<String>,
    },
    CallSignal {
        signal_type: String,
        data: String,
        /// M13: the member this signal is meant for, when the room is a group.
        /// `None` means "the room's one peer", which is what a two-person party
        /// always used — so V1 behaviour is a missing field, not a special case.
        /// The host relays signals to every seated guest and each guest applies
        /// only those addressed to it (or unaddressed ones, in a two-person
        /// party), which is what lets a mesh exist without the host becoming a
        /// mixer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_device_id: Option<String>,
    },
    /// (PROTOCOL_SPEC §55): host broadcasts a created schedule.
    /// Scheduling uses wall-clock UTC (PROTOCOL_SPEC §55; wall clock is legal
    /// for scheduled movie time — playback sync stays monotonic, §16).
    ScheduleCreate {
        schedule_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u64>,
        // Additive wire target: only the intended authenticated guest receives
        // this event. Old frames still parse, but are not new trusted offers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipient: Option<String>,
        scheduled_start_utc_ms: i64,
        media_id: String,
        call_mode: String,
        planned_preload_utc_ms: i64,
    },
    /// §55: guest acknowledgement of a schedule. The host relays acceptance
    /// to the scheduling host so persistence + reminder registration can be
    /// confirmed on both sides.
    ScheduleAccept {
        schedule_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u64>,
        // Additive wire target: only the intended authenticated guest receives
        // this event. Old frames still parse, but are not new trusted offers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipient: Option<String>,
        accepted: bool,
    },
    /// Host-side schedule mutation (media/preload moved) broadcast to the
    /// guest so its persisted copy stays truthful.
    ScheduleUpdate {
        schedule_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u64>,
        // Additive wire target: only the intended authenticated guest receives
        // this event. Old frames still parse, but are not new trusted offers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipient: Option<String>,
        media_id: String,
        planned_preload_utc_ms: i64,
        scheduled_start_utc_ms: i64,
    },
    /// §56: a cancelled schedule never fires notifications on either side.
    ScheduleCancel {
        schedule_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u64>,
        // Additive wire target: only the intended authenticated guest receives
        // this event. Old frames still parse, but are not new trusted offers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipient: Option<String>,
    },
    /// §57: host preload progress for a schedule the guest accepted.
    PreloadState {
        schedule_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u64>,
        // Additive wire target: only the intended authenticated guest receives
        // this event. Old frames still parse, but are not new trusted offers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipient: Option<String>,
        state: String,
        progress: f64,
        estimated_ready_utc_ms: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RttResult {
    pub rtt_us: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThroughputResult {
    pub bytes: u64,
    pub elapsed_us: u128,
    pub goodput_bps: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum QuicError {
    #[error("MP-NET-001 QUIC endpoint error: {0}")]
    Endpoint(#[from] std::io::Error),
    #[error("MP-NET-001 QUIC connection failed: {0}")]
    Connection(#[from] quinn::ConnectionError),
    #[error("MP-NET-001 QUIC connect failed: {0}")]
    Connect(#[from] quinn::ConnectError),
    #[error("MP-NET-001 QUIC stream write failed: {0}")]
    Write(#[from] quinn::WriteError),
    #[error("MP-NET-001 QUIC stream closed before write completed")]
    ClosedStream,
    #[error("MP-NET-001 QUIC stream read failed: {0}")]
    ReadExact(String),
    #[error("MP-NET-001 QUIC stream read failed: {0}")]
    Read(#[from] quinn::ReadToEndError),
    #[error("MP-NET-001 QUIC request serialization failed: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("MP-NET-001 QUIC TLS configuration failed: {0}")]
    Tls(String),
    #[error("MP-NET-001 QUIC authentication failed: {0}")]
    Auth(String),
    #[error("MP-NET-001 QUIC bind address must be loopback or Tailscale IPv4")]
    InvalidBindAddress,
    #[error("MP-NET-001 QUIC response mismatch")]
    UnexpectedResponse,
    #[error("MP-PROTO-004 control message exceeds 256 KiB limit ({len} bytes)")]
    MessageTooLarge { len: usize },
    #[error("MP-PROTO-001 envelope protocol version mismatch: {detail}")]
    EnvelopeVersion { detail: String },
    #[error("MP-PROTO-003 envelope room mismatch: {detail}")]
    EnvelopeRoom { detail: String },
}

impl ServerEvent {
    pub(crate) fn recipient(&self) -> Option<&str> {
        match self {
            Self::CallSignal { to_device_id, .. } => to_device_id.as_deref(),
            Self::ScheduleCreate { recipient, .. }
            | Self::ScheduleAccept { recipient, .. }
            | Self::ScheduleUpdate { recipient, .. }
            | Self::ScheduleCancel { recipient, .. }
            | Self::PreloadState { recipient, .. } => recipient.as_deref(),
            _ => None,
        }
    }

    pub(crate) fn is_schedule(&self) -> bool {
        matches!(
            self,
            Self::ScheduleCreate { .. }
                | Self::ScheduleAccept { .. }
                | Self::ScheduleUpdate { .. }
                | Self::ScheduleCancel { .. }
                | Self::PreloadState { .. }
        )
    }

    pub(crate) fn is_guest_proposal(&self) -> bool {
        matches!(self, Self::WatchlistSync { .. } | Self::SocialSync { .. })
    }

    pub(crate) fn is_peer_relay(&self) -> bool {
        self.is_guest_proposal()
            || matches!(
                self,
                Self::ChatMessage { .. }
                    | Self::Reaction { .. }
                    | Self::CallSignal { .. }
                    | Self::BufferLow { .. }
                    | Self::BufferRecovered { .. }
            )
    }

    pub fn is_playback(&self) -> bool {
        matches!(
            self,
            Self::CoordinatorStateUpdate { .. }
                | Self::RoomStateUpdate { .. }
                | Self::PlayPrepare { .. }
                | Self::PlayCommit { .. }
                | Self::PausePrepare { .. }
                | Self::PauseCommit { .. }
                | Self::SeekPrepare { .. }
                | Self::SeekCommit { .. }
        )
    }
}

#[derive(Debug, Clone)]
pub enum QuicHostEvent {
    /// Internal runtime callback owner; not a serialized network message.
    SeatScoped {
        device_id: String,
        seat: u64,
        event: Box<QuicHostEvent>,
    },
    GuestWatchlist {
        entries: Vec<crate::watchlist::WatchlistEntry>,
        applied: Arc<AtomicBool>,
    },
    ScopedReady {
        sender: String,
        seat: u64,
        ballot: ReadinessBallot,
        accepted: Arc<AtomicBool>,
    },
    PeerAuthenticated {
        device_id: String,
        display_name: String,
        seat: Option<u64>,
    },
    PeerDisconnected {
        device_id: String,
        seat: Option<u64>,
    },
    GuestReadyState {
        broadcaster_device_id: String,
        coordinator_play_state: String,
        coordinator_ready: bool,
        coordinator_buffer_ahead_ms: u64,
    },
    GuestPlayReady {
        broadcaster_device_id: String,
        operation_id: String,
        ready: bool,
        position_ms: u64,
        buffer_ahead_ms: u64,
    },
    GuestPauseReady {
        broadcaster_device_id: String,
        operation_id: String,
        ready: bool,
    },
    GuestSeekReady {
        broadcaster_device_id: String,
        operation_id: String,
        ready: bool,
        buffer_ahead_ms: u64,
    },
    GuestControlRequest {
        broadcaster_device_id: String,
        request_id: String,
        action: String,
        parameters: serde_json::Value,
        shared_control_stamp: u64,
        control_source: String,
        considered: Arc<AtomicBool>,
    },
    /// (§56): the guest accepted a broadcast schedule. The host
    /// relays acceptance into the room (the scheduling host confirms its
    /// own persistence; the guest registers local reminders).
    GuestScheduleAccept {
        broadcaster_device_id: String,
        schedule_id: String,
        accepted: bool,
        revision: Option<u64>,
        applied: Arc<AtomicBool>,
    },
    ClockResultReceived {
        broadcaster_device_id: String,
        seat: Option<u64>,
        offset_to_host_us: i64,
        rtt_p95_us: u64,
        sample_count: u64,
        quality: String,
        applied: Arc<AtomicBool>,
    },
    /// M19B: the host observed its own send rate while serving real media
    /// bytes to a guest. `bits_per_second` is measured from that transfer, not
    /// synthesised; the runtime may use it as the party's uplink figure.
    UplinkSample {
        device_id: String,
        bits_per_second: u64,
        sample_bytes: u64,
    },
    /// M20B: a seated guest answered a room-wide rendition announcement.
    GuestRenditionReply {
        device_id: String,
        switch_id: String,
        ready: bool,
        reason: Option<String>,
    },
    /// M25A: a seated guest applied the committed rendition and is playing it.
    GuestRenditionCommitAck {
        device_id: String,
        switch_id: String,
        media_id: String,
    },
}

/// A prepared rendition the room is deciding on.
///
/// It is served *by media id* while the active file keeps playing, so a guest
/// can prove it can read the exact rendition before anyone leaves the
/// original. Only a `ManifestRequest`/`ChunkRequest` that names this media id
/// can reach it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedRenditionMedia {
    pub media_id: String,
    pub path: String,
}

pub type RenditionMediaHandle = std::sync::Arc<std::sync::Mutex<Option<PreparedRenditionMedia>>>;

pub struct QuicServer {
    require_scoped_ready: bool,
    manual_website: bool,
    direct_video: Option<DirectIdentity>,
    provider_room: Arc<Mutex<ProviderRoomAuthority>>,
    endpoint: Endpoint,
    certificate: CertificateDer<'static>,
    credentials: RoomCredentials,
    replay_guard: AuthReplayGuard,
    pub host_display_name: String,
    pub host_device_id: String,
    pub event_callback: Option<std::sync::Arc<dyn Fn(QuicHostEvent) + Send + Sync>>,
    /// The file this host serves to guests, behind a shared handle so a party
    /// can move to its next episode without dropping the connection.
    pub local_media: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    /// M20B: the prepared rendition the room is deciding on. Served only to a
    /// request that names its media id; the active file is untouched.
    pub rendition_media: RenditionMediaHandle,
    event_tx: Option<std::sync::Arc<broadcast::Sender<EventEnvelope>>>,
    shared_controls: Option<std::sync::Arc<AtomicU64>>,
    /// MP-16: the expiry (epoch ms) of the invite this host issued, if it
    /// issued one. `None` means "no invite to expire" — the loopback and
    /// shared-pipeline harnesses bind a server without going through the
    /// invite flow.
    invite_expires_at_ms: Option<i64>,
    /// MP-18: the bounded authenticated-seat registry.
    peers: AuthenticatedPeers,
    /// M13: guests this room admits (1 = the two-person default).
    max_guests: usize,
    /// M13: live connection per seated guest, for host-initiated removal.
    live: Arc<Mutex<std::collections::BTreeMap<String, Connection>>>,
    /// MP-19: how many connections currently hold a spawned task.
    live_connections: Arc<AtomicUsize>,
    max_connections: usize,
    auth_deadline: Duration,
}

impl Drop for QuicServer {
    fn drop(&mut self) {
        // Aborting the accept task does not by itself end its already
        // accepted, independently spawned connections. Close the owned
        // endpoint so those connections drain and release its UDP socket.
        self.endpoint.close(0u32.into(), b"room closed");
        self.live.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// M13: the host's handle on party membership after the server has been moved
/// into its run task. Cheap to clone; shares the live seat registry and the
/// connection map with the server.
#[derive(Clone, Debug)]
pub struct MemberControl {
    endpoint: Endpoint,
    peers: AuthenticatedPeers,
    live: Arc<Mutex<std::collections::BTreeMap<String, Connection>>>,
}

impl MemberControl {
    pub(crate) fn current_seats(&self) -> std::collections::BTreeMap<String, u64> {
        self.peers
            .seats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    #[cfg(test)]
    pub(crate) fn current_seat(&self, device: &str) -> Option<u64> {
        self.peers
            .seats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(device)
            .copied()
    }

    /// Confirmed local host discontinuity retires transport seats, not the
    /// identities or explicit removal set. Match track_connection's lock
    /// order so no new connection can enter the retired map.
    pub(crate) fn suspend_admissions(&self) {
        let _seats = self.peers.seats.lock().unwrap_or_else(|e| e.into_inner());
        self.peers.accepting.store(false, Ordering::Release);
    }

    pub(crate) fn resume_admissions(&self) {
        let _seats = self.peers.seats.lock().unwrap_or_else(|e| e.into_inner());
        self.peers.accepting.store(true, Ordering::Release);
    }

    pub(crate) fn rebind_private(
        &self,
        ip: std::net::Ipv4Addr,
        port: u16,
    ) -> std::io::Result<SocketAddr> {
        if !super::tailscale::is_usable_tailscale_ipv4(ip)
            && !(ip.is_loopback() && (cfg!(test) || super::tailscale::dev_loopback_enabled()))
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "private interface required",
            ));
        }
        // Rebind the original QUIC endpoint: preserve certificate, identity,
        // invite secret and transport ownership, never create a second server.
        let socket = std::net::UdpSocket::bind((ip, port))?;
        let addr = socket.local_addr()?;
        self.endpoint.rebind(socket)?;
        Ok(addr)
    }

    pub(crate) fn retire_connections(&self) {
        let mut seats = self.peers.seats.lock().unwrap_or_else(|e| e.into_inner());
        let connections = {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *live)
        };
        seats.clear();
        drop(seats);
        for (_, conn) in connections {
            conn.close(0u32.into(), b"revalidate transport");
        }
    }

    pub(crate) fn owns_seat(&self, device: &str, seat: u64) -> bool {
        self.peers
            .seats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(device)
            == Some(&seat)
    }

    /// Remove a seated member. Frees the seat, refuses the device id for the
    /// life of the room, and closes the live connection with
    /// `MEMBER_REMOVED_CLOSE_CODE`. Returns whether the member was seated — a
    /// host removing someone who is not in the party is a no-op, reported as
    /// such so the UI can say "not in this party" instead of pretending.
    pub fn remove_member(&self, device_id: &str) -> bool {
        let was_seated = {
            let seats = match self.peers.seats.lock() {
                Ok(seats) => seats,
                Err(poisoned) => poisoned.into_inner(),
            };
            seats.contains_key(device_id)
        };

        self.peers.remove(device_id);

        let connection = {
            let mut live = match self.live.lock() {
                Ok(live) => live,
                Err(poisoned) => poisoned.into_inner(),
            };
            live.remove(device_id)
        };
        if let Some(connection) = connection {
            connection.close(
                MEMBER_REMOVED_CLOSE_CODE.into(),
                b"removed_from_party".as_slice(),
            );
        }

        was_seated
    }

    pub fn seated_members(&self) -> Vec<String> {
        self.peers
            .seats
            .lock()
            .map(|seats| seats.keys().cloned().collect())
            .unwrap_or_else(|poisoned| poisoned.into_inner().keys().cloned().collect())
    }

    pub fn seated_count(&self) -> usize {
        self.seated_members().len()
    }
}

impl QuicServer {
    pub fn bind(
        bind_addr: SocketAddr,
        credentials: RoomCredentials,
        host_display_name: String,
        host_device_id: String,
    ) -> Result<Self, QuicError> {
        validate_quic_bind_addr(bind_addr)?;
        let (server_config, certificate) = configure_server()?;
        let endpoint = Endpoint::server(server_config, bind_addr)?;

        Ok(Self {
            require_scoped_ready: false,
            endpoint,
            certificate,
            credentials,
            replay_guard: AuthReplayGuard::default(),
            host_display_name,
            host_device_id,
            event_callback: None,
            local_media: std::sync::Arc::new(std::sync::Mutex::new(None)),
            rendition_media: std::sync::Arc::new(std::sync::Mutex::new(None)),
            event_tx: None,
            shared_controls: None,
            invite_expires_at_ms: None,
            peers: AuthenticatedPeers::default(),
            max_guests: DEFAULT_MAX_GUESTS,
            live: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
            live_connections: Arc::new(AtomicUsize::new(0)),
            max_connections: MAX_CONCURRENT_CONNECTIONS,
            auth_deadline: AUTH_DEADLINE,
            manual_website: false,
            direct_video: None,
            provider_room: std::sync::Arc::new(std::sync::Mutex::new(
                crate::providers::selection::ProviderRoomAuthority::default(),
            )),
        })
    }

    pub fn bind_with_local_media(
        bind_addr: SocketAddr,
        credentials: RoomCredentials,
        host_display_name: String,
        host_device_id: String,
        media_path: std::path::PathBuf,
    ) -> Result<Self, QuicError> {
        let server = Self::bind(bind_addr, credentials, host_display_name, host_device_id)?;
        *server.local_media.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(media_path.to_string_lossy().into_owned());
        Ok(server)
    }

    /// The shared handle the party keeps so it can serve a different file
    /// after an episode transition, without re-binding the listener.
    pub fn media_handle(&self) -> std::sync::Arc<std::sync::Mutex<Option<String>>> {
        self.local_media.clone()
    }

    /// Point the served file at another path (or at nothing).
    pub fn set_local_media(&self, path: Option<String>) {
        *self.local_media.lock().unwrap_or_else(|e| e.into_inner()) = path;
    }

    /// M20B: the shared handle for the rendition under consideration, so the
    /// runtime can offer it to guests during prepare and withdraw it on abort.
    pub fn rendition_handle(&self) -> RenditionMediaHandle {
        self.rendition_media.clone()
    }

    pub fn with_event_callback(
        mut self,
        callback: std::sync::Arc<dyn Fn(QuicHostEvent) + Send + Sync>,
    ) -> Self {
        self.event_callback = Some(callback);
        self
    }

    pub fn with_event_broadcast(
        mut self,
        tx: std::sync::Arc<broadcast::Sender<EventEnvelope>>,
    ) -> Self {
        self.event_tx = Some(tx);
        self
    }

    /// Share the host's Shared-Controls flag so request routing can grant or
    /// deny guest control requests at the transport boundary.
    pub fn with_scoped_readiness(mut self) -> Self {
        self.require_scoped_ready = true;
        self
    }
    pub fn with_provider_room(mut self, state: Arc<Mutex<ProviderRoomAuthority>>) -> Self {
        self.provider_room = state;
        self
    }

    pub fn with_shared_controls(mut self, flag: std::sync::Arc<AtomicU64>) -> Self {
        self.shared_controls = Some(flag);
        self
    }

    /// M13: how many guests this room admits. Clamped to the transport ceiling
    /// (`MAX_GUESTS`), and defaulting to the two-person party. The UI's
    /// advertised capacity is derived from this plus the host's uplink budget;
    /// it is never larger than what the build can seat.
    pub fn with_max_guests(mut self, guests: usize) -> Self {
        self.max_guests = guests.clamp(1, MAX_GUESTS);
        self.peers = AuthenticatedPeers::new(self.max_guests);
        self
    }

    /// M13: the transport ceiling in force for this room.
    pub fn max_guests(&self) -> usize {
        self.max_guests
    }

    /// M13: remove a member from the party. The seat is freed and the device id
    /// is refused for the life of the room, and the member's live connection is
    /// closed with `MEMBER_REMOVED_CLOSE_CODE` so the removal takes effect
    /// immediately rather than at the next heartbeat timeout.
    ///
    /// Returns whether the member was seated (removing a stranger is a no-op
    /// and reports `false`, so the caller can tell the host "no such member").
    pub fn remove_member(&self, device_id: &str) -> bool {
        self.member_control().remove_member(device_id)
    }

    /// The device ids currently seated, in stable order.
    pub fn seated_members(&self) -> Vec<String> {
        self.member_control().seated_members()
    }

    /// M13: a handle the host runtime keeps after the server is moved into its
    /// task, so membership commands (removal) can reach the live transport.
    pub fn member_control(&self) -> MemberControl {
        MemberControl {
            endpoint: self.endpoint.clone(),
            peers: self.peers.clone(),
            live: self.live.clone(),
        }
    }

    /// MP-16: enforce the host's own invite expiry at the authorization
    /// boundary.
    ///
    /// `parse_invite` already refuses an expired invite on the *guest* side,
    /// but that is the joiner checking the joiner's own clock on the joiner's
    /// own machine. The host has to make this decision for itself, and it is
    /// the only party that can: the value comes from the invite the host
    /// issued, so a malicious client cannot extend it by lying.
    pub fn with_invite_expiry(mut self, expires_at_ms: i64) -> Self {
        self.invite_expires_at_ms = Some(expires_at_ms);
        self
    }

    pub fn with_manual_website(mut self, manual: bool) -> Self {
        self.manual_website = manual;
        self
    }

    pub fn with_direct_video(mut self, identity: Option<DirectIdentity>) -> Self {
        self.direct_video = identity;
        self
    }

    pub fn certificate(&self) -> &rustls::pki_types::CertificateDer<'static> {
        &self.certificate
    }

    pub fn local_addr(&self) -> Result<SocketAddr, QuicError> {
        Ok(self.endpoint.local_addr()?)
    }

    pub fn certificate_fingerprint(&self) -> String {
        certificate_fingerprint(&self.certificate)
    }

    pub async fn run(
        self,
        coordinator_handle: Option<Arc<Mutex<crate::sync::local::LocalSyncCoordinator>>>,
    ) -> Result<(), QuicError> {
        let recent_guest_chat = Arc::new(Mutex::new(crate::chat::RecentRoomChat::default()));
        let watchlist_slots = Arc::new(tokio::sync::Semaphore::new(MAX_GUESTS.max(1)));
        let recent_reactions = Arc::new(Mutex::new((
            crate::chat::RecentRoomChat::default(),
            crate::chat::ReactionRateLimiter::default(),
        )));
        while let Some(incoming) = self.endpoint.accept().await {
            if !self.peers.accepting.load(Ordering::Acquire) {
                incoming.refuse();
                continue;
            }
            // MP-19: bound the number of connection tasks. A tailnet peer can
            // open many connections; without a cap the accept loop grows the
            // task set without limit and each live connection costs buffers.
            // Refuse the incoming handshake rather than spawning for it when
            // the room is already at capacity.
            if self.live_connections.fetch_add(1, Ordering::SeqCst) >= self.max_connections {
                self.live_connections.fetch_sub(1, Ordering::SeqCst);
                incoming.refuse();
                continue;
            }
            let credentials = self.credentials.clone();
            let replay_guard = self.replay_guard.clone();
            let host_display_name = self.host_display_name.clone();
            let authorization = HostAuthorization {
                require_scoped_ready: self.require_scoped_ready,
                host_device_id: self.host_device_id.clone(),
                invite_expires_at_ms: self.invite_expires_at_ms,
                peers: self.peers.clone(),
                live: self.live.clone(),
                manual_website: self.manual_website,
                direct_video: self.direct_video.clone(),
                provider_room: self.provider_room.clone(),
                recent_guest_chat: recent_guest_chat.clone(),
                recent_reactions: recent_reactions.clone(),
                watchlist_slots: watchlist_slots.clone(),
            };
            let event_callback = self.event_callback.clone();
            let local_media = self.local_media.clone();
            let rendition_media = self.rendition_media.clone();
            let event_tx = self.event_tx.clone();
            let coordinator = coordinator_handle.clone();
            let shared_controls = self.shared_controls.clone();
            let auth_deadline = self.auth_deadline;
            let live_connections = self.live_connections.clone();
            tokio::spawn(async move {
                match incoming.await {
                    Ok(connection) => {
                        let _ = handle_connection(
                            connection,
                            credentials,
                            replay_guard,
                            host_display_name,
                            authorization,
                            event_callback,
                            local_media,
                            rendition_media,
                            event_tx,
                            coordinator,
                            shared_controls,
                            auth_deadline,
                        )
                        .await;
                    }
                    Err(_error) => {}
                }
                live_connections.fetch_sub(1, Ordering::SeqCst);
            });
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
struct AuthReplayGuard {
    /// Spent `device_id:nonce` pairs, each with the moment it was recorded, so
    /// eviction can be honest about what is still within an invite's lifetime.
    accepted_nonces: Arc<Mutex<HashMap<String, i64>>>,
    /// MP-15: the first public key seen for each device id.
    bound_public_keys: Arc<Mutex<HashMap<String, String>>>,
}

impl AuthReplayGuard {
    fn accept_once(&self, device_id: &str, invite_nonce: &str) -> bool {
        let mut accepted_nonces = match self.accepted_nonces.lock() {
            Ok(accepted_nonces) => accepted_nonces,
            Err(poisoned) => poisoned.into_inner(),
        };

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;

        if accepted_nonces.len() >= MAX_AUTH_NONCES {
            // Used to `clear()` here, which quietly made every previously spent
            // nonce spendable again. Only entries older than the longest invite
            // any peer could still present are safe to forget.
            accepted_nonces.retain(|_, recorded_at| now_ms - *recorded_at < MAX_INVITE_LIFETIME_MS);
        }
        if accepted_nonces.len() >= MAX_AUTH_NONCES {
            // Still full: refuse rather than forget. A two-person room cannot
            // plausibly exhaust this, so reaching it means something is wrong and
            // denying authentication is the only safe reading.
            return false;
        }

        accepted_nonces
            .insert(format!("{device_id}:{invite_nonce}"), now_ms)
            .is_none()
    }

    /// MP-15: bind `device_id` to `public_key` on first sight; a later
    /// authentication for the same device id must present the same key.
    ///
    /// This does **not** replace the join secret, which remains the
    /// authentication boundary — it is called only after the join secret and
    /// the device signature have both verified, so it can never be used to
    /// pre-empt a binding. What it removes is the ability to *re-use* an
    /// established device id under a freshly generated key, which would
    /// otherwise let any holder of the join secret act as that identity for
    /// the lifetime of the room.
    fn bind_identity(&self, device_id: &str, public_key: &str) -> bool {
        let mut bound = match self.bound_public_keys.lock() {
            Ok(bound) => bound,
            Err(poisoned) => poisoned.into_inner(),
        };

        match bound.get(device_id) {
            Some(existing) => existing == public_key,
            None => {
                if bound.len() >= MAX_BOUND_IDENTITIES {
                    // Clearing here would drop the pin and let an established
                    // device id be rebound to a fresh key. Refuse instead.
                    return false;
                }
                bound.insert(device_id.to_owned(), public_key.to_owned());
                true
            }
        }
    }
}

/// M13: the authenticated-seat registry — one seat per guest, bounded by the
/// room's capacity, claimed race-safely.
///
/// The claim runs under one lock rather than as check-then-act, so two
/// connections that both pass the pre-check cannot both end up holding the same
/// seat. `device_id` keys the seat because a re-authentication from the same
/// peer is a *transport replacement*, not a second member: the guest's
/// documented reconnect path opens a fresh connection and the host must accept
/// it, evicting the stale one. A different device id claims a different seat,
/// and is refused with `SERVER_FULL` only when every seat is taken.
#[derive(Debug, Clone)]
struct AuthenticatedPeers {
    /// `device_id -> generation` for every seated guest.
    seats: Arc<Mutex<std::collections::BTreeMap<String, u64>>>,
    next_generation: Arc<AtomicU64>,
    accepting: Arc<AtomicBool>,
    /// How many guests this room admits (1 for the two-person default).
    capacity: usize,
    /// Guests the host removed. A removal is final for the life of the room:
    /// re-authentication is refused, so a removed guest cannot rejoin by
    /// reconnecting.
    removed: Arc<Mutex<std::collections::BTreeSet<String>>>,
}

impl Default for AuthenticatedPeers {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_GUESTS)
    }
}

/// Releases the seat on drop, and only if the seat is still the one this guard
/// claimed — so a replaced connection's stale guard cannot evict its
/// replacement.
#[derive(Debug)]
struct AuthenticatedPeerGuard {
    device_id: String,
    generation: u64,
    peers: AuthenticatedPeers,
}

impl AuthenticatedPeers {
    fn new(capacity: usize) -> Self {
        Self {
            seats: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
            next_generation: Arc::new(AtomicU64::new(0)),
            accepting: Arc::new(AtomicBool::new(true)),
            capacity: capacity.clamp(1, MAX_GUESTS),
            removed: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
        }
    }

    fn claim(&self, device_id: &str) -> Option<AuthenticatedPeerGuard> {
        let removed = self.removed.lock().unwrap_or_else(|p| p.into_inner());
        if removed.contains(device_id) {
            return None;
        }

        let mut seats = match self.seats.lock() {
            Ok(seats) => seats,
            Err(poisoned) => poisoned.into_inner(),
        };

        // A reconnecting member replaces its own seat; a new member needs a free
        // one. Both decisions happen under this single lock.
        if !self.accepting.load(Ordering::Acquire)
            || (!seats.contains_key(device_id) && seats.len() >= self.capacity)
        {
            return None;
        }

        let generation = self.next_generation.fetch_add(1, Ordering::SeqCst);
        seats.insert(device_id.to_owned(), generation);
        drop(seats);

        Some(AuthenticatedPeerGuard {
            device_id: device_id.to_owned(),
            generation,
            peers: self.clone(),
        })
    }

    /// M13: seat `device_id` and forget it permanently for this room. Used when
    /// the host removes a member; the live connection is closed separately by
    /// `QuicServer::remove_member`.
    fn remove(&self, device_id: &str) {
        let mut removed = self.removed.lock().unwrap_or_else(|p| p.into_inner());
        let mut seats = self.seats.lock().unwrap_or_else(|p| p.into_inner());
        removed.insert(device_id.to_owned());
        seats.remove(device_id);
    }

    /// The device ids currently seated, in stable (device id) order. This is the
    /// transport's own view of membership, used by the host runtime to
    /// reconcile its roster and by tests.
    #[cfg(test)]
    fn seated(&self) -> Vec<String> {
        match self.seats.lock() {
            Ok(seats) => seats.keys().cloned().collect(),
            Err(poisoned) => poisoned.into_inner().keys().cloned().collect(),
        }
    }

    #[cfg(test)]
    fn is_free(&self) -> bool {
        let seats = match self.seats.lock() {
            Ok(seats) => seats,
            Err(poisoned) => poisoned.into_inner(),
        };
        seats.len() < self.capacity
    }
}

impl AuthenticatedPeerGuard {
    /// Whether this guard still owns its seat — i.e. no newer connection for the
    /// same device has replaced it and the host has not removed it. Used to keep
    /// a replaced connection from acting as the member.
    fn is_current(&self) -> bool {
        let seats = match self.peers.seats.lock() {
            Ok(seats) => seats,
            Err(poisoned) => poisoned.into_inner(),
        };
        seats.get(&self.device_id) == Some(&self.generation)
    }
}

impl Drop for AuthenticatedPeerGuard {
    fn drop(&mut self) {
        let mut seats = match self.peers.seats.lock() {
            Ok(seats) => seats,
            Err(poisoned) => poisoned.into_inner(),
        };

        // Only the guard that still owns the seat releases it. A removal
        // already deleted the entry, so this is a no-op afterwards.
        if seats.get(&self.device_id) == Some(&self.generation) {
            seats.remove(&self.device_id);
        }
    }
}

/// The facts the host's authorization boundary needs, bundled so they cannot
/// drift apart as separate arguments threaded through the request handlers.
#[derive(Debug, Clone)]
struct HostAuthorization {
    require_scoped_ready: bool,
    manual_website: bool,
    direct_video: Option<DirectIdentity>,
    provider_room: Arc<Mutex<ProviderRoomAuthority>>,
    recent_guest_chat: Arc<Mutex<crate::chat::RecentRoomChat>>,
    watchlist_slots: Arc<tokio::sync::Semaphore>,
    recent_reactions: Arc<
        Mutex<(
            crate::chat::RecentRoomChat,
            crate::chat::ReactionRateLimiter,
        )>,
    >,
    /// The host's own device id. A guest may never claim it: host-authored
    /// events are recognised by sender, so impersonating the host would let a
    /// guest speak with the host's authority (MP-15).
    host_device_id: String,
    /// MP-16: the expiry of the invite this host issued, epoch ms. The host
    /// created this value itself, so it cannot be forged by a joiner — which
    /// is what makes host-side enforcement meaningful.
    invite_expires_at_ms: Option<i64>,
    /// M13: the bounded authenticated-seat registry.
    peers: AuthenticatedPeers,
    /// M13: the live connection of each seated guest, so the host can close the
    /// connection of a member it removes instead of waiting for them to leave.
    live: Arc<Mutex<std::collections::BTreeMap<String, Connection>>>,
}

impl HostAuthorization {
    #[cfg(test)]
    fn for_tests(host_device_id: &str) -> Self {
        Self {
            require_scoped_ready: false,
            host_device_id: host_device_id.to_owned(),
            recent_guest_chat: Default::default(),
            recent_reactions: Default::default(),
            watchlist_slots: Arc::new(tokio::sync::Semaphore::new(MAX_GUESTS.max(1))),
            manual_website: false,
            direct_video: None,
            invite_expires_at_ms: None,
            peers: AuthenticatedPeers::default(),
            live: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
            provider_room: std::sync::Arc::new(std::sync::Mutex::new(
                crate::providers::selection::ProviderRoomAuthority::default(),
            )),
        }
    }

    /// M13: remember the connection that holds `device_id`'s seat, replacing any
    /// stale handle. Bounded so a long party with many joiners cannot grow the
    /// map without limit: closed handles are pruned once it passes
    /// `MAX_TRACKED_CONNECTIONS`.
    fn track_connection(&self, device_id: &str, generation: u64, connection: &Connection) -> bool {
        let seats = self.peers.seats.lock().unwrap_or_else(|p| p.into_inner());
        if seats.get(device_id) != Some(&generation) {
            return false;
        }
        let previous = {
            let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
            if live.len() >= MAX_TRACKED_CONNECTIONS {
                live.retain(|_, connection| connection.close_reason().is_none());
            }
            live.insert(device_id.to_owned(), connection.clone())
        };
        drop(seats);
        if let Some(previous) = previous.filter(|old| old.stable_id() != connection.stable_id()) {
            previous.close(0u32.into(), b"seat replaced");
        }
        true
    }

    fn forget_connection(&self, device_id: &str, connection: &Connection) {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if live
            .get(device_id)
            .is_some_and(|current| current.stable_id() == connection.stable_id())
        {
            live.remove(device_id);
        }
    }
}

/// MP-16: current wall-clock time in epoch milliseconds.
fn epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[derive(Clone, Debug)]
pub struct QuicClient {
    endpoint: Endpoint,
    connection: Connection,
    credentials: RoomCredentials,
    identity: DeviceIdentity,
    next_seq: Arc<AtomicU64>,
}

impl QuicClient {
    pub(crate) fn close_room_transport(&self) {
        self.endpoint.close(0u32.into(), b"room closed");
    }

    pub(crate) fn is_same_connection(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.next_seq, &other.next_seq)
    }

    pub async fn connect(
        server_addr: SocketAddr,
        server_certificate_fingerprint: String,
        credentials: RoomCredentials,
        identity: crate::identity::DeviceIdentity,
        display_name: String,
    ) -> Result<(Self, AuthAccept), QuicError> {
        let endpoint = make_client_endpoint(server_certificate_fingerprint)?;
        let connection = endpoint.connect(server_addr, "localhost")?.await?;
        let hello = HelloPayload::local(display_name, &identity);
        let client = Self {
            endpoint,
            connection,
            credentials,
            identity,
            next_seq: Arc::new(AtomicU64::new(1)),
        };
        let response = client
            .send_request(ClientRequest::HelloAuth {
                hello: Box::new(hello),
                auth: Box::new(client.auth_request()),
            })
            .await?;

        match response {
            ServerResponse::AuthAccept(accept) => Ok((client, accept)),
            ServerResponse::AuthReject { code } => Err(QuicError::Auth(code)),
            _ => Err(QuicError::UnexpectedResponse),
        }
    }

    pub async fn provider_selection(&self) -> Result<ProviderRoomDescriptor, QuicError> {
        match self
            .send_control(ClientRequest::ProviderSelectionGet {
                seq: self.next_seq(),
                sender: self.identity.device_id.clone(),
            })
            .await?
        {
            ServerResponse::ProviderSelectionSnapshot { descriptor } => Ok(descriptor),
            _ => Err(QuicError::UnexpectedResponse),
        }
    }

    /// M18A: fetch the host's generic website source descriptor.
    pub async fn generic_source(
        &self,
    ) -> Result<Option<crate::providers::generic_source::GenericSourceDescriptor>, QuicError> {
        match self
            .send_control(ClientRequest::GenericSourceGet {
                seq: self.next_seq(),
                sender: self.identity.device_id.clone(),
            })
            .await?
        {
            ServerResponse::GenericSourceSnapshot { descriptor } => Ok(descriptor),
            _ => Err(QuicError::UnexpectedResponse),
        }
    }
    pub async fn acknowledge_provider(
        &self,
        acknowledgement: SelectionAck,
    ) -> Result<bool, QuicError> {
        match self
            .send_control(ClientRequest::ProviderSelectionAck {
                seq: self.next_seq(),
                sender: self.identity.device_id.clone(),
                acknowledgement,
            })
            .await?
        {
            ServerResponse::ProviderSelectionAckResult { accepted } => Ok(accepted),
            _ => Err(QuicError::UnexpectedResponse),
        }
    }

    pub async fn heartbeat(&self) -> Result<(), QuicError> {
        self.heartbeat_room_state().await.map(|_| ())
    }

    /// Return the host's current canonical room state. This is used after an
    /// authenticated transport replacement; it does not authorize a guest to
    /// resume playback on its own.
    pub async fn heartbeat_room_state(&self) -> Result<String, QuicError> {
        self.heartbeat_status().await.map(|(room, _, _)| room)
    }

    pub async fn heartbeat_status(
        &self,
    ) -> Result<(String, Option<u64>, Option<ReadinessRound>), QuicError> {
        let response = self
            .send_request(ClientRequest::Heartbeat {
                seq: self.next_seq(),
                sender: self.identity.device_id.clone(),
                sent_mono_us: monotonic_us(),
                room_state: "LOBBY".to_string(),
                last_seen_peer_seq: 0,
            })
            .await?;

        match response {
            ServerResponse::HeartbeatAck {
                room_state,
                shared_control_stamp,
                readiness_round,
            } => Ok((room_state, shared_control_stamp, readiness_round)),
            _ => Err(QuicError::UnexpectedResponse),
        }
    }

    pub async fn rtt_probe(&self) -> Result<RttResult, QuicError> {
        let start = Instant::now();
        let response = self
            .send_request(ClientRequest::Ping {
                seq: self.next_seq(),
                sender: self.identity.device_id.clone(),
                sent_mono_us: monotonic_us(),
                probe_id: 1,
                t0_us: 0,
            })
            .await?;

        match response {
            ServerResponse::Pong { .. } => Ok(RttResult {
                rtt_us: start.elapsed().as_micros(),
            }),
            _ => Err(QuicError::UnexpectedResponse),
        }
    }

    /// One CLOCK_PING probe. Returns the full Pong so the guest can compute a
    /// proper `ClockSample` (t0 guest / host receive / host send / t3 guest).
    pub async fn clock_probe(&self, probe_id: u64, t0_us: u64) -> Result<ClockSample, QuicError> {
        let response = self
            .send_request(ClientRequest::Ping {
                seq: self.next_seq(),
                sender: self.identity.device_id.clone(),
                sent_mono_us: monotonic_us(),
                probe_id,
                t0_us,
            })
            .await?;

        match response {
            ServerResponse::Pong {
                host_receive_us,
                host_send_us,
                ..
            } => Ok(ClockSample {
                t0_guest_us: t0_us as i64,
                host_receive_us: host_receive_us as i64,
                host_send_us: host_send_us as i64,
                t3_guest_us: monotonic_us() as i64,
            }),
            _ => Err(QuicError::UnexpectedResponse),
        }
    }

    pub async fn send_play_ready(
        &self,
        operation_id: String,
        ready: bool,
        position_ms: u64,
        buffer_ahead_ms: u64,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::PlayReady {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            operation_id,
            ready,
            position_ms,
            buffer_ahead_ms,
        })
        .await
    }

    pub async fn send_pause_ready(
        &self,
        operation_id: String,
        ready: bool,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::PauseReady {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            operation_id,
            ready,
        })
        .await
    }

    pub async fn send_seek_ready(
        &self,
        operation_id: String,
        ready: bool,
        buffer_ahead_ms: u64,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::SeekReady {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            operation_id,
            ready,
            buffer_ahead_ms,
        })
        .await
    }

    pub async fn send_clock_result(
        &self,
        offset_to_host_us: i64,
        rtt_p95_us: u64,
        sample_count: u64,
        quality: &str,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::ClockResult {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            offset_to_host_us,
            rtt_us: rtt_p95_us,
            sample_count,
            quality: quality.to_string(),
        })
        .await
    }

    pub async fn send_control_request(
        &self,
        request_id: String,
        action: String,
        parameters: serde_json::Value,
        shared_control_stamp: Option<u64>,
        control_source: Option<String>,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::ControlRequest {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            request_id,
            action,
            parameters,
            shared_control_stamp,
            control_source,
        })
        .await
    }

    /// (§56): guest acknowledges a schedule. Fire-and-forget like
    /// the other guest control sends — the authoritative confirmation arrives
    /// as the host's ScheduleAccept *broadcast*.
    pub async fn send_schedule_accept(
        &self,
        schedule_id: String,
        accepted: bool,
    ) -> Result<ServerResponse, QuicError> {
        self.send_schedule_accept_revision(schedule_id, accepted, None)
            .await
    }

    pub async fn send_schedule_accept_revision(
        &self,
        schedule_id: String,
        accepted: bool,
        revision: Option<u64>,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::ScheduleAccept {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            schedule_id,
            accepted,
            revision,
        })
        .await
    }

    pub async fn upload_synthetic_payload(
        &self,
        bytes: u64,
        chunk_size: usize,
    ) -> Result<ThroughputResult, QuicError> {
        let (mut send, mut recv) = self.connection.open_bi().await?;
        let request = ClientRequest::ThroughputUpload {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            sent_mono_us: monotonic_us(),
            bytes,
        };
        write_request(&mut send, &request).await?;

        let chunk = vec![0xA5; chunk_size.max(1)];
        let mut remaining = bytes;
        while remaining > 0 {
            let len = remaining.min(chunk.len() as u64) as usize;
            send.write_all(&chunk[..len]).await?;
            remaining -= len as u64;
        }
        send.finish().map_err(|_| QuicError::ClosedStream)?;

        let response = read_response(&mut recv).await?;
        match response {
            ServerResponse::ThroughputResult {
                bytes,
                elapsed_us,
                goodput_bps,
            } => Ok(ThroughputResult {
                bytes,
                elapsed_us,
                goodput_bps,
            }),
            _ => Err(QuicError::UnexpectedResponse),
        }
    }

    pub async fn send_control(&self, request: ClientRequest) -> Result<ServerResponse, QuicError> {
        self.send_request(request).await
    }

    pub async fn send_ready_state(
        &self,
        ready: bool,
        buffer_ahead_ms: u64,
    ) -> Result<ServerResponse, QuicError> {
        self.send_media_ready(ready, buffer_ahead_ms, None).await
    }

    /// Real lost-request fixture: the sender cancelled its newly opened stream
    /// before the complete Ready intent reached the host. The connection stays up.
    #[cfg(test)]
    pub(crate) async fn cancel_unsent_ready_stream(&self) -> Result<(), QuicError> {
        let (mut send, mut recv) = self.connection.open_bi().await?;
        send.reset(0u32.into())
            .map_err(|_| QuicError::ClosedStream)?;
        let _ = recv.stop(0u32.into());
        Ok(())
    }

    pub(crate) fn reserve_ready_revision(&self) -> u64 {
        self.next_seq()
    }
    pub(crate) async fn send_scoped_ready(
        &self,
        ballot: &ReadinessBallot,
    ) -> Result<bool, QuicError> {
        match self
            .send_control(ClientRequest::ScopedReady {
                seq: self.next_seq(),
                sender: self.identity.device_id.clone(),
                ballot: ballot.clone(),
            })
            .await?
        {
            ServerResponse::ScopedReadyAck { revision, accepted }
                if revision == ballot.revision =>
            {
                Ok(accepted)
            }
            _ => Err(QuicError::UnexpectedResponse),
        }
    }
    pub async fn send_media_ready(
        &self,
        ready: bool,
        buffer_ahead_ms: u64,
        direct_video: Option<DirectIdentity>,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::ReadyState {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            ready,
            buffer_ahead_ms,
            direct_video,
        })
        .await
    }

    pub async fn send_chat_message(
        &self,
        message_id: Uuid,
        body: String,
        created_host_time_us: u64,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::ChatMessage {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            message_id: message_id.to_string(),
            body,
            created_host_time_us,
        })
        .await
    }

    pub fn watchlist_pages(
        &self,
        entries: &[crate::watchlist::WatchlistEntry],
    ) -> Result<Vec<Vec<crate::watchlist::WatchlistEntry>>, crate::watchlist::WatchlistError> {
        watchlist_request_pages(&self.identity.device_id, entries)
    }

    /// M9B: push this device's watchlist to the host for merging.
    pub async fn send_watchlist_sync(
        &self,
        entries: Vec<crate::watchlist::WatchlistEntry>,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::WatchlistSync {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            entries,
        })
        .await
    }

    /// M12: push this device's social state to the host for merging.
    ///
    /// The frame is fitted to the control budget first: a large history cannot
    /// silently blow past `MAX_CONTROL_MESSAGE_BYTES` and drop the whole sync
    /// on the floor.
    pub async fn send_social_sync(
        &self,
        snapshot: crate::social::SocialSnapshot,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::SocialSync {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            snapshot: snapshot.fitted(crate::social::MAX_SOCIAL_FRAME_BYTES),
        })
        .await
    }

    pub async fn send_reaction(
        &self,
        reaction_id: Uuid,
        reaction: String,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::Reaction {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            reaction_id: reaction_id.to_string(),
            reaction,
        })
        .await
    }

    pub async fn send_call_signal(
        &self,
        signal_type: String,
        data: String,
        to_device_id: Option<String>,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::CallSignal {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            signal_type,
            data,
            to_device_id,
        })
        .await
    }

    /// Report local buffer starvation/recovery to the host.
    ///
    /// The host treats this as canonical strict-sync input: `stalled: true`
    /// pauses the room at the reported position, `stalled: false` resumes it.
    pub async fn send_buffer_status(
        &self,
        position_ms: u64,
        buffer_ahead_ms: u64,
        stalled: bool,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::BufferStatus {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            position_ms,
            buffer_ahead_ms,
            stalled,
        })
        .await
    }

    /// M20B: answer a room-wide rendition announcement.
    ///
    /// The reply is the guest's proof (or refusal); the host's coordinator
    /// decides what the room does with it.
    pub async fn report_rendition_reply(
        &self,
        switch_id: &str,
        ready: bool,
        reason: Option<String>,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::RenditionReply {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            switch_id: switch_id.to_string(),
            ready,
            reason,
        })
        .await
    }

    /// M25A: confirm this guest is actually playing the committed rendition.
    pub async fn report_rendition_commit_ack(
        &self,
        switch_id: &str,
        media_id: &str,
    ) -> Result<ServerResponse, QuicError> {
        self.send_control(ClientRequest::RenditionCommitAck {
            seq: self.next_seq(),
            sender: self.identity.device_id.clone(),
            switch_id: switch_id.to_string(),
            media_id: media_id.to_string(),
        })
        .await
    }

    /// M3: Fetch the media manifest from the host for Local Perfect transfer.
    pub async fn fetch_local_media_manifest(
        &self,
    ) -> Result<crate::media::manifest::MediaManifest, QuicError> {
        self.fetch_local_media_manifest_for(None).await
    }

    /// M20B: fetch the manifest of a named rendition.
    ///
    /// The host resolves the media id against the rendition it prepared for
    /// the room (and the file it is serving), so a guest can prove it can read
    /// the exact rendition before the switch commits.
    pub async fn fetch_local_media_manifest_for(
        &self,
        media_id: Option<&str>,
    ) -> Result<crate::media::manifest::MediaManifest, QuicError> {
        let response = self
            .send_control(ClientRequest::ManifestRequest {
                seq: self.next_seq(),
                sender: self.identity.device_id.clone(),
                media_id: media_id.map(str::to_string),
            })
            .await?;
        match response {
            ServerResponse::ManifestResponse { manifest }
                if media_id.is_none_or(|id| id == manifest.media_id) =>
            {
                Ok(manifest)
            }
            ServerResponse::MediaError { .. } => Err(QuicError::UnexpectedResponse),
            _ => Err(QuicError::UnexpectedResponse),
        }
    }

    /// M3: Fetch a single chunk from the host by index.
    ///
    /// The chunk is transported on a dedicated QUIC stream using the binary
    /// chunk-stream format (`MPCK` magic, PROTOCOL_SPEC §45). Control JSON
    /// never carries media payloads.
    pub async fn fetch_local_media_chunk(
        &self,
        media_id: &str,
        chunk_index: u64,
    ) -> Result<crate::media::transfer::ChunkPacket, QuicError> {
        let (mut send, mut recv) = self.connection.open_bi().await?;
        write_request(
            &mut send,
            &ClientRequest::ChunkRequest {
                seq: self.next_seq(),
                sender: self.identity.device_id.clone(),
                media_id: media_id.to_string(),
                chunk_index,
            },
        )
        .await?;
        send.finish().map_err(|_| QuicError::ClosedStream)?;

        // Read the leading 4 bytes: a binary chunk starts with the MPCK
        // magic; otherwise the host wrote a JSON error response.
        let mut magic = [0u8; 4];
        recv.read_exact(&mut magic)
            .await
            .map_err(|error| QuicError::ReadExact(error.to_string()))?;
        let mut rest = recv
            .read_to_end(MAX_RAW_STREAM_BYTES)
            .await
            .map_err(QuicError::Read)?;
        let mut payload = Vec::with_capacity(4 + rest.len());
        payload.extend_from_slice(&magic);
        payload.append(&mut rest);
        if &magic == crate::media::transfer::CHUNK_MAGIC {
            let packet = crate::media::transfer::decode_chunk_stream(&payload)
                .map_err(|_| QuicError::UnexpectedResponse)?;
            if packet.media_id != media_id || u64::from(packet.chunk_index) != chunk_index {
                return Err(QuicError::UnexpectedResponse);
            }
            return Ok(packet);
        }
        let response: ServerResponse =
            serde_json::from_slice(&payload).map_err(|_| QuicError::UnexpectedResponse)?;
        match response {
            ServerResponse::ChunkUnavailable { .. }
            | ServerResponse::MediaError { .. }
            | ServerResponse::AuthReject { .. } => Err(QuicError::UnexpectedResponse),
            _ => Err(QuicError::UnexpectedResponse),
        }
    }

    /// Receive the next event opened by the host.
    ///
    /// The Host opens one bidirectional stream per [`EventEnvelope`] (see
    /// `handle_connection`'s dispatcher task) and writes a single envelope
    /// into the stream before half-closing the send side. The Guest side
    /// therefore calls [`Connection::accept_bi`] to receive the next
    /// server-opened stream, reads a single envelope from it, then discards
    /// the unused `send` half.
    ///
    /// Using `accept_bi` for receiving host-originated events is critical:
    /// the alternative (Guest opens a stream and reads from it) would
    /// race against the host's accept loop for client→host requests.
    pub async fn listen_for_server_event(&self) -> Result<EventEnvelope, QuicError> {
        let (_send, mut recv) = self.connection.accept_bi().await?;
        let envelope = read_event_envelope(&mut recv).await?;
        // Drain any trailing EOF and discard the unused send half. Errors here
        // are tolerated — the envelope was already received.
        let _ = recv.read_to_end(0).await;
        Ok(envelope)
    }

    pub async fn wait_idle(&self) {
        self.connection.close(0u32.into(), b"done");
        self.endpoint.wait_idle().await;
    }

    fn auth_request(&self) -> AuthRequest {
        let invite_nonce = Uuid::now_v7().to_string();
        let join_secret_hash = self.credentials.join_secret_hash();
        AuthRequest {
            room_id: self.credentials.room_id.clone(),
            join_secret_hash: join_secret_hash.clone(),
            invite_nonce: invite_nonce.clone(),
            device_signature: self.identity.sign_auth_request(
                &self.credentials.room_id,
                &join_secret_hash,
                &invite_nonce,
            ),
        }
    }

    async fn send_request(&self, request: ClientRequest) -> Result<ServerResponse, QuicError> {
        let (mut send, mut recv) = self.connection.open_bi().await?;
        write_request(&mut send, &request).await?;
        send.finish().map_err(|_| QuicError::ClosedStream)?;
        read_response(&mut recv).await
    }

    fn next_seq(&self) -> u64 {
        self.next_seq.fetch_add(1, Ordering::SeqCst)
    }
}

pub fn loopback_bind_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
}

/// Local bind address for a QUIC client endpoint.
///
/// The client must NOT pin its source socket to the loopback address: macOS
/// refuses to send UDP from a `127.0.0.1`-bound socket to a destination that
/// is routed through a non-loopback interface, and a real guest's destination
/// is the host's Tailscale CGNAT IPv4. Binding to the unspecified address lets
/// the OS choose the correct source interface per destination (Tailscale's
/// utun for remote CGNAT hosts, loopback for dev-loopback hosts). This is what
/// makes a genuine two-device Tailscale join work.
pub fn client_bind_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
}

pub fn tailscale_bind_addr(local_ipv4: Ipv4Addr) -> Result<SocketAddr, QuicError> {
    let addr = SocketAddr::new(
        IpAddr::V4(local_ipv4),
        crate::network::tailscale::DEFAULT_TAILSCALE_PORT,
    );
    validate_quic_bind_addr(addr)?;
    Ok(addr)
}

pub fn validate_quic_bind_addr(bind_addr: SocketAddr) -> Result<(), QuicError> {
    match bind_addr.ip() {
        IpAddr::V4(ipv4) if ipv4.is_loopback() || is_tailscale_ipv4(ipv4) => Ok(()),
        _ => Err(QuicError::InvalidBindAddress),
    }
}

fn is_tailscale_ipv4(ipv4: Ipv4Addr) -> bool {
    crate::network::tailscale::is_usable_tailscale_ipv4(ipv4)
}

pub fn certificate_fingerprint(certificate: &rustls::pki_types::CertificateDer<'_>) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(certificate.as_ref()))
}

fn hash_secret(secret: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(secret.as_bytes()))
}

fn current_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        _ => "unsupported",
    }
}

/// The rustls half of [`configure_server`], split out so tests can assert on
/// the TLS *policy* itself (0-RTT, ALPN) rather than only on its effects.
fn server_crypto_config(
    cert_der: CertificateDer<'static>,
    priv_key: PrivatePkcs8KeyDer<'static>,
) -> Result<rustls::ServerConfig, QuicError> {
    let mut crypto = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], priv_key.into())
        .map_err(|error| QuicError::Tls(error.to_string()))?;
    crypto.alpn_protocols = MOVIE_PARTY_ALPN
        .iter()
        .map(|value| value.to_vec())
        .collect();
    Ok(crypto)
}

fn configure_server() -> Result<(ServerConfig, CertificateDer<'static>), QuicError> {
    ensure_crypto_provider();
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()])
        .map_err(|error| QuicError::Tls(error.to_string()))?;
    let cert_der = CertificateDer::from(cert.cert);
    let priv_key = PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());

    let crypto = server_crypto_config(cert_der.clone(), priv_key)?;
    // `QuicServerConfig::try_from` is where quinn enforces its TLS 1.3-only
    // requirement: a config that cannot do TLS 1.3 is rejected here.
    let crypto =
        QuicServerConfig::try_from(crypto).map_err(|error| QuicError::Tls(error.to_string()))?;
    Ok((ServerConfig::with_crypto(Arc::new(crypto)), cert_der))
}

/// Verifies the peer's certificate by pinned SHA-256 fingerprint **and**
/// proves possession of that certificate's private key.
///
/// Fingerprint pinning alone is *not* authentication. The certificate DER is
/// public: it is generated per host session, sent in the clear in every
/// handshake, and its fingerprint travels in the invite. Anyone holding a
/// copy could present it. TLS 1.3 proves key possession through the
/// `CertificateVerify` signature, so that signature must be checked against
/// the certificate's own public key — which is what these callbacks now do
/// (F44). Without it the pin restricts *which* certificate is acceptable but
/// authenticates nothing.
struct FingerprintVerifier {
    fingerprint: String,
    /// Signature algorithms of the crypto provider the endpoint was built
    /// with. Must come from the same provider, or a legitimately negotiated
    /// scheme could be rejected as unsupported.
    signature_algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl std::fmt::Debug for FingerprintVerifier {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `WebPkiSupportedAlgorithms` is not `Debug`; the trait requires it,
        // so render only the pin.
        formatter
            .debug_struct("FingerprintVerifier")
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
}

impl rustls::client::danger::ServerCertVerifier for FingerprintVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let actual = certificate_fingerprint(end_entity);
        if actual == self.fingerprint {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("fingerprint mismatch".into()))
        }
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.signature_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.signature_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.signature_algorithms.supported_schemes()
    }
}

/// The rustls half of [`make_client_endpoint`], split out so tests can assert
/// on the TLS policy (0-RTT, ALPN) directly.
fn client_crypto_config(server_certificate_fingerprint: String) -> rustls::ClientConfig {
    let verifier = std::sync::Arc::new(FingerprintVerifier {
        fingerprint: server_certificate_fingerprint,
        signature_algorithms: installed_signature_algorithms(),
    });
    let mut crypto = rustls::ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    crypto.alpn_protocols = MOVIE_PARTY_ALPN
        .iter()
        .map(|value| value.to_vec())
        .collect();
    crypto
}

fn make_client_endpoint(server_certificate_fingerprint: String) -> Result<Endpoint, QuicError> {
    ensure_crypto_provider();
    let crypto = client_crypto_config(server_certificate_fingerprint);

    let crypto =
        QuicClientConfig::try_from(crypto).map_err(|error| QuicError::Tls(error.to_string()))?;
    let client_config = ClientConfig::new(Arc::new(crypto));
    let mut endpoint = Endpoint::client(client_bind_addr())?;
    endpoint.set_default_client_config(client_config);
    Ok(endpoint)
}

pub(crate) fn ensure_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// Signature algorithms of the process-wide crypto provider actually in
/// use. Read back from the installed default so the client verifier and the
/// endpoint are guaranteed to agree on schemes, even if another provider
/// was installed before Movie Party had a chance to.
pub(crate) fn installed_signature_algorithms() -> rustls::crypto::WebPkiSupportedAlgorithms {
    rustls::crypto::CryptoProvider::get_default()
        .map(|provider| provider.signature_verification_algorithms)
        .unwrap_or_else(|| {
            rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms
        })
}

#[allow(clippy::too_many_arguments)]
async fn handle_connection(
    connection: Connection,
    credentials: RoomCredentials,
    replay_guard: AuthReplayGuard,
    host_display_name: String,
    authorization: HostAuthorization,
    event_callback: Option<std::sync::Arc<dyn Fn(QuicHostEvent) + Send + Sync>>,
    local_media: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    rendition_media: RenditionMediaHandle,
    event_tx: Option<std::sync::Arc<broadcast::Sender<EventEnvelope>>>,
    coordinator: std::option::Option<
        std::sync::Arc<std::sync::Mutex<crate::sync::local::LocalSyncCoordinator>>,
    >,
    shared_controls: Option<std::sync::Arc<AtomicU64>>,
    auth_deadline: Duration,
) -> Result<(), QuicError> {
    let session = Arc::new(Mutex::new(ConnectionSession::default()));

    // MP-19: enforce a bounded time-to-authentication. A peer that completes
    // the QUIC/TLS handshake can otherwise keep the connection (and its
    // forwarder task) alive indefinitely with heartbeats while never
    // authenticating. The watchdog exits as soon as the session records an
    // authenticated device; after the deadline it closes the connection with
    // an application code the peer can surface.
    {
        let watchdog_session = session.clone();
        let watchdog_connection = connection.clone();
        tokio::spawn(async move {
            let started = tokio::time::Instant::now();
            loop {
                if lock_session(&watchdog_session)
                    .authenticated_device_id
                    .is_some()
                {
                    return;
                }
                if started.elapsed() >= auth_deadline {
                    watchdog_connection.close(
                        quinn::VarInt::from_u32(AUTH_DEADLINE_CLOSE_CODE),
                        b"authentication deadline exceeded",
                    );
                    return;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
    }

    if let Some(ref tx) = event_tx {
        let connection_for_events = connection.clone();
        let mut rx = tx.subscribe();
        let session_for_events = session.clone();
        let host_device_id = authorization.host_device_id.clone();
        tokio::spawn(async move {
            let session = session_for_events;
            loop {
                // Never keep this receiver's sender alive by capturing it.
                // A quiet room may emit nothing after a guest disconnects;
                // that guest's old forwarder must still drop its connection.
                let received = tokio::select! {
                    _ = connection_for_events.closed() => break,
                    received = rx.recv() => received,
                };
                let envelope = match classify_event_poll(received) {
                    EventPoll::Item(envelope) => envelope,
                    // Falling behind is not the channel closing. Breaking here
                    // used to end the guest's event stream for the rest of the
                    // session — no commits, no chat — while heartbeats kept the
                    // room looking connected in both directions.
                    EventPoll::Lagged(skipped) => {
                        tracing::warn!(
                            skipped,
                            "host event forwarder fell behind; continuing to deliver"
                        );
                        continue;
                    }
                    EventPoll::Closed => break,
                };
                // Nothing leaves this connection before `HelloAuth` has been
                // accepted. A completed QUIC handshake proves the *host* to the
                // guest; it proves nothing about the guest to the host, and the
                // room's chat, playback commits, schedule metadata and call
                // signals are not public to whoever can reach the port.
                let recipient = {
                    let session = lock_session(&session);
                    if !session
                        .authenticated_peer
                        .as_ref()
                        .is_some_and(|peer| peer.is_current())
                    {
                        continue;
                    }
                    session.authenticated_device_id.clone()
                };
                let Some(recipient) = recipient else {
                    continue;
                };
                if !event_for_guest(&envelope, &host_device_id, &recipient) {
                    continue;
                }
                let Ok((mut send, _)) = connection_for_events.open_bi().await else {
                    break;
                };
                if write_event_envelope(&mut send, &envelope).await.is_err() {
                    break;
                }
                if send.finish().is_err() {
                    break;
                }
            }
        });
    }

    loop {
        let stream = connection.accept_bi().await;
        let stream = match stream {
            Ok(stream) => stream,
            Err(quinn::ConnectionError::ApplicationClosed { .. }) => {
                let device = lock_session(&session).authenticated_device_id.clone();
                if let Some(device) = device {
                    authorization.forget_connection(&device, &connection);
                }
                fire_peer_disconnected(&session, &event_callback);
                release_authenticated_peer(&session);
                return Ok(());
            }
            Err(error) => {
                let device = lock_session(&session).authenticated_device_id.clone();
                if let Some(device) = device {
                    authorization.forget_connection(&device, &connection);
                }
                fire_peer_disconnected(&session, &event_callback);
                release_authenticated_peer(&session);
                return Err(QuicError::Connection(error));
            }
        };

        let credentials = credentials.clone();
        let replay_guard = replay_guard.clone();
        let session = session.clone();
        let host_display_name = host_display_name.clone();
        let authorization = authorization.clone();
        let event_callback = event_callback.clone();
        let local_media = local_media.clone();
        let rendition_media = rendition_media.clone();
        let coordinator = coordinator.clone();
        let event_tx = event_tx.clone();
        let shared_controls = shared_controls.clone();
        // The accept loop still needs the connection after this task takes one.
        let task_connection = connection.clone();
        tokio::spawn(async move {
            let _ = handle_request(
                stream,
                credentials,
                replay_guard,
                host_display_name,
                authorization,
                event_callback,
                local_media,
                rendition_media,
                session,
                coordinator,
                event_tx,
                shared_controls,
                task_connection,
            )
            .await;
        });
    }
}

/// One step of a `broadcast` delivery loop.
///
/// `Lagged` means "you missed N messages; keep reading". Treating it as
/// terminal — which both delivery loops used to do — silently ended an event
/// stream that was still perfectly healthy: the QUIC connection stayed up, so
/// the peer saw a connected room and simply never received another commit.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EventPoll<T> {
    Item(T),
    /// `n` messages were dropped because this reader fell behind.
    Lagged(u64),
    Closed,
}

pub(crate) fn classify_event_poll<T>(
    result: Result<T, broadcast::error::RecvError>,
) -> EventPoll<T> {
    match result {
        Ok(item) => EventPoll::Item(item),
        Err(broadcast::error::RecvError::Lagged(skipped)) => EventPoll::Lagged(skipped),
        Err(broadcast::error::RecvError::Closed) => EventPoll::Closed,
    }
}

#[derive(Debug, Default)]
struct ConnectionSession {
    authenticated_device_id: Option<String>,
    authenticated_display_name: Option<String>,
    sequence_tracker: SequenceTracker,
    direct_video_ready_seq: u64,
    last_buffer_report_seq: u64,
    direct_video_ready: bool,
    guest_clock_offset_to_host_us: i64,
    guest_clock_rtt_p95_us: u64,
    guest_clock_sample_count: u64,
    guest_clock_quality: String,
    // Only the two current source classes (original / prepared). A replacement
    // never inherits the former source's name just because a path still exists.
    served_manifests: std::collections::VecDeque<ServedManifest>,
    manifest_inspection_gate: Arc<tokio::sync::Mutex<()>>,
    /// MP-18: holds the authenticated-peer slot for this connection. Dropping
    /// it releases the slot, which is the backstop behind the explicit release
    /// at connection teardown.
    authenticated_peer: Option<AuthenticatedPeerGuard>,
}

/// MP-18: release this connection's authenticated-peer slot, if it holds one.
///
/// Called when the connection loop ends so the slot is freed at *connection*
/// teardown rather than whenever the last in-flight request task happens to
/// finish. `AuthenticatedPeerGuard::drop` is the backstop.
fn release_authenticated_peer(session: &Arc<Mutex<ConnectionSession>>) {
    lock_session(session).authenticated_peer = None;
}

fn fire_peer_disconnected(
    session: &Arc<Mutex<ConnectionSession>>,
    event_callback: &Option<std::sync::Arc<dyn Fn(QuicHostEvent) + Send + Sync>>,
) {
    let session = lock_session(session);
    if session
        .authenticated_peer
        .as_ref()
        .is_some_and(|g| !g.is_current())
    {
        return;
    }
    if let Some(device_id) = session.authenticated_device_id.clone() {
        if let Some(ref cb) = event_callback {
            cb(QuicHostEvent::PeerDisconnected {
                device_id,
                seat: session.authenticated_peer.as_ref().map(|g| g.generation),
            });
        }
    }
}

fn guest_display_name(session: &Arc<Mutex<ConnectionSession>>) -> String {
    lock_session(session)
        .authenticated_display_name
        .clone()
        .unwrap_or_else(|| "Guest".to_string())
}

fn event_for_guest(envelope: &EventEnvelope, host: &str, guest: &str) -> bool {
    if envelope
        .event
        .recipient()
        .is_some_and(|recipient| recipient != guest)
    {
        return false;
    }
    if envelope.event.is_schedule() {
        return envelope.sender == host && envelope.event.recipient() == Some(guest);
    }
    !(envelope.event.is_guest_proposal() && envelope.sender != host)
}

fn broadcast_guest_event(
    event_tx: &Option<std::sync::Arc<broadcast::Sender<EventEnvelope>>>,
    seq: u64,
    sender_device_id: &str,
    room_id: &str,
    event: ServerEvent,
) {
    let _ = try_broadcast_guest_event(event_tx, seq, sender_device_id, room_id, event);
}

fn try_broadcast_guest_event(
    event_tx: &Option<Arc<broadcast::Sender<EventEnvelope>>>,
    seq: u64,
    sender_device_id: &str,
    room_id: &str,
    event: ServerEvent,
) -> bool {
    event_tx.as_ref().is_some_and(|tx| {
        tx.send(EventEnvelope {
            v_major: ENVELOPE_V_MAJOR,
            v_minor: ENVELOPE_V_MINOR,
            room_id: room_id.to_string(),
            seq,
            sender: sender_device_id.to_string(),
            sent_mono_us: monotonic_us(),
            event,
        })
        .is_ok()
    })
}

/// A 256 KiB write that took at least 1 ms of real stream time is a lower
/// bound on what the host's uplink delivered: 256 KiB in 1 ms is ~2 Gbps, so
/// anything accepted here was observed on the wire, never invented. The bound
/// is deliberately loose; capacity built from a lower bound stays honest.
const UPLINK_SAMPLE_MIN_BYTES: u64 = 256 * 1024;
const UPLINK_SAMPLE_MIN_ELAPSED: Duration = Duration::from_millis(1);

fn uplink_sample_bps(bytes: u64, elapsed: Duration) -> Option<u64> {
    if bytes < UPLINK_SAMPLE_MIN_BYTES || elapsed < UPLINK_SAMPLE_MIN_ELAPSED {
        return None;
    }
    let micros = elapsed.as_micros().max(1) as u64;
    Some(bytes.saturating_mul(8).saturating_mul(1_000_000) / micros)
}

/// Resolve which file a media request means (M20B).
///
/// A request that names the rendition the room is deciding on reads the
/// prepared file; otherwise the current original is a candidate. The caller
/// verifies its actual manifest against the requested identity before either
/// returning a manifest or sending any chunk. Resolution alone is not proof.
fn resolve_served_media(
    local_media: &std::sync::Arc<std::sync::Mutex<Option<String>>>,
    rendition_media: &RenditionMediaHandle,
    requested: Option<&str>,
) -> Result<String, (&'static str, &'static str)> {
    if let Some(media_id) = requested {
        let prepared = rendition_media
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(prepared) = prepared.filter(|prepared| prepared.media_id == media_id) {
            return Ok(prepared.path);
        }
    }
    local_media
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
        .ok_or(("MP-MEDIA-002", "no local media available"))
}

#[allow(clippy::too_many_arguments)]
async fn handle_request(
    (mut send, mut recv): (quinn::SendStream, quinn::RecvStream),
    credentials: RoomCredentials,
    replay_guard: AuthReplayGuard,
    host_display_name: String,
    authorization: HostAuthorization,
    event_callback: Option<std::sync::Arc<dyn Fn(QuicHostEvent) + Send + Sync>>,
    _local_media: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    _rendition_media: RenditionMediaHandle,
    session: Arc<Mutex<ConnectionSession>>,
    coordinator: std::option::Option<
        std::sync::Arc<std::sync::Mutex<crate::sync::local::LocalSyncCoordinator>>,
    >,
    event_tx: Option<std::sync::Arc<broadcast::Sender<EventEnvelope>>>,
    shared_controls: Option<std::sync::Arc<AtomicU64>>,
    connection: Connection,
) -> Result<(), QuicError> {
    let request = read_request(&mut recv).await?;
    // In a real scoped room, an authenticated request callback can be
    // delayed behind the room-event gate while its seat is retired. Capture
    // the exact current seat before any request work and recheck inside the
    // runtime. HelloAuth/disconnect already have their own seat stamp.
    let event_callback = if authorization.require_scoped_ready
        && !matches!(&request, ClientRequest::HelloAuth { .. })
    {
        let stamp = {
            let s = lock_session(&session);
            s.authenticated_peer
                .as_ref()
                .map(|peer| (peer.device_id.clone(), peer.generation))
        };
        event_callback
            .zip(stamp)
            .map(|(callback, (device_id, seat))| {
                Arc::new(move |event| {
                    callback(QuicHostEvent::SeatScoped {
                        device_id: device_id.clone(),
                        seat,
                        event: Box::new(event),
                    })
                }) as Arc<dyn Fn(QuicHostEvent) + Send + Sync>
            })
    } else {
        event_callback
    };
    let response = match request {
        ClientRequest::HelloAuth { hello, auth } => {
            let authenticated_device_id = hello.device_id.clone();
            let guest_display_name = hello.display_name.clone();
            let peer_version = hello.provider_selection_version;
            match validate_handshake(
                &credentials,
                &replay_guard,
                *hello,
                *auth,
                host_display_name,
                &authorization,
            ) {
                ServerResponse::AuthAccept(mut accept) => {
                    let mut session = lock_session(&session);
                    // MP-18: `validate_handshake` can only pre-check the slot —
                    // two connections may both find it free. The claim is what
                    // actually decides, and it happens under the session lock
                    // so a connection claims at most once.
                    match authorization.peers.claim(&authenticated_device_id) {
                        Some(guard) => {
                            let seat = guard.generation;
                            session.authenticated_peer = Some(guard);
                            session.authenticated_device_id = Some(authenticated_device_id.clone());
                            session.authenticated_display_name = Some(guest_display_name.clone());
                            drop(session);
                            // M13: keep the live handle so the host can remove
                            // this member immediately instead of waiting for a
                            // heartbeat timeout.
                            if !authorization.track_connection(
                                &authenticated_device_id,
                                seat,
                                &connection,
                            ) {
                                ServerResponse::AuthReject {
                                    code: "AUTH_CONNECTION_REPLACED".into(),
                                }
                            } else {
                                {
                                    let mut room = authorization
                                        .provider_room
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    room.peer_version = peer_version;
                                    room.peer_connected = true;
                                    room.guest_ack = None;
                                    accept.provider_room = (peer_version
                                        == Some(SELECTION_VERSION))
                                    .then(|| room.descriptor.clone());
                                    accept.direct_video = authorization.direct_video.clone();
                                    accept.manual_website = authorization.manual_website;
                                    accept.shared_control_stamp = shared_controls
                                        .as_ref()
                                        .map(|flag| flag.load(Ordering::SeqCst));
                                }

                                accept.readiness_round = coordinator.as_ref().map(|coord| {
                                    coord
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .readiness_round
                                        .number
                                });
                                if let Some(ref cb) = event_callback {
                                    cb(QuicHostEvent::PeerAuthenticated {
                                        device_id: authenticated_device_id,
                                        display_name: guest_display_name,
                                        seat: Some(seat),
                                    });
                                }
                                ServerResponse::AuthAccept(accept)
                            }
                        }
                        None => ServerResponse::AuthReject {
                            code: if authorization.peers.accepting.load(Ordering::Acquire) {
                                "SERVER_FULL"
                            } else {
                                "ROOM_REVALIDATING"
                            }
                            .to_string(),
                        },
                    }
                }
                rejection => rejection,
            }
        }
        ClientRequest::ProviderSelectionGet { seq, sender } => {
            match validate_provider_sequence(&session, &sender, seq) {
                Ok(()) => ServerResponse::ProviderSelectionSnapshot {
                    descriptor: authorization
                        .provider_room
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .descriptor
                        .clone(),
                },
                Err(code) => ServerResponse::AuthReject { code },
            }
        }
        ClientRequest::GenericSourceGet { seq, sender } => {
            match validate_provider_sequence(&session, &sender, seq) {
                Ok(()) => ServerResponse::GenericSourceSnapshot {
                    descriptor: authorization
                        .provider_room
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .generic_source
                        .clone(),
                },
                Err(code) => ServerResponse::AuthReject { code },
            }
        }
        ClientRequest::ProviderSelectionAck {
            seq,
            sender,
            acknowledgement,
        } => match validate_provider_sequence(&session, &sender, seq) {
            Ok(()) => {
                // This non-wire presentation stamp comes from the admitted connection,
                // never the packet. Consumers recheck its current member generation.
                let owner = lock_session(&session)
                    .authenticated_peer
                    .as_ref()
                    .map(|g| (g.device_id.clone(), g.generation));
                let accepted = {
                    let mut room = authorization
                        .provider_room
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let ok = room.acknowledge(acknowledgement).is_ok();
                    if ok {
                        room.ack_seat = owner;
                    }
                    ok
                };
                if accepted
                    && !authorization
                        .provider_room
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .guest_ready()
                {
                    if let Some(coord) = &coordinator {
                        let mut c = coord.lock().unwrap_or_else(|e| e.into_inner());
                        c.guest_ready(crate::sync::consensus::ParticipantReadiness::not_ready(
                            "provider content",
                        ));
                        c.update_readiness_consensus(5_000);
                    }
                }
                ServerResponse::ProviderSelectionAckResult { accepted }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::Heartbeat { seq, sender, .. } => {
            match validate_authenticated_sequence(&session, &sender, seq) {
                Ok(()) => {
                    let current = coordinator.as_ref().map(|coord| {
                        let c = coord.lock().unwrap_or_else(|e| e.into_inner());
                        (
                            format!("{:?}", c.room_state).to_ascii_uppercase(),
                            c.readiness_round.clone(),
                        )
                    });
                    let (room_state, readiness_round) = current
                        .map(|(room, round)| (room, Some(round)))
                        .unwrap_or_else(|| ("LOBBY".into(), None));
                    ServerResponse::HeartbeatAck {
                        room_state,
                        shared_control_stamp: shared_controls
                            .as_ref()
                            .map(|flag| flag.load(Ordering::SeqCst)),
                        readiness_round,
                    }
                }
                Err(code) => ServerResponse::AuthReject { code },
            }
        }
        ClientRequest::Ping {
            seq,
            sender,
            sent_mono_us: _,
            probe_id,
            t0_us,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                let receive = monotonic_us();
                ServerResponse::Pong {
                    probe_id,
                    t0_us,
                    host_receive_us: receive,
                    host_send_us: monotonic_us(),
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::ThroughputUpload {
            seq,
            sender,
            sent_mono_us: _,
            bytes,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                let start = Instant::now();
                let mut remaining = bytes;
                while remaining > 0 {
                    match recv.read_chunk(64 * 1024, true).await {
                        Ok(Some(chunk)) => {
                            remaining = remaining.saturating_sub(chunk.bytes.len() as u64);
                        }
                        Ok(None) => break,
                        Err(error) => return Err(QuicError::Read(error.into())),
                    }
                }
                let elapsed = start.elapsed();
                ServerResponse::ThroughputResult {
                    bytes: bytes.saturating_sub(remaining),
                    elapsed_us: elapsed.as_micros(),
                    goodput_bps: goodput_bps(bytes.saturating_sub(remaining), elapsed),
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::ScopedReady {
            seq,
            sender,
            ballot,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Err(code) => ServerResponse::AuthReject { code },
            Ok(()) => {
                let seat = lock_session(&session)
                    .authenticated_peer
                    .as_ref()
                    .filter(|g| g.is_current())
                    .map(|g| g.generation);
                let provider_ready = {
                    let room = authorization
                        .provider_room
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    room.descriptor.selection.is_none() || room.guest_ready()
                };
                let valid = (!ballot.ready || provider_ready)
                    && ballot.room == credentials.room_id
                    && ballot.revision > 0
                    && ballot.source.len() <= 1024
                    && !authorization.manual_website
                    && (!ballot.ready
                        || authorization.direct_video.as_ref().is_none_or(|expected| {
                            ballot
                                .direct
                                .as_ref()
                                .is_some_and(|actual| expected.matches(actual))
                        }));
                let accepted = Arc::new(AtomicBool::new(false));
                if valid {
                    if let (Some(seat), Some(cb)) = (seat, event_callback.as_ref()) {
                        cb(QuicHostEvent::ScopedReady {
                            sender,
                            seat,
                            ballot: ballot.clone(),
                            accepted: accepted.clone(),
                        });
                    }
                }
                let ok = accepted.load(Ordering::Acquire);
                if ok {
                    let mut con = lock_session(&session);
                    if ballot.revision >= con.direct_video_ready_seq {
                        con.direct_video_ready_seq = ballot.revision;
                        con.direct_video_ready = ballot.ready;
                    }
                }
                ServerResponse::ScopedReadyAck {
                    revision: ballot.revision,
                    accepted: ok,
                }
            }
        },
        ClientRequest::ReadyState {
            seq,
            sender,
            ready,
            buffer_ahead_ms,
            direct_video,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                let mut connection = lock_session(&session);
                let current = !authorization.require_scoped_ready
                    && seq > connection.direct_video_ready_seq
                    && connection
                        .authenticated_peer
                        .as_ref()
                        .is_some_and(|g| g.is_current());
                let matches_direct = authorization.direct_video.as_ref().is_none_or(|expected| {
                    direct_video
                        .as_ref()
                        .is_some_and(|actual| expected.matches(actual))
                });
                if current {
                    connection.direct_video_ready_seq = seq;
                    connection.direct_video_ready = ready && matches_direct;
                }
                let ready =
                    current && ready && !authorization.manual_website && matches_direct && {
                        let room = authorization
                            .provider_room
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        room.descriptor.selection.is_none() || room.guest_ready()
                    };
                // Readiness consensus ONLY: pressing Ready must never by-pass
                // the distributed play protocol (PLAY_PREPARE → PLAY_READY →
                // PLAY_COMMIT). The coordinator records guest readiness and —
                // once BOTH participants are ready — enters READY_CHECK so
                // both sides can see the consensus. PLAYING only ever arrives
                // via a committed play operation.
                if let Some(coord) = coordinator.as_ref().filter(|_| current) {
                    if let Ok(mut guard) = coord.lock() {
                        if ready {
                            guard.guest_ready(crate::sync::consensus::ParticipantReadiness::ready(
                                buffer_ahead_ms,
                            ));
                        } else {
                            guard.guest_ready(
                                crate::sync::consensus::ParticipantReadiness::not_ready("guest"),
                            );
                        }
                        guard.update_readiness_consensus(5_000);
                    }
                }
                if let Some(cb) = event_callback.as_ref().filter(|_| current) {
                    cb(QuicHostEvent::GuestReadyState {
                        broadcaster_device_id: sender,
                        coordinator_play_state: coordinator
                            .as_ref()
                            .and_then(|c| c.lock().ok())
                            .map(|c| format!("{:?}", c.room_state))
                            .unwrap_or_default(),
                        coordinator_ready: ready,
                        coordinator_buffer_ahead_ms: buffer_ahead_ms,
                    });
                }
                drop(connection);
                ServerResponse::ReadyAck { ready }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::PlayReady {
            seq,
            sender,
            operation_id,
            ready,
            position_ms,
            buffer_ahead_ms,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                let ready = ready && direct_connection_ready(&authorization, &session) && {
                    let room = authorization
                        .provider_room
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    room.descriptor.selection.is_none() || room.guest_ready()
                };
                if let Some(ref cb) = event_callback {
                    cb(QuicHostEvent::GuestPlayReady {
                        broadcaster_device_id: sender,
                        operation_id: operation_id.clone(),
                        ready,
                        position_ms,
                        buffer_ahead_ms,
                    });
                }
                ServerResponse::PlayReadyAck {
                    operation_id,
                    accepted: true,
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::PauseReady {
            seq,
            sender,
            operation_id,
            ready,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                if let Some(ref cb) = event_callback {
                    cb(QuicHostEvent::GuestPauseReady {
                        broadcaster_device_id: sender,
                        operation_id: operation_id.clone(),
                        ready,
                    });
                }
                ServerResponse::PauseReadyAck {
                    operation_id,
                    accepted: true,
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::SeekReady {
            seq,
            sender,
            operation_id,
            ready,
            buffer_ahead_ms,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                let ready = ready && direct_connection_ready(&authorization, &session) && {
                    let room = authorization
                        .provider_room
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    room.descriptor.selection.is_none() || room.guest_ready()
                };
                if let Some(ref cb) = event_callback {
                    cb(QuicHostEvent::GuestSeekReady {
                        broadcaster_device_id: sender,
                        operation_id: operation_id.clone(),
                        ready,
                        buffer_ahead_ms,
                    });
                }
                ServerResponse::SeekReadyAck {
                    operation_id,
                    accepted: true,
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::ClockResult {
            seq,
            sender,
            offset_to_host_us,
            rtt_us,
            sample_count,
            quality,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                let seat = {
                    let mut session = lock_session(&session);
                    session.guest_clock_offset_to_host_us = offset_to_host_us;
                    session.guest_clock_rtt_p95_us = rtt_us;
                    session.guest_clock_sample_count = sample_count;
                    session.guest_clock_quality = quality.clone();
                    session
                        .authenticated_peer
                        .as_ref()
                        .map(|peer| peer.generation)
                };
                let applied = Arc::new(AtomicBool::new(false));
                if let Some(ref cb) = event_callback {
                    cb(QuicHostEvent::ClockResultReceived {
                        broadcaster_device_id: sender,
                        seat,
                        offset_to_host_us,
                        rtt_p95_us: rtt_us,
                        sample_count,
                        quality,
                        applied: applied.clone(),
                    });
                }
                // An existing receipt now confirms the actual current-seat
                // effect in scoped rooms, not just transport admission.
                ServerResponse::ClockResultAck {
                    accepted: if authorization.require_scoped_ready {
                        applied.load(Ordering::Acquire)
                    } else {
                        sample_count >= 4
                    },
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::BufferStatus {
            seq,
            sender,
            position_ms,
            buffer_ahead_ms,
            stalled,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) if authorization.manual_website => ServerResponse::BufferAck { accepted: false },
            Ok(()) => {
                let mut live = lock_session(&session);
                if seq <= live.last_buffer_report_seq
                    || !live
                        .authenticated_peer
                        .as_ref()
                        .is_some_and(AuthenticatedPeerGuard::is_current)
                {
                    ServerResponse::BufferAck { accepted: false }
                } else {
                    live.last_buffer_report_seq = seq;
                    if stalled {
                        broadcast_guest_event(
                            &event_tx,
                            seq,
                            &sender,
                            &credentials.room_id,
                            ServerEvent::BufferLow {
                                position_ms,
                                buffer_ahead_ms,
                            },
                        );
                    } else {
                        broadcast_guest_event(
                            &event_tx,
                            seq,
                            &sender,
                            &credentials.room_id,
                            ServerEvent::BufferRecovered { buffer_ahead_ms },
                        );
                    }
                    ServerResponse::BufferAck { accepted: true }
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::RenditionReply {
            seq,
            sender,
            switch_id,
            ready,
            reason,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                // The host's room coordinator decides whether this reply
                // settles the switch; the socket only carries the answer.
                if let Some(ref cb) = event_callback {
                    cb(QuicHostEvent::GuestRenditionReply {
                        device_id: sender.clone(),
                        switch_id: switch_id.clone(),
                        ready,
                        reason: reason.clone(),
                    });
                }
                ServerResponse::RenditionAck {
                    switch_id,
                    recorded: true,
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::RenditionCommitAck {
            seq,
            sender,
            switch_id,
            media_id,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                if let Some(ref cb) = event_callback {
                    cb(QuicHostEvent::GuestRenditionCommitAck {
                        device_id: sender.clone(),
                        switch_id: switch_id.clone(),
                        media_id: media_id.clone(),
                    });
                }
                ServerResponse::RenditionAck {
                    switch_id,
                    recorded: true,
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::ChatMessage {
            seq,
            sender,
            message_id,
            body,
            created_host_time_us,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                // MP-14: a guest's message is held to the same rules as one
                // the host generates. Without this the host relayed an
                // arbitrary body — up to the 256 KiB frame limit — to every
                // room subscriber, while a locally generated message was
                // capped at `MAX_CHAT_BODY_BYTES`.
                if let Err(error) = validate_received_chat_message(&message_id, &body) {
                    ServerResponse::ChatRejected {
                        message_id,
                        code: error.to_string(),
                    }
                } else {
                    use crate::chat::ChatAdmittance;
                    // Stable message IDs outlive a connection and its sequence number.
                    let mut recent = authorization
                        .recent_guest_chat
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    match recent.classify(&message_id, &sender, &body) {
                        ChatAdmittance::Conflict => ServerResponse::ChatRejected {
                            message_id,
                            code: "MP-CHAT-008".to_owned(),
                        },
                        ChatAdmittance::Duplicate => ServerResponse::ChatAccepted { message_id },
                        ChatAdmittance::New => {
                            let relayed = try_broadcast_guest_event(
                                &event_tx,
                                seq,
                                &sender,
                                &credentials.room_id,
                                ServerEvent::ChatMessage {
                                    message_id: message_id.clone(),
                                    sender: guest_display_name(&session),
                                    body: body.clone(),
                                    created_host_time_us,
                                },
                            );
                            if relayed {
                                recent.remember(message_id.clone(), sender, body);
                                ServerResponse::ChatAccepted { message_id }
                            } else {
                                ServerResponse::ChatRejected {
                                    message_id,
                                    code: "MP-CHAT-010".to_owned(),
                                }
                            }
                        }
                    }
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::WatchlistSync {
            seq,
            sender,
            entries,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                // Bound DB admission work independently of media and call
                // callbacks. No raw proposal is fanned out to other guests.
                // Old unscoped test servers cannot claim a durable merge.
                let applied = Arc::new(AtomicBool::new(false));
                let mut callback_finished = false;
                if authorization.require_scoped_ready {
                    if let (Some(cb), Ok(slot)) = (
                        event_callback.clone(),
                        authorization.watchlist_slots.clone().try_acquire_owned(),
                    ) {
                        let acknowledged = applied.clone();
                        let task = tokio::task::spawn_blocking(move || {
                            let _slot = slot;
                            cb(QuicHostEvent::GuestWatchlist {
                                entries,
                                applied: acknowledged,
                            });
                        });
                        // A timed-out task can still own a committed local row;
                        // report not confirmed, never claim a refusal undid it.
                        let complete = tokio::time::timeout(Duration::from_secs(8), task).await;
                        callback_finished = matches!(complete, Ok(Ok(())));
                    }
                }
                let committed = callback_finished && applied.load(Ordering::Acquire);
                ServerResponse::WatchlistAck {
                    accepted: committed,
                    committed,
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::SocialSync {
            seq,
            sender,
            snapshot,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                // M12: relay the guest's social frame to the room; the host's
                // event loop merges it deterministically and rebroadcasts the
                // converged state. Invalid records are dropped by the merge
                // validator on the host, never trusted here.
                broadcast_guest_event(
                    &event_tx,
                    seq,
                    &sender,
                    &credentials.room_id,
                    ServerEvent::SocialSync {
                        snapshot: snapshot.fitted(crate::social::MAX_SOCIAL_FRAME_BYTES),
                    },
                );
                ServerResponse::SocialAck { accepted: true }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::Reaction {
            seq,
            sender,
            reaction_id,
            reaction,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                // MP-14: the value check the local send path already applies.
                // Rate limiting alone let any string through as a "reaction".
                if let Err(error) = validate_received_reaction(&reaction_id, &reaction) {
                    ServerResponse::ReactionRejected {
                        reaction_id,
                        code: error.to_string(),
                    }
                } else {
                    use crate::chat::ChatAdmittance;
                    let mut admission = authorization
                        .recent_reactions
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    match admission.0.classify(&reaction_id, &sender, &reaction) {
                        ChatAdmittance::Conflict => ServerResponse::ReactionRejected {
                            reaction_id,
                            code: "MP-CHAT-008".into(),
                        },
                        ChatAdmittance::Duplicate => {
                            ServerResponse::ReactionAccepted { reaction_id }
                        }
                        ChatAdmittance::New => {
                            if let Err(error) = admission.1.accept(&sender, monotonic_us()) {
                                ServerResponse::ReactionRejected {
                                    reaction_id,
                                    code: error.to_string(),
                                }
                            } else if try_broadcast_guest_event(
                                &event_tx,
                                seq,
                                &sender,
                                &credentials.room_id,
                                ServerEvent::Reaction {
                                    reaction_id: reaction_id.clone(),
                                    sender: guest_display_name(&session),
                                    reaction: reaction.clone(),
                                },
                            ) {
                                admission.0.remember(reaction_id.clone(), sender, reaction);
                                ServerResponse::ReactionAccepted { reaction_id }
                            } else {
                                ServerResponse::ReactionRejected {
                                    reaction_id,
                                    code: "MP-CHAT-010".into(),
                                }
                            }
                        }
                    }
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::ControlRequest {
            seq,
            sender,
            request_id,
            action,
            parameters,
            shared_control_stamp,
            control_source,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                let considered = Arc::new(AtomicBool::new(false));
                if let (Some(stamp), Some(source)) = (
                    shared_control_stamp.filter(|stamp| {
                        stamp & 1 == 1
                            && direct_connection_ready(&authorization, &session)
                            && shared_controls
                                .as_ref()
                                .is_some_and(|flag| flag.load(Ordering::SeqCst) == *stamp)
                    }),
                    control_source.filter(|source| !source.is_empty() && source.len() <= 4096),
                ) {
                    // The AppRuntime independently rechecks this *same* grant
                    // under its room lock before beginning a canonical effect.
                    if let Some(ref cb) = event_callback {
                        cb(QuicHostEvent::GuestControlRequest {
                            broadcaster_device_id: sender,
                            request_id: request_id.clone(),
                            action,
                            parameters,
                            shared_control_stamp: stamp,
                            control_source: source,
                            considered: considered.clone(),
                        });
                    }
                }
                if considered.load(Ordering::Acquire) {
                    ServerResponse::ControlResponse {
                        request_id,
                        granted: true,
                        reason: None,
                    }
                } else {
                    // The denial must ALSO reach the guest as an event: the
                    // in-band response alone is invisible to the guest
                    // AppRuntime (its control requests are fire-and-forget).
                    // The seq comes from the coordinator's monotonic counter
                    // so the guest's stale/duplicate guard stays consistent.
                    let seq = coordinator
                        .as_ref()
                        .and_then(|c| c.lock().ok())
                        .map(|mut guard| {
                            guard.coordinator_event_seq =
                                guard.coordinator_event_seq.wrapping_add(1);
                            guard.coordinator_event_seq
                        })
                        .unwrap_or(1);
                    if let Some(ref tx) = event_tx {
                        let envelope = EventEnvelope {
                            v_major: ENVELOPE_V_MAJOR,
                            v_minor: ENVELOPE_V_MINOR,
                            room_id: credentials.room_id.clone(),
                            seq,
                            sender: authorization.host_device_id.clone(),
                            sent_mono_us: monotonic_us(),
                            event: ServerEvent::ControlDeny {
                                request_id: request_id.clone(),
                                reason: "host_only_controls".to_string(),
                            },
                        };
                        let _ = tx.send(envelope);
                    }
                    ServerResponse::ControlResponse {
                        request_id,
                        granted: false,
                        reason: Some("host_only_controls".to_string()),
                    }
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        ClientRequest::CallSignal {
            seq,
            sender,
            signal_type,
            data,
            to_device_id,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                // M13: a guest that did not name a target is addressing the
                // host, which is what a two-person call always meant. An
                // unaddressed relay would broadcast a guest's answer into every
                // other guest in a group.
                let to_device_id =
                    to_device_id.or_else(|| Some(authorization.host_device_id.clone()));
                broadcast_guest_event(
                    &event_tx,
                    seq,
                    &sender,
                    &credentials.room_id,
                    ServerEvent::CallSignal {
                        signal_type,
                        data,
                        to_device_id,
                    },
                );
                ServerResponse::ReadyAck { ready: true }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        // (§56): the guest's schedule acknowledgement is relayed
        // to the host AppRuntime and echoed to both rooms as a broadcast so
        // each side can persist + register reminders exactly once.
        ClientRequest::ScheduleAccept {
            seq,
            sender,
            schedule_id,
            accepted,
            revision,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Err(code) => ServerResponse::AuthReject { code },
            Ok(()) => {
                let applied = Arc::new(AtomicBool::new(false));
                let mut callback_finished = false;
                if schedule_id.len() <= 128 {
                    if let Some(ref cb) = event_callback {
                        let applied_to_task = applied.clone();
                        let cb = cb.clone();
                        let id = schedule_id.clone();
                        // Same independent bounded admission lane as other
                        // durable social requests; room events never await DB.
                        if let Ok(slot) = authorization.watchlist_slots.clone().try_acquire_owned()
                        {
                            let task = tokio::task::spawn_blocking(move || {
                                let _slot = slot;
                                cb(QuicHostEvent::GuestScheduleAccept {
                                    broadcaster_device_id: sender,
                                    schedule_id: id,
                                    accepted,
                                    revision,
                                    applied: applied_to_task,
                                });
                            });
                            // The exact ACK is only read after completion.
                            callback_finished = matches!(
                                tokio::time::timeout(Duration::from_secs(8), task).await,
                                Ok(Ok(()))
                            );
                        }
                    }
                }
                if callback_finished && applied.load(Ordering::Acquire) {
                    ServerResponse::ScheduleAcceptAck {
                        schedule_id,
                        accepted,
                        revision,
                    }
                } else {
                    ServerResponse::AuthReject {
                        code: "MP-SCHEDULE-005".into(),
                    }
                }
            }
        },
        // M3: Guest requests the media manifest for Local Perfect transfer.
        ClientRequest::ManifestRequest {
            seq,
            sender,
            media_id: requested,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                match resolve_served_media(&_local_media, &_rendition_media, requested.as_deref()) {
                    Ok(media_path) => {
                        match bound_served_manifest(&session, media_path, requested.as_deref())
                            .await
                        {
                            Ok(source) => ServerResponse::ManifestResponse {
                                manifest: source.manifest,
                            },
                            Err(e) => ServerResponse::MediaError {
                                code: "MP-MEDIA-001".to_string(),
                                message: format!("manifest build failed: {e}"),
                                operation_id: None,
                            },
                        }
                    }
                    Err((code, message)) => ServerResponse::MediaError {
                        code: code.to_string(),
                        message: message.to_string(),
                        operation_id: None,
                    },
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
        // M3: Guest requests a specific chunk. The chunk is read from the
        // local file and transported on this dedicated stream using the
        // binary chunk-stream format (PROTOCOL_SPEC §45). Control JSON never
        // carries media payloads — the raw chunk bytes travel on the stream
        // after the small authenticated JSON request.
        ClientRequest::ChunkRequest {
            seq,
            sender,
            media_id,
            chunk_index,
        } => match validate_authenticated_sequence(&session, &sender, seq) {
            Ok(()) => {
                let index = u32::try_from(chunk_index).ok();
                let served =
                    resolve_served_media(&_local_media, &_rendition_media, Some(media_id.as_str()))
                        .ok();
                if let (Some(media_path), Some(index)) = (served, index) {
                    let packet =
                        match bound_served_manifest(&session, media_path, Some(&media_id)).await {
                            Ok(source) => read_bound_chunk(
                                std::path::Path::new(&source.path),
                                chunk_index,
                                Some(&source),
                            ),
                            Err(e) => Err(e),
                        };
                    match packet {
                        Ok((hash, payload)) => {
                            let packet = crate::media::transfer::ChunkPacket {
                                media_id: media_id.clone(),
                                chunk_index: index,
                                hash,
                                payload,
                            };
                            match crate::media::transfer::encode_chunk_stream(&packet) {
                                Ok(bytes) => {
                                    // M19B: a served chunk is a real host→guest
                                    // transfer, so time it and report what the
                                    // link actually delivered.
                                    let sent_before = connection.stats().udp_tx.bytes;
                                    let started = Instant::now();
                                    send.write_all(&bytes).await.map_err(QuicError::Write)?;
                                    send.finish().map_err(|_| QuicError::ClosedStream)?;
                                    let elapsed = started.elapsed();
                                    let sent = connection
                                        .stats()
                                        .udp_tx
                                        .bytes
                                        .saturating_sub(sent_before)
                                        .max(bytes.len() as u64);
                                    if let (Some(callback), Some(bits_per_second)) =
                                        (&event_callback, uplink_sample_bps(sent, elapsed))
                                    {
                                        callback(QuicHostEvent::UplinkSample {
                                            device_id: sender.clone(),
                                            bits_per_second,
                                            sample_bytes: sent,
                                        });
                                    }
                                    return Ok(());
                                }
                                Err(_) => ServerResponse::MediaError {
                                    code: "MP-MEDIA-002".to_string(),
                                    message: "chunk stream encode failed".to_string(),
                                    operation_id: None,
                                },
                            }
                        }
                        Err(e) => ServerResponse::MediaError {
                            code: "MP-MEDIA-002".to_string(),
                            message: format!("chunk read failed: {e}"),
                            operation_id: None,
                        },
                    }
                } else {
                    ServerResponse::ChunkUnavailable {
                        media_id,
                        chunk_index,
                    }
                }
            }
            Err(code) => ServerResponse::AuthReject { code },
        },
    };

    write_response(&mut send, &response).await?;
    send.finish().map_err(|_| QuicError::ClosedStream)?;
    Ok(())
}

fn validate_provider_sequence(
    session: &Arc<Mutex<ConnectionSession>>,
    sender: &str,
    seq: u64,
) -> Result<(), String> {
    validate_authenticated_sequence(session, sender, seq)?;
    let state = lock_session(session);
    let current = state
        .authenticated_peer
        .as_ref()
        .is_some_and(AuthenticatedPeerGuard::is_current);
    if current {
        Ok(())
    } else {
        Err("PROVIDER_CONNECTION_REPLACED".into())
    }
}

fn validate_authenticated_sequence(
    session: &Arc<Mutex<ConnectionSession>>,
    sender: &str,
    seq: u64,
) -> Result<(), String> {
    let mut session = lock_session(session);
    match session.authenticated_device_id.as_deref() {
        Some(device_id) if device_id == sender => {}
        Some(_) => return Err("SENDER_MISMATCH".to_string()),
        None => return Err("AUTH_REQUIRED".to_string()),
    }

    if !session
        .authenticated_peer
        .as_ref()
        .is_some_and(AuthenticatedPeerGuard::is_current)
    {
        return Err("AUTH_CONNECTION_REPLACED".to_string());
    }

    if !session.sequence_tracker.accept(seq) {
        return Err("INVALID_SEQUENCE".to_string());
    }

    Ok(())
}

fn lock_session(
    session: &Arc<Mutex<ConnectionSession>>,
) -> std::sync::MutexGuard<'_, ConnectionSession> {
    match session.lock() {
        Ok(session) => session,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn direct_connection_ready(
    authorization: &HostAuthorization,
    session: &Arc<Mutex<ConnectionSession>>,
) -> bool {
    !authorization.manual_website
        && (authorization.direct_video.is_none() || lock_session(session).direct_video_ready)
}

fn validate_handshake(
    credentials: &RoomCredentials,
    replay_guard: &AuthReplayGuard,
    hello: HelloPayload,
    auth: AuthRequest,
    host_display_name: String,
    authorization: &HostAuthorization,
) -> ServerResponse {
    if hello.protocol_major != crate::PROTOCOL_MAJOR {
        return ServerResponse::AuthReject {
            code: "PROTOCOL_MISMATCH".to_string(),
        };
    }

    if hello.protocol_minor > crate::PROTOCOL_MINOR {
        return ServerResponse::AuthReject {
            code: "UNSUPPORTED_MINOR_VERSION".to_string(),
        };
    }

    let capabilities = DirectCapabilities {
        mp4: hello.direct_video_version,
        webm: hello.direct_webm_version,
        exact: hello.direct_exact_version,
        hls: hello
            .direct_hls_version
            .filter(|_| hello.platform == "macos"),
        hls_long: hello
            .direct_hls_long_version
            .filter(|_| hello.platform == "macos"),
        hls_master: hello
            .direct_hls_master_version
            .filter(|_| hello.platform == "macos"),
    };
    if let Some(direct) = authorization.direct_video.as_ref() {
        use crate::media::direct::{
            DIRECT_HLS_LONG_VERSION, DIRECT_HLS_MASTER_VERSION, DIRECT_HLS_VERSION,
        };
        if !direct.valid() || !capabilities.supports(direct.version) {
            let code = if matches!(
                direct.version,
                DIRECT_HLS_VERSION | DIRECT_HLS_LONG_VERSION | DIRECT_HLS_MASTER_VERSION
            ) && hello.platform != "macos"
            {
                "DIRECT_HLS_MAC_ONLY"
            } else if matches!(
                direct.version,
                DIRECT_HLS_LONG_VERSION | DIRECT_HLS_MASTER_VERSION
            ) {
                "DIRECT_HLS_UPDATE_REQUIRED"
            } else {
                "DIRECT_VIDEO_UPDATE_REQUIRED"
            };
            return ServerResponse::AuthReject { code: code.into() };
        }
    }
    if !is_uuid_v7(&hello.device_id) {
        return ServerResponse::AuthReject {
            code: "INVALID_DEVICE_ID".to_string(),
        };
    }

    // MP-15: a guest may never present the host's own device id. Host-authored
    // events are recognised by their sender, and the room-binding and
    // sequence checks are skipped for the local participant's id — so a guest
    // that claimed this id would be able to speak with the host's authority
    // and bypass those checks.
    if hello.device_id == authorization.host_device_id {
        return ServerResponse::AuthReject {
            code: "DEVICE_ID_IS_HOST".to_string(),
        };
    }

    if !matches!(hello.platform.as_str(), "windows" | "macos") {
        return ServerResponse::AuthReject {
            code: "UNSUPPORTED_PLATFORM".to_string(),
        };
    }

    if !is_base64url_128bit(&auth.room_id) {
        return ServerResponse::AuthReject {
            code: "INVALID_ROOM_ID".to_string(),
        };
    }

    if !is_base64url_256bit(&auth.join_secret_hash) {
        return ServerResponse::AuthReject {
            code: "INVALID_SECRET_HASH".to_string(),
        };
    }

    if !is_base64url_256bit(&hello.public_key) {
        return ServerResponse::AuthReject {
            code: "INVALID_PUBLIC_KEY".to_string(),
        };
    }

    if auth.room_id != credentials.room_id
        || auth.join_secret_hash != credentials.join_secret_hash()
    {
        return ServerResponse::AuthReject {
            code: "INVALID_SECRET".to_string(),
        };
    }

    // MP-16: the host enforces its *own* invite expiry here, at the
    // authorization boundary. `parse_invite` already refuses an expired invite
    // on the guest side, but that is the joiner checking the joiner's own clock
    // on the joiner's own machine — it constrains an honest client and nothing
    // else. This check sits behind the join-secret comparison so only a peer
    // that already holds the secret can learn that the invite has lapsed.
    if let Some(expires_at_ms) = authorization.invite_expires_at_ms {
        if epoch_ms() >= expires_at_ms {
            return ServerResponse::AuthReject {
                code: "INVITE_EXPIRED".to_string(),
            };
        }
    }

    if verify_auth_request_signature(
        &hello.public_key,
        &auth.device_signature,
        &auth.room_id,
        &auth.join_secret_hash,
        &auth.invite_nonce,
        &hello.device_id,
    )
    .is_err()
    {
        return ServerResponse::AuthReject {
            code: "INVALID_SIGNATURE".to_string(),
        };
    }

    if authorization
        .provider_room
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .descriptor
        .selection
        .is_some()
        && hello.provider_selection_version != Some(SELECTION_VERSION)
    {
        return ServerResponse::AuthReject {
            code: "PROVIDER_SELECTION_VERSION_UNSUPPORTED".into(),
        };
    }

    if !replay_guard.accept_once(&hello.device_id, &auth.invite_nonce) {
        return ServerResponse::AuthReject {
            code: "REPLAYED_AUTH".to_string(),
        };
    }

    // MP-15: bind device id to public key on first sight. Deliberately after
    // the signature check — that is what proves the peer controls the private
    // key for this device id, so the binding cannot be pre-empted with an
    // arbitrary key.
    if !replay_guard.bind_identity(&hello.device_id, &hello.public_key) {
        return ServerResponse::AuthReject {
            code: "IDENTITY_KEY_MISMATCH".to_string(),
        };
    }

    ServerResponse::AuthAccept(AuthAccept {
        session_id: Uuid::now_v7().to_string(),
        room_role: "guest".to_string(),
        host_display_name,
        host_device_id: authorization.host_device_id.clone(),
        provider_room: None,
        direct_video: None,
        manual_website: false,
        shared_control_stamp: None,
        readiness_round: None,
    })
}

fn is_uuid_v7(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|uuid| uuid.get_version_num() == 7)
}

pub fn is_base64url_128bit(value: &str) -> bool {
    URL_SAFE_NO_PAD
        .decode(value)
        .is_ok_and(|bytes| bytes.len() == 16)
}

pub fn is_base64url_256bit(value: &str) -> bool {
    URL_SAFE_NO_PAD
        .decode(value)
        .is_ok_and(|bytes| bytes.len() == 32)
}

async fn write_request(
    send: &mut (impl tokio::io::AsyncWrite + Unpin),
    request: &ClientRequest,
) -> Result<(), QuicError> {
    write_json(send, request).await
}

async fn write_response(
    send: &mut (impl tokio::io::AsyncWrite + Unpin),
    response: &ServerResponse,
) -> Result<(), QuicError> {
    write_json(send, response).await
}

async fn write_json<T: Serialize>(
    send: &mut (impl tokio::io::AsyncWrite + Unpin),
    value: &T,
) -> Result<(), QuicError> {
    use tokio::io::AsyncWriteExt;
    let json = serde_json::to_vec(value)?;
    let len = u32::try_from(json.len()).map_err(|_| QuicError::UnexpectedResponse)?;
    // §5: refuse to serialize a control frame larger than 256 KiB. The
    // local side built it, so this is a programmer error surfaced as
    // MP-PROTO-004 rather than silently sending an oversized frame the
    // peer must reject.
    if json.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(QuicError::MessageTooLarge { len: json.len() });
    }
    send.write_all(&len.to_be_bytes()).await?;
    send.write_all(&json).await?;
    Ok(())
}

async fn read_request(
    recv: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<ClientRequest, QuicError> {
    let bytes = read_json_bytes(recv).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn read_response(
    recv: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<ServerResponse, QuicError> {
    let bytes = read_json_bytes(recv).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn read_json_bytes(
    recv: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<Vec<u8>, QuicError> {
    use tokio::io::AsyncReadExt;
    let mut len = [0_u8; 4];
    recv.read_exact(&mut len)
        .await
        .map_err(|error| QuicError::ReadExact(error.to_string()))?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_CONTROL_FRAME_BYTES {
        return Err(QuicError::MessageTooLarge { len });
    }
    let mut bytes = vec![0; len];
    recv.read_exact(&mut bytes)
        .await
        .map_err(|error| QuicError::ReadExact(error.to_string()))?;
    Ok(bytes)
}

async fn write_event_envelope(
    send: &mut (impl tokio::io::AsyncWrite + Unpin),
    envelope: &EventEnvelope,
) -> Result<(), QuicError> {
    write_json(send, envelope).await
}

/// Read and validate a host event envelope (§10): the transport framing
/// limit is enforced by [`read_json_bytes`]; this adds the envelope-level
/// checks — protocol version (§6) and room binding (§10) — so malformed
/// peer input is rejected before it can be applied to runtime state
/// (§67: malformed input must never crash or corrupt the app).
async fn read_event_envelope(
    recv: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<EventEnvelope, QuicError> {
    let bytes = read_json_bytes(recv).await?;
    let envelope: EventEnvelope = serde_json::from_slice(&bytes)?;
    validate_event_envelope(&envelope)?;
    Ok(envelope)
}

/// Envelope validation shared by the QUIC receive path and tests.
/// The room_id must be present: event envelopes only travel after
/// authentication, and §10 allows an empty room_id only during the
/// initial HELLO — which is a ClientRequest, never an EventEnvelope.
fn validate_event_envelope(envelope: &EventEnvelope) -> Result<(), QuicError> {
    if envelope.v_major != ENVELOPE_V_MAJOR {
        return Err(QuicError::EnvelopeVersion {
            detail: format!("expected {ENVELOPE_V_MAJOR}, got {}", envelope.v_major),
        });
    }
    if envelope.v_minor > ENVELOPE_V_MINOR {
        return Err(QuicError::EnvelopeVersion {
            detail: format!("expected <= {ENVELOPE_V_MINOR}, got {}", envelope.v_minor),
        });
    }
    if envelope.room_id.trim().is_empty() {
        return Err(QuicError::EnvelopeRoom {
            detail: "room_id missing (only legal before authentication)".to_string(),
        });
    }
    Ok(())
}

static MONO_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Monotonic microseconds since the first call in this process.
/// Used for protocol timestamps and scheduling; never wall-clock.
pub fn monotonic_us() -> u64 {
    MONO_START.get_or_init(std::time::Instant::now);
    mono_start().elapsed().as_micros() as u64
}

fn mono_start() -> std::time::Instant {
    *MONO_START.get_or_init(std::time::Instant::now)
}

/// Longest lead over "now" a peer-supplied deadline may claim.
///
/// A commit is "start at this moment": the host computes it as
/// `now + play_lead_us()`, which is clamped to 3 s. A much larger value is a
/// broken or hostile peer, and honouring it used to park the guest's delayed
/// commit task forever — while `commit_scheduled_for` stayed set, which is
/// itself the condition that makes provider rooms refuse every later commit.
pub const MAX_HOST_DEADLINE_AHEAD_US: u64 = 30_000_000;

/// Convert a HOST-monotonic microsecond deadline into this process's
/// [`std::time::Instant`], applying the guest↔host clock offset.
///
/// Hosts call with `offset_to_host_us = 0`. Guests pass their calibrated
/// `offset_to_host_us` (host time = guest time + offset).
pub fn instant_for_host_mono(host_mono_us: u64, offset_to_host_us: i64) -> std::time::Instant {
    // `as i64` wrapped any value above i64::MAX to a negative number, i.e. a
    // nonsense deadline silently became "the past". Saturate instead, then
    // clamp the result to a sane lead.
    let host_mono_us = i64::try_from(host_mono_us).unwrap_or(i64::MAX);
    let guest_mono_us = host_mono_us.saturating_sub(offset_to_host_us).max(0) as u64;
    // A clock estimate that went badly wrong, or a peer that simply sent
    // nonsense, must not be able to schedule a commit decades out.
    let bounded_us = guest_mono_us.min(monotonic_us().saturating_add(MAX_HOST_DEADLINE_AHEAD_US));
    mono_start() + std::time::Duration::from_micros(bounded_us)
}

/// M3: Read a single chunk from the host's local media file.
/// Returns (blake3_hash, raw_bytes).
#[cfg(test)]
fn read_chunk_from_file(
    path: &std::path::Path,
    chunk_index: u64,
) -> std::io::Result<(String, Vec<u8>)> {
    read_bound_chunk(path, chunk_index, None)
}
fn read_bound_chunk(
    path: &std::path::Path,
    chunk_index: u64,
    expected: Option<&ServedManifest>,
) -> Result<(String, Vec<u8>), std::io::Error> {
    served_chunk::read_bound_chunk(
        path,
        chunk_index,
        expected.map(|source| (&source.stamp, source.chunk_hashes.as_slice())),
    )
}

fn goodput_bps(bytes: u64, elapsed: Duration) -> u64 {
    let elapsed_us = elapsed.as_micros().max(1) as u64;
    bytes.saturating_mul(8).saturating_mul(1_000_000) / elapsed_us
}

#[cfg(test)]
mod tests {
    use std::{
        net::{IpAddr, Ipv4Addr, SocketAddr},
        sync::{atomic::AtomicU64, Arc, Mutex},
    };

    use super::{
        certificate_fingerprint, ensure_crypto_provider, event_for_guest,
        installed_signature_algorithms, loopback_bind_addr, monotonic_us, tailscale_bind_addr,
        validate_authenticated_sequence, validate_quic_bind_addr, AuthReplayGuard, AuthRequest,
        AuthenticatedPeers, ClientRequest, ConnectionSession, EventEnvelope, FingerprintVerifier,
        HelloPayload, QuicClient, QuicError, QuicHostEvent, QuicServer, RoomCredentials,
        ServerEvent, ServerResponse, ENVELOPE_V_MAJOR, ENVELOPE_V_MINOR, MAX_AUTH_NONCES,
        MAX_BOUND_IDENTITIES,
    };
    use crate::identity::DeviceIdentity;
    use crate::protocol::MAX_CONTROL_MESSAGE_BYTES;
    use rustls::pki_types::CertificateDer;
    use tokio::io::AsyncWriteExt;

    /// The host's device id. Movie Party is two devices — one host, one guest —
    /// so the test fixture keeps them distinct. They were the same value before
    /// MP-15, which is precisely the impersonation the host now refuses.
    const TEST_DEVICE_ID: &str = "0198c3d0-7c55-7f82-9af2-36c9946b2974";
    /// The guest's device id. Distinct from [`TEST_DEVICE_ID`] on purpose.
    const TEST_GUEST_DEVICE_ID: &str = "0198c3d0-7c55-7f82-9af2-36c9946b2975";

    fn test_identity() -> DeviceIdentity {
        DeviceIdentity::from_seed_for_tests(TEST_GUEST_DEVICE_ID, [9; 32])
    }

    /// An identity that deliberately claims the *host's* device id (MP-15).
    fn host_impersonating_identity() -> DeviceIdentity {
        DeviceIdentity::from_seed_for_tests(TEST_DEVICE_ID, [11; 32])
    }

    #[test]
    fn generated_room_credentials_match_protocol_shapes() {
        let first = RoomCredentials::generate();
        let second = RoomCredentials::generate();

        assert!(super::is_base64url_128bit(&first.room_id));
        assert!(super::is_base64url_256bit(&first.join_secret));
        assert_ne!(first.room_id, second.room_id);
        assert_ne!(first.join_secret, second.join_secret);
    }

    #[test]
    fn quic_bind_addresses_are_limited_to_loopback_or_tailscale() {
        assert!(validate_quic_bind_addr(loopback_bind_addr()).is_ok());
        assert_eq!(
            tailscale_bind_addr(Ipv4Addr::new(100, 64, 0, 10)).expect("tailscale bind"),
            SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(100, 64, 0, 10)),
                crate::network::tailscale::DEFAULT_TAILSCALE_PORT,
            )
        );
        assert!(matches!(
            validate_quic_bind_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)),
            Err(QuicError::InvalidBindAddress)
        ));
        assert!(matches!(
            validate_quic_bind_addr(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20)),
                0
            )),
            Err(QuicError::InvalidBindAddress)
        ));
    }

    #[tokio::test]
    async fn authenticates_heartbeat_and_measures_rtt() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let (client, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await
        .expect("client");

        client.heartbeat().await.expect("heartbeat");
        let rtt = client.rtt_probe().await.expect("rtt");
        assert!(rtt.rtt_us > 0);
        client.wait_idle().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn rejects_wrong_join_secret() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let mut wrong = credentials;
        wrong.join_secret = "wrong".to_string();
        let result = QuicClient::connect(
            addr,
            fingerprint,
            wrong,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await;

        assert!(result.is_err());
        server_task.abort();
    }

    #[tokio::test]
    async fn rejects_malformed_room_id() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));
        let identity = test_identity();
        let endpoint = super::make_client_endpoint(fingerprint).expect("endpoint");
        let connection = endpoint
            .connect(addr, "localhost")
            .expect("connect")
            .await
            .expect("connected");
        let client = QuicClient {
            endpoint,
            connection,
            credentials: credentials.clone(),
            identity: identity.clone(),
            next_seq: Arc::new(AtomicU64::new(1)),
        };
        let hello = HelloPayload::local("Test Guest".to_string(), &identity);
        let malformed_room_id = "not-base64url-room-id".to_string();
        let join_secret_hash = credentials.join_secret_hash();
        let invite_nonce = "nonce".to_string();
        let auth = AuthRequest {
            room_id: malformed_room_id.clone(),
            join_secret_hash: join_secret_hash.clone(),
            invite_nonce: invite_nonce.clone(),
            device_signature: identity.sign_auth_request(
                &malformed_room_id,
                &join_secret_hash,
                &invite_nonce,
            ),
        };

        let response = client
            .send_request(ClientRequest::HelloAuth {
                hello: Box::new(hello),
                auth: Box::new(auth),
            })
            .await
            .expect("auth response");

        assert_eq!(
            response,
            ServerResponse::AuthReject {
                code: "INVALID_ROOM_ID".to_string()
            }
        );
        client.wait_idle().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn rejects_malformed_join_secret_hash() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));
        let identity = test_identity();
        let endpoint = super::make_client_endpoint(fingerprint).expect("endpoint");
        let connection = endpoint
            .connect(addr, "localhost")
            .expect("connect")
            .await
            .expect("connected");
        let client = QuicClient {
            endpoint,
            connection,
            credentials: credentials.clone(),
            identity: identity.clone(),
            next_seq: Arc::new(AtomicU64::new(1)),
        };
        let hello = HelloPayload::local("Test Guest".to_string(), &identity);
        let malformed_hash = "short".to_string();
        let invite_nonce = "nonce".to_string();
        let auth = AuthRequest {
            room_id: credentials.room_id.clone(),
            join_secret_hash: malformed_hash.clone(),
            invite_nonce: invite_nonce.clone(),
            device_signature: identity.sign_auth_request(
                &credentials.room_id,
                &malformed_hash,
                &invite_nonce,
            ),
        };

        let response = client
            .send_request(ClientRequest::HelloAuth {
                hello: Box::new(hello),
                auth: Box::new(auth),
            })
            .await
            .expect("auth response");

        assert_eq!(
            response,
            ServerResponse::AuthReject {
                code: "INVALID_SECRET_HASH".to_string()
            }
        );
        client.wait_idle().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn rejects_malformed_public_key() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));
        let identity = test_identity();
        let endpoint = super::make_client_endpoint(fingerprint).expect("endpoint");
        let connection = endpoint
            .connect(addr, "localhost")
            .expect("connect")
            .await
            .expect("connected");
        let client = QuicClient {
            endpoint,
            connection,
            credentials: credentials.clone(),
            identity: identity.clone(),
            next_seq: Arc::new(AtomicU64::new(1)),
        };
        let mut hello = HelloPayload::local("Test Guest".to_string(), &identity);
        hello.public_key = "short".to_string();
        let join_secret_hash = credentials.join_secret_hash();
        let invite_nonce = "nonce".to_string();
        let auth = AuthRequest {
            room_id: credentials.room_id.clone(),
            join_secret_hash: join_secret_hash.clone(),
            invite_nonce: invite_nonce.clone(),
            device_signature: identity.sign_auth_request(
                &credentials.room_id,
                &join_secret_hash,
                &invite_nonce,
            ),
        };

        let response = client
            .send_request(ClientRequest::HelloAuth {
                hello: Box::new(hello),
                auth: Box::new(auth),
            })
            .await
            .expect("auth response");

        assert_eq!(
            response,
            ServerResponse::AuthReject {
                code: "INVALID_PUBLIC_KEY".to_string()
            }
        );
        client.wait_idle().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn rejects_tampered_device_signature() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));
        let identity = test_identity();
        let endpoint = super::make_client_endpoint(fingerprint).expect("endpoint");
        let connection = endpoint
            .connect(addr, "localhost")
            .expect("connect")
            .await
            .expect("connected");
        let client = QuicClient {
            endpoint,
            connection,
            credentials: credentials.clone(),
            identity: identity.clone(),
            next_seq: Arc::new(AtomicU64::new(1)),
        };
        let hello = HelloPayload::local("Test Guest".to_string(), &identity);
        let join_secret_hash = credentials.join_secret_hash();
        let auth = AuthRequest {
            room_id: credentials.room_id.clone(),
            join_secret_hash: join_secret_hash.clone(),
            invite_nonce: "nonce".to_string(),
            device_signature: identity.sign_auth_request(
                &credentials.room_id,
                &join_secret_hash,
                "different-nonce",
            ),
        };

        let response = client
            .send_request(ClientRequest::HelloAuth {
                hello: Box::new(hello),
                auth: Box::new(auth),
            })
            .await
            .expect("auth response");

        assert_eq!(
            response,
            ServerResponse::AuthReject {
                code: "INVALID_SIGNATURE".to_string()
            }
        );
        client.wait_idle().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn rejects_unsupported_hello_platform() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));
        let identity = test_identity();
        let endpoint = super::make_client_endpoint(fingerprint).expect("endpoint");
        let connection = endpoint
            .connect(addr, "localhost")
            .expect("connect")
            .await
            .expect("connected");
        let client = QuicClient {
            endpoint,
            connection,
            credentials: credentials.clone(),
            identity: identity.clone(),
            next_seq: Arc::new(AtomicU64::new(1)),
        };
        let mut hello = HelloPayload::local("Test Guest".to_string(), &identity);
        hello.platform = "linux".to_string();
        let join_secret_hash = credentials.join_secret_hash();
        let invite_nonce = "nonce".to_string();
        let auth = AuthRequest {
            room_id: credentials.room_id.clone(),
            join_secret_hash: join_secret_hash.clone(),
            invite_nonce: invite_nonce.clone(),
            device_signature: identity.sign_auth_request(
                &credentials.room_id,
                &join_secret_hash,
                &invite_nonce,
            ),
        };

        let response = client
            .send_request(ClientRequest::HelloAuth {
                hello: Box::new(hello),
                auth: Box::new(auth),
            })
            .await
            .expect("auth response");

        assert_eq!(
            response,
            ServerResponse::AuthReject {
                code: "UNSUPPORTED_PLATFORM".to_string()
            }
        );
        client.wait_idle().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn rejects_future_hello_minor_version() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));
        let identity = test_identity();
        let endpoint = super::make_client_endpoint(fingerprint).expect("endpoint");
        let connection = endpoint
            .connect(addr, "localhost")
            .expect("connect")
            .await
            .expect("connected");
        let client = QuicClient {
            endpoint,
            connection,
            credentials: credentials.clone(),
            identity: identity.clone(),
            next_seq: Arc::new(AtomicU64::new(1)),
        };
        let mut hello = HelloPayload::local("Test Guest".to_string(), &identity);
        hello.protocol_minor = crate::PROTOCOL_MINOR + 1;
        let join_secret_hash = credentials.join_secret_hash();
        let invite_nonce = "nonce".to_string();
        let auth = AuthRequest {
            room_id: credentials.room_id.clone(),
            join_secret_hash: join_secret_hash.clone(),
            invite_nonce: invite_nonce.clone(),
            device_signature: identity.sign_auth_request(
                &credentials.room_id,
                &join_secret_hash,
                &invite_nonce,
            ),
        };

        let response = client
            .send_request(ClientRequest::HelloAuth {
                hello: Box::new(hello),
                auth: Box::new(auth),
            })
            .await
            .expect("auth response");

        assert_eq!(
            response,
            ServerResponse::AuthReject {
                code: "UNSUPPORTED_MINOR_VERSION".to_string()
            }
        );
        client.wait_idle().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn rejects_non_uuid_v7_device_id() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));
        let identity = DeviceIdentity::from_seed_for_tests("not-a-uuid", [9; 32]);
        let endpoint = super::make_client_endpoint(fingerprint).expect("endpoint");
        let connection = endpoint
            .connect(addr, "localhost")
            .expect("connect")
            .await
            .expect("connected");
        let client = QuicClient {
            endpoint,
            connection,
            credentials: credentials.clone(),
            identity: identity.clone(),
            next_seq: Arc::new(AtomicU64::new(1)),
        };
        let hello = HelloPayload::local("Test Guest".to_string(), &identity);
        let join_secret_hash = credentials.join_secret_hash();
        let invite_nonce = "nonce".to_string();
        let auth = AuthRequest {
            room_id: credentials.room_id.clone(),
            join_secret_hash: join_secret_hash.clone(),
            invite_nonce: invite_nonce.clone(),
            device_signature: identity.sign_auth_request(
                &credentials.room_id,
                &join_secret_hash,
                &invite_nonce,
            ),
        };

        let response = client
            .send_request(ClientRequest::HelloAuth {
                hello: Box::new(hello),
                auth: Box::new(auth),
            })
            .await
            .expect("auth response");

        assert_eq!(
            response,
            ServerResponse::AuthReject {
                code: "INVALID_DEVICE_ID".to_string()
            }
        );
        client.wait_idle().await;
        server_task.abort();
    }

    #[test]
    fn the_replay_guard_fails_closed_instead_of_forgetting_spent_nonces() {
        let guard = AuthReplayGuard::default();
        let device = "7d1a9c3e-2b4f-7a61-9c3e-000000000007";
        assert!(guard.accept_once(device, "spent-nonce"));
        // Saturate the guard. The previous implementation called `clear()` here,
        // which silently returned every spent nonce to circulation.
        for index in 0..(MAX_AUTH_NONCES - 1) {
            assert!(guard.accept_once(device, &format!("fill-{index}")));
        }
        // Still full, so both a new nonce and the replay are refused. Refusing is
        // correct: a two-person room cannot plausibly reach this bound.
        assert!(!guard.accept_once(device, "one-too-many"));
        assert!(
            !guard.accept_once(device, "spent-nonce"),
            "a spent nonce became replayable after saturation"
        );
    }

    #[test]
    fn identity_pinning_survives_capacity_rather_than_being_dropped() {
        let guard = AuthReplayGuard::default();
        assert!(guard.bind_identity("device-pinned", "key-one"));
        for index in 0..(MAX_BOUND_IDENTITIES - 1) {
            assert!(guard.bind_identity(&format!("fill-{index}"), "their-key"));
        }
        // The remembered device is still refused a new key...
        assert!(guard.bind_identity("device-pinned", "key-one"));
        assert!(
            !guard.bind_identity("device-pinned", "key-two"),
            "the MP-15 pin was cleared, allowing an established id to be rebound"
        );
        // ...and an unknown one is refused rather than silently accepted.
        assert!(!guard.bind_identity("device-new", "any-key"));
    }

    #[tokio::test]
    async fn rejects_replayed_auth_nonce() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));
        let identity = test_identity();
        let endpoint = super::make_client_endpoint(fingerprint).expect("endpoint");
        let connection = endpoint
            .connect(addr, "localhost")
            .expect("connect")
            .await
            .expect("connected");
        let client = QuicClient {
            endpoint,
            connection,
            credentials: credentials.clone(),
            identity: identity.clone(),
            next_seq: Arc::new(AtomicU64::new(1)),
        };
        let hello = HelloPayload::local("Test Guest".to_string(), &identity);
        let join_secret_hash = credentials.join_secret_hash();
        let auth = AuthRequest {
            room_id: credentials.room_id.clone(),
            join_secret_hash: join_secret_hash.clone(),
            invite_nonce: "nonce".to_string(),
            device_signature: identity.sign_auth_request(
                &credentials.room_id,
                &join_secret_hash,
                "nonce",
            ),
        };

        let first = client
            .send_request(ClientRequest::HelloAuth {
                hello: Box::new(hello.clone()),
                auth: Box::new(auth.clone()),
            })
            .await
            .expect("first auth");
        let second = client
            .send_request(ClientRequest::HelloAuth {
                hello: Box::new(hello),
                auth: Box::new(auth),
            })
            .await
            .expect("replayed auth");

        assert!(matches!(first, ServerResponse::AuthAccept(_)));
        assert_eq!(
            second,
            ServerResponse::AuthReject {
                code: "REPLAYED_AUTH".to_string()
            }
        );
        client.wait_idle().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn rejects_requests_before_authentication() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials,
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));
        let endpoint = super::make_client_endpoint(fingerprint).expect("endpoint");
        let connection = endpoint
            .connect(addr, "localhost")
            .expect("connect")
            .await
            .expect("connected");
        let client = QuicClient {
            endpoint,
            connection,
            credentials: RoomCredentials::new_for_tests(),
            identity: test_identity(),
            next_seq: Arc::new(AtomicU64::new(1)),
        };

        let response = client
            .send_request(ClientRequest::Heartbeat {
                seq: 1,
                sender: TEST_GUEST_DEVICE_ID.to_string(),
                sent_mono_us: monotonic_us(),
                room_state: "LOBBY".to_string(),
                last_seen_peer_seq: 0,
            })
            .await
            .expect("response");

        assert_eq!(
            response,
            ServerResponse::AuthReject {
                code: "AUTH_REQUIRED".to_string()
            }
        );
        client.wait_idle().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn rejects_duplicate_or_stale_authenticated_sequence() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));
        let (client, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await
        .expect("client");

        let first = client
            .send_request(ClientRequest::Heartbeat {
                seq: 1,
                sender: TEST_GUEST_DEVICE_ID.to_string(),
                sent_mono_us: monotonic_us(),
                room_state: "LOBBY".to_string(),
                last_seen_peer_seq: 0,
            })
            .await
            .expect("first");
        let duplicate = client
            .send_request(ClientRequest::Heartbeat {
                seq: 1,
                sender: TEST_GUEST_DEVICE_ID.to_string(),
                sent_mono_us: monotonic_us(),
                room_state: "LOBBY".to_string(),
                last_seen_peer_seq: 0,
            })
            .await
            .expect("duplicate");

        assert!(matches!(first, ServerResponse::HeartbeatAck { .. }));
        assert_eq!(
            duplicate,
            ServerResponse::AuthReject {
                code: "INVALID_SEQUENCE".to_string()
            }
        );
        client.wait_idle().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn transfers_synthetic_payload() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let (client, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await
        .expect("client");
        let result = client
            .upload_synthetic_payload(512 * 1024, 16 * 1024)
            .await
            .expect("throughput");

        assert_eq!(result.bytes, 512 * 1024);
        assert!(result.goodput_bps > 0);
        client.wait_idle().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn rejects_server_with_wrong_certificate_fingerprint() {
        let wrong_fingerprint = "mSncRHUcatB8mqTKA0jVJPmc0JaWJsm4u17SWO9M-q0".to_string();

        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let real_fingerprint = server.certificate_fingerprint();

        assert_ne!(wrong_fingerprint, real_fingerprint);
        assert!(super::is_base64url_256bit(&wrong_fingerprint));

        let server_task = tokio::spawn(server.run(None));

        let result = QuicClient::connect(
            addr,
            wrong_fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await;

        assert!(
            result.is_err(),
            "wrong certificate fingerprint must cause TLS/QUIC connect to fail"
        );
        server_task.abort();
    }

    // ── F44: handshake signature verification ────────────────────────────
    //
    // Fingerprint pinning alone does not authenticate a peer: the certificate
    // DER is public (sent in the clear in every handshake, and its fingerprint
    // travels in the invite). TLS proves key possession through the
    // `CertificateVerify` signature. Both signature callbacks used to return
    // "valid" unconditionally, so a peer holding only the public certificate
    // could complete a handshake. These tests exercise that path for real.

    /// F44-A: a genuine server — correct certificate AND a real
    /// `CertificateVerify` signature — is still accepted end to end.
    #[tokio::test]
    async fn f44_a_valid_certificate_and_signature_are_accepted() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let (client, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await
        .expect("a valid certificate with a valid handshake signature must be accepted");

        // The authenticated session still works after signature verification.
        client.heartbeat().await.expect("heartbeat");
        client.wait_idle().await;
        server_task.abort();
    }

    /// F44-B: the pin is still enforced — a wrong fingerprint is rejected.
    ///
    /// Asserted directly against the verifier so the rejection is attributed
    /// to the fingerprint check and not to a signature failure.
    #[test]
    fn f44_b_wrong_certificate_fingerprint_is_rejected() {
        use rustls::client::danger::ServerCertVerifier;

        ensure_crypto_provider();
        let genuine = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
            .expect("genuine certificate");
        let other = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
            .expect("other certificate");
        let genuine_der = CertificateDer::from(genuine.cert);
        let other_der = CertificateDer::from(other.cert);

        let verifier = FingerprintVerifier {
            fingerprint: certificate_fingerprint(&genuine_der),
            signature_algorithms: installed_signature_algorithms(),
        };

        assert_ne!(
            certificate_fingerprint(&genuine_der),
            certificate_fingerprint(&other_der)
        );

        // The pinned certificate is accepted…
        verifier
            .verify_server_cert(
                &genuine_der,
                &[],
                &rustls::pki_types::ServerName::try_from("localhost").expect("server name"),
                &[],
                rustls::pki_types::UnixTime::since_unix_epoch(std::time::Duration::from_secs(
                    1_700_000_000,
                )),
            )
            .expect("the pinned certificate must be accepted");

        // …and any other certificate is rejected.
        let error = verifier
            .verify_server_cert(
                &other_der,
                &[],
                &rustls::pki_types::ServerName::try_from("localhost").expect("server name"),
                &[],
                rustls::pki_types::UnixTime::since_unix_epoch(std::time::Duration::from_secs(
                    1_700_000_000,
                )),
            )
            .expect_err("a different certificate must be rejected by the pin");
        assert!(
            error.to_string().contains("fingerprint mismatch"),
            "expected a fingerprint mismatch, got: {error}"
        );
    }

    /// F44-C: a correct certificate carrying a FORGED handshake signature is
    /// rejected.
    ///
    /// Drives `verify_tls13_signature` directly, and deliberately asserts both
    /// halves — the pinned key's own signature verifies, and a signature over
    /// the same transcript from a different key does not — so a blanket
    /// "always reject" implementation cannot pass this test. Under the old
    /// stubbed callback the forgery was accepted.
    ///
    /// Why not end to end: rustls refuses to build a server config whose
    /// private key does not match its certificate
    /// (`InconsistentKeys(KeyMismatch)`), so a real peer cannot emit a
    /// mismatched `CertificateVerify` for us to observe. That refusal is a
    /// useful second line of defence, but it is not the one this codebase
    /// relies on — the client verifier must reject the forgery itself.
    #[test]
    fn f44_c_correct_certificate_but_forged_handshake_signature_is_rejected() {
        use rcgen::SigningKey;
        use rustls::client::danger::ServerCertVerifier;
        use rustls::internal::msgs::codec::{Codec, Reader};

        ensure_crypto_provider();

        // The certificate whose fingerprint the client pins.
        let pinned = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
            .expect("pinned certificate");
        let cert_der = CertificateDer::from(pinned.cert);
        let verifier = FingerprintVerifier {
            fingerprint: certificate_fingerprint(&cert_der),
            signature_algorithms: installed_signature_algorithms(),
        };

        let transcript = b"movie-party CertificateVerify transcript";
        // rcgen's default key is ECDSA P-256, so this is the scheme the
        // certificate's public key can actually verify.
        let scheme = rustls::SignatureScheme::ECDSA_NISTP256_SHA256;

        let signed = |signature: &[u8]| {
            let mut bytes = Vec::new();
            scheme.encode(&mut bytes);
            bytes.extend_from_slice(&(signature.len() as u16).to_be_bytes());
            bytes.extend_from_slice(signature);
            let mut reader = Reader::init(&bytes);
            rustls::DigitallySignedStruct::read(&mut reader).expect("decode dss")
        };

        // Control: the pinned key's own signature over this transcript verifies.
        let genuine = pinned
            .signing_key
            .sign(transcript)
            .expect("sign with the pinned key");
        verifier
            .verify_tls13_signature(transcript, &cert_der, &signed(&genuine))
            .expect("the pinned key's own signature must verify");

        // The forgery: same transcript, signed by a key we do not trust.
        let impostor = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
            .expect("impostor key");
        let forged = impostor.signing_key.sign(transcript).expect("sign");
        assert_ne!(
            genuine, forged,
            "the two keys must produce different signatures"
        );

        let error = verifier
            .verify_tls13_signature(transcript, &cert_der, &signed(&forged))
            .expect_err("a signature made by another key must be rejected");
        assert!(
            !error.to_string().is_empty(),
            "the rejection must carry a reason"
        );
    }

    /// F44-D: malformed and wrong-signer signatures are rejected.
    ///
    /// Drives `verify_tls13_signature` directly, so the rejection is
    /// attributed to signature verification and nothing else. Under the old
    /// stubbed callback every case below returned "valid".
    #[test]
    fn f44_d_malformed_signature_is_rejected() {
        use rcgen::SigningKey;
        use rustls::client::danger::ServerCertVerifier;
        use rustls::internal::msgs::codec::{Codec, Reader};

        ensure_crypto_provider();
        let genuine = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
            .expect("genuine certificate");
        let cert_der = CertificateDer::from(genuine.cert);
        let verifier = FingerprintVerifier {
            fingerprint: certificate_fingerprint(&cert_der),
            signature_algorithms: installed_signature_algorithms(),
        };

        let transcript = b"movie-party CertificateVerify transcript";
        let scheme = rustls::SignatureScheme::ECDSA_NISTP256_SHA256;

        // The public `DigitallySignedStruct` constructor is crate-private, so
        // build one from its wire encoding via the codec rustls exposes for
        // integration tests: scheme (u16) || signature length (u16) || bytes.
        let signed = |signature: &[u8]| {
            let mut bytes = Vec::new();
            scheme.encode(&mut bytes);
            bytes.extend_from_slice(&(signature.len() as u16).to_be_bytes());
            bytes.extend_from_slice(signature);
            let mut reader = Reader::init(&bytes);
            rustls::DigitallySignedStruct::read(&mut reader).expect("decode dss")
        };

        // A well-formed signature produced by a DIFFERENT key.
        let impostor = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
            .expect("impostor key");
        let forged = impostor.signing_key.sign(transcript).expect("sign");
        assert!(!forged.is_empty());
        assert!(
            verifier
                .verify_tls13_signature(transcript, &cert_der, &signed(&forged))
                .is_err(),
            "a signature made by another key must not verify against this certificate"
        );

        // Truncated / empty signature bytes.
        for malformed in [vec![], vec![0u8; 1], vec![0u8; 8]] {
            assert!(
                verifier
                    .verify_tls13_signature(transcript, &cert_der, &signed(&malformed))
                    .is_err(),
                "a malformed signature ({} bytes) must be rejected",
                malformed.len()
            );
        }

        // Garbage of a plausible length.
        assert!(
            verifier
                .verify_tls13_signature(transcript, &cert_der, &signed(&[0xAB_u8; 64]))
                .is_err(),
            "garbage signature bytes must be rejected"
        );
    }

    // ── PROTOCOL_SPEC §67: malformed-input property tests ─────────

    /// §67 + §5: a control frame declaring an oversized length prefix must
    /// be rejected with MP-PROTO-004 before any allocation or parse, and
    /// must never be parsed as a valid request.
    #[tokio::test]
    async fn rejects_oversized_control_frame_length_prefix() {
        // In-memory duplex stream pair emulating a QUIC stream pair.
        let (mut client_send, mut server_recv) = tokio::io::duplex(64);

        // Advertise a 257 KiB frame: one byte over the §5 limit.
        let oversized = MAX_CONTROL_MESSAGE_BYTES + 1;
        let handle = tokio::spawn(async move {
            client_send
                .write_all(&(oversized as u32).to_be_bytes())
                .await
                .expect("write len");
        });

        let result = super::read_json_bytes(&mut server_recv).await;
        handle.await.expect("writer");
        assert!(
            matches!(result, Err(QuicError::MessageTooLarge { len }) if len == oversized),
            "oversized length prefix must yield MP-PROTO-004, got {result:?}"
        );
    }

    /// §5 boundary: a frame exactly at the limit is accepted by the length
    /// gate (its content may still fail JSON parsing, which is correct).
    #[tokio::test]
    async fn accepts_control_frame_at_exact_limit() {
        let (mut client_send, mut server_recv) = tokio::io::duplex(MAX_CONTROL_MESSAGE_BYTES + 16);

        let payload = vec![b'{'; MAX_CONTROL_MESSAGE_BYTES];
        let handle = tokio::spawn(async move {
            client_send
                .write_all(&(payload.len() as u32).to_be_bytes())
                .await
                .expect("write len");
            client_send.write_all(&payload).await.expect("write body");
        });

        let bytes = super::read_json_bytes(&mut server_recv)
            .await
            .expect("frame");
        handle.await.expect("writer");
        assert_eq!(bytes.len(), MAX_CONTROL_MESSAGE_BYTES);
        // The frame is at the size limit but is not valid JSON → parse error,
        // not a size error, and never a crash (§67).
        let parsed: Result<ClientRequest, _> = serde_json::from_slice(&bytes);
        assert!(parsed.is_err());
    }

    /// §67: unknown message type tags must fail deserialization rather than
    /// being silently executed.
    #[tokio::test]
    async fn rejects_unknown_request_type_tag() {
        let unknown = br#"{"type":"TotallyUnknownType","payload":{"seq":1,"sender":"x"}}"#;
        let parsed: Result<ClientRequest, _> = serde_json::from_slice(unknown);
        assert!(
            parsed.is_err(),
            "unknown type tag must be rejected by the parser"
        );

        // Same property over the wire framing path.
        let (mut client_send, mut server_recv) = tokio::io::duplex(128);
        let frame = unknown.to_vec();
        let handle = tokio::spawn(async move {
            client_send
                .write_all(&(frame.len() as u32).to_be_bytes())
                .await
                .expect("write len");
            client_send.write_all(&frame).await.expect("write body");
        });

        let result = super::read_request(&mut server_recv).await;
        handle.await.expect("writer");
        assert!(result.is_err(), "unknown type must be rejected on the wire");
    }

    /// §67: missing required fields must fail deserialization.
    #[test]
    fn rejects_requests_with_missing_required_fields() {
        // HelloAuth without the `hello` field.
        let missing_hello = br#"{"type":"HelloAuth","payload":{"auth":{}}}"#;
        assert!(serde_json::from_slice::<ClientRequest>(missing_hello).is_err());

        // Heartbeat without `seq`.
        let missing_seq = br#"{"type":"Heartbeat","payload":{"sender":"x"}}"#;
        assert!(serde_json::from_slice::<ClientRequest>(missing_seq).is_err());

        // CallSignal without `signal_type`.
        let missing_type = br#"{"type":"CallSignal","payload":{"seq":1,"sender":"x","data":""}}"#;
        assert!(serde_json::from_slice::<ClientRequest>(missing_type).is_err());

        // EventEnvelope without the new §10 version/room fields.
        let legacy_envelope = br#"{"seq":1,"sender":"x","sent_mono_us":1,"event":{"type":"RoomStateUpdate","payload":{"state":"LOBBY","position_ms":0}}}"#;
        assert!(serde_json::from_slice::<EventEnvelope>(legacy_envelope).is_err());
    }

    /// §67: unsigned-required fields reject negative values.
    #[test]
    fn rejects_negative_values_where_unsigned_required() {
        let negative_seq = br#"{"type":"Heartbeat","payload":{"seq":-1,"sender":"x","room_state":"LOBBY","last_seen_peer_seq":0}}"#;
        assert!(serde_json::from_slice::<ClientRequest>(negative_seq).is_err());
    }

    /// §67 + §64: syntactically valid frames with a zero sequence, a duplicate,
    /// or a sequence behind the reorder window must be rejected by the
    /// authenticated-sequence gate — while a legitimate out-of-order sequence
    /// (the cross-stream case) is accepted.
    #[tokio::test]
    async fn sequence_gate_rejects_zero_duplicates_and_out_of_window_replays() {
        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));
        let (client, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await
        .expect("client");

        let ready = |client: &QuicClient, seq: u64| ClientRequest::ReadyState {
            seq,
            sender: client.identity.device_id.clone(),
            ready: true,
            buffer_ahead_ms: 1_000,
            direct_video: None,
        };

        // Sequence zero is never valid (§64: starts at 1).
        let zero = client
            .send_control(ready(&client, 0))
            .await
            .expect("response for seq=0");
        assert!(
            matches!(zero, ServerResponse::AuthReject { code } if code == "INVALID_SEQUENCE"),
            "seq=0 must be rejected as INVALID_SEQUENCE"
        );

        // A high seq then a *far* lower seq: the lower one is behind the
        // reorder window, so it stays rejected exactly as before.
        let high = 1 + crate::protocol::SEQUENCE_REORDER_WINDOW + 10;
        let accepted = client
            .send_control(ready(&client, high))
            .await
            .expect("response for the high seq");
        assert!(
            matches!(accepted, ServerResponse::ReadyAck { .. }),
            "a fresh high sequence must be accepted"
        );
        let stale = client
            .send_control(ready(&client, 1))
            .await
            .expect("response for the stale seq");
        assert!(
            matches!(stale, ServerResponse::AuthReject { code } if code == "INVALID_SEQUENCE"),
            "a sequence behind the reorder window must be rejected as INVALID_SEQUENCE"
        );

        // A duplicate is still a replay, however close to the mark it sits.
        let duplicate = client
            .send_control(ready(&client, high))
            .await
            .expect("response for the duplicate seq");
        assert!(
            matches!(duplicate, ServerResponse::AuthReject { code } if code == "INVALID_SEQUENCE"),
            "a replayed sequence must be rejected as INVALID_SEQUENCE"
        );

        client.wait_idle().await;
        server_task.abort();
    }

    // Real QUIC streams, deliberate action ordering; no network scheduler luck.
    #[tokio::test]
    async fn m36_measured_vote_and_old_ready_after_retraction() {
        use crate::sync::local::LocalSyncCoordinator;
        let credentials = RoomCredentials::new_for_tests();
        let coordinator = Arc::new(std::sync::Mutex::new(LocalSyncCoordinator::new()));
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".into(),
            TEST_DEVICE_ID.into(),
        )
        .unwrap();
        let addr = server.local_addr().unwrap();
        let fingerprint = server.certificate_fingerprint();
        let handle = tokio::spawn(server.run(Some(coordinator.clone())));
        let (client, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Guest".into(),
        )
        .await
        .unwrap();
        let send = |seq, ready, ms| ClientRequest::ReadyState {
            seq,
            sender: client.identity.device_id.clone(),
            ready,
            buffer_ahead_ms: ms,
            direct_video: None,
        };
        client.send_control(send(40, true, 200)).await.unwrap();
        let observed = coordinator.lock().unwrap().guest_ready;
        println!("requested=200ms host={}ms", observed.buffer_ahead_ms);
        assert_eq!(observed.buffer_ahead_ms, 200, "threshold is not telemetry");
        client.send_control(send(43, false, 0)).await.unwrap();
        let stale = client.send_control(send(42, true, 9000)).await.unwrap();
        assert!(
            !coordinator.lock().unwrap().guest_ready.player_ready,
            "late prior intent undid retreat: {stale:?}"
        );
        client.wait_idle().await;
        handle.abort();
    }

    /// §64 regression for the Windows `test_b` stall.
    ///
    /// The guest's `ReadyState` and `BufferStatus` are independent sends, each
    /// on its own QUIC bidirectional stream, and `ready_both` fires them
    /// concurrently. Whichever stream the host's accept loop reaches first gets
    /// processed first, so the higher sequence regularly arrives first. The
    /// strict watermark used to reject the loser as `INVALID_SEQUENCE`, the
    /// guest ignored the rejection (`let _ =`), nothing retried, and the host
    /// never recorded guest readiness — the room sat outside `READYCHECK`
    /// until the 30 s poll deadline.
    ///
    /// This test drives the *hostile* order deterministically (higher sequence
    /// first) and also exercises genuine concurrency, asserting both that no
    /// message is rejected and that the host coordinator actually records the
    /// guest's readiness.
    #[tokio::test]
    async fn ready_state_and_buffer_status_survive_cross_stream_reordering() {
        use crate::sync::local::LocalSyncCoordinator;

        let credentials = RoomCredentials::new_for_tests();
        let coordinator = Arc::new(std::sync::Mutex::new(LocalSyncCoordinator::new()));
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server");
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(Some(coordinator.clone())));
        let (client, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await
        .expect("client");

        // 1. Genuine concurrency, exactly the production shape: two control
        //    messages written back-to-back on independent bidirectional
        //    streams, in the client's natural sequence range. QUIC promises
        //    nothing about the order *between* streams, so the server may read
        //    them either way round — and neither may be rejected.
        //
        //    This part runs FIRST so the client's own counter still starts at
        //    1: `send_control` with an explicit `seq` does not advance it, so
        //    hand-written sequences below would collide with these.
        let (ready_result, buffer_result) = tokio::join!(
            client.send_ready_state(true, 5_000),
            client.send_buffer_status(0, 8_000, false),
        );
        assert!(
            matches!(ready_result, Ok(ServerResponse::ReadyAck { .. })),
            "concurrent ReadyState must never be rejected, got {ready_result:?}"
        );
        assert!(
            matches!(buffer_result, Ok(ServerResponse::BufferAck { .. })),
            "concurrent BufferStatus must never be rejected, got {buffer_result:?}"
        );

        // The host coordinator must have genuinely recorded guest readiness —
        // that is the state `READYCHECK` consensus depends on. Without it the
        // room sits outside READYCHECK forever, which is the reported Windows
        // CI failure.
        let guest_ready = coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .guest_ready;
        assert!(
            guest_ready.player_ready,
            "host coordinator must record the guest as ready after ReadyState"
        );

        // 2. Hostile but deterministic: the higher sequence is delivered and
        //    processed first, then the lower one arrives. High explicit values
        //    keep this range disjoint from the client's own counter above, so
        //    the pair cannot collide with anything already accepted.
        let sender = client.identity.device_id.clone();
        let later = client
            .send_control(ClientRequest::ReadyState {
                seq: 100,
                sender: sender.clone(),
                ready: true,
                buffer_ahead_ms: 5_000,
                direct_video: None,
            })
            .await
            .expect("ReadyState seq=100 response");
        assert!(
            matches!(later, ServerResponse::ReadyAck { ready: true }),
            "the later sequence must be accepted first"
        );

        let earlier = client
            .send_control(ClientRequest::BufferStatus {
                seq: 99,
                sender: sender.clone(),
                position_ms: 0,
                buffer_ahead_ms: 8_000,
                stalled: false,
            })
            .await
            .expect("BufferStatus seq=99 response");
        assert!(
            matches!(earlier, ServerResponse::BufferAck { accepted: true }),
            "the earlier sequence must not be dropped as stale"
        );

        client.wait_idle().await;
        server_task.abort();
    }

    // M25A: the commit acknowledgement is a real host-visible event, not a
    // silent send the host can never correlate. Without this a lost commit
    // event could not be told apart from a delivered one.
    #[tokio::test]
    async fn a_commit_acknowledgement_reaches_the_host_with_its_switch_and_media() {
        let credentials = RoomCredentials::new_for_tests();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let callback_tx = tx.clone();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server")
        .with_event_callback(std::sync::Arc::new(move |event| {
            let _ = callback_tx.send(event);
        }));
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));
        let (client, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await
        .expect("client");

        let response = client
            .report_rendition_commit_ack("switch-11", "media-11")
            .await
            .expect("commit ack response");
        assert!(
            matches!(
                response,
                ServerResponse::RenditionAck { recorded: true, .. }
            ),
            "the host must record the acknowledgement, got {response:?}"
        );

        let event = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match rx.recv().await {
                    Some(QuicHostEvent::GuestRenditionCommitAck {
                        device_id,
                        switch_id,
                        media_id,
                    }) => return (device_id, switch_id, media_id),
                    Some(_) => continue,
                    None => panic!("the host callback closed before the acknowledgement"),
                }
            }
        })
        .await
        .expect("the host must observe the acknowledgement");
        assert_eq!(event.0, client.identity.device_id);
        assert_eq!(event.1, "switch-11");
        assert_eq!(event.2, "media-11");

        client.wait_idle().await;
        server_task.abort();
    }

    /// §10: envelopes with a wrong version or a missing room are rejected
    /// by the receive-side validation before reaching runtime state.
    #[test]
    fn rejects_envelopes_with_wrong_version_or_missing_room() {
        let base = EventEnvelope {
            v_major: 1,
            v_minor: 0,
            room_id: "room".to_string(),
            seq: 1,
            sender: "host".to_string(),
            sent_mono_us: 1,
            event: ServerEvent::RoomStateUpdate {
                state: "LOBBY".to_string(),
                position_ms: 0,
                observation: None,
            },
        };

        // Wrong major.
        let wrong_major = EventEnvelope {
            v_major: 2,
            ..base.clone()
        };
        assert!(matches!(
            super::validate_event_envelope(&wrong_major),
            Err(QuicError::EnvelopeVersion { .. })
        ));

        // Newer minor.
        let newer_minor = EventEnvelope {
            v_minor: 1,
            ..base.clone()
        };
        assert!(matches!(
            super::validate_event_envelope(&newer_minor),
            Err(QuicError::EnvelopeVersion { .. })
        ));

        // Missing room.
        let no_room = EventEnvelope {
            room_id: String::new(),
            ..base.clone()
        };
        assert!(matches!(
            super::validate_event_envelope(&no_room),
            Err(QuicError::EnvelopeRoom { .. })
        ));

        // The well-formed envelope passes.
        assert!(super::validate_event_envelope(&base).is_ok());
    }

    /// (§55–§57): every scheduling event round-trips through the
    /// JSON + u32-BE wire format with its payload intact. This proves the
    /// serde tag/content contract the frontend relies on.
    #[test]
    fn m40a_replaced_or_revoked_connection_cannot_submit_any_late_request() {
        let peers = AuthenticatedPeers::new(2);
        let session = Arc::new(Mutex::new(ConnectionSession {
            authenticated_device_id: Some("guest".into()),
            authenticated_peer: peers.claim("guest"),
            ..ConnectionSession::default()
        }));
        assert!(validate_authenticated_sequence(&session, "guest", 1).is_ok());
        let replacement = peers.claim("guest").unwrap();
        assert!(validate_authenticated_sequence(&session, "guest", 2).is_err());
        let current = Arc::new(Mutex::new(ConnectionSession {
            authenticated_device_id: Some("guest".into()),
            authenticated_peer: Some(replacement),
            ..ConnectionSession::default()
        }));
        assert!(validate_authenticated_sequence(&current, "guest", 1).is_ok());
        peers.remove("guest");
        assert!(validate_authenticated_sequence(&current, "guest", 2).is_err());
        assert!(peers.claim("guest").is_none());
    }

    #[test]
    fn m40a_host_forwards_only_addressed_signals_and_validated_storage_audience() {
        let mut envelope = EventEnvelope {
            v_major: ENVELOPE_V_MAJOR,
            v_minor: ENVELOPE_V_MINOR,
            room_id: "room".into(),
            seq: 1000,
            sender: "guest-a".into(),
            sent_mono_us: 0,
            event: ServerEvent::CallSignal {
                signal_type: "offer".into(),
                data: "fixture".into(),
                to_device_id: Some("guest-b".into()),
            },
        };
        assert!(event_for_guest(&envelope, "host", "guest-b"));
        assert!(!event_for_guest(&envelope, "host", "guest-c"));
        envelope.event = ServerEvent::WatchlistSync {
            entries: Vec::new(),
        };
        assert!(!event_for_guest(&envelope, "host", "guest-b"));
        envelope.sender = "host".into();
        assert!(event_for_guest(&envelope, "host", "guest-b"));
        envelope.event = ServerEvent::ScheduleCancel {
            revision: None,
            recipient: Some("guest-b".into()),
            schedule_id: "plan".into(),
        };
        assert!(event_for_guest(&envelope, "host", "guest-b"));
        assert!(!event_for_guest(&envelope, "host", "guest-c"));
    }

    #[test]
    fn scheduling_events_round_trip_through_serde() {
        let events = vec![
            (
                ServerEvent::ScheduleCreate {
                    revision: None,
                    recipient: None,
                    schedule_id: "sched-1".to_string(),
                    scheduled_start_utc_ms: 1_786_811_400_000,
                    media_id: "media-1".to_string(),
                    call_mode: "VIDEO_VOICE".to_string(),
                    planned_preload_utc_ms: 1_786_800_600_000,
                },
                "ScheduleCreate",
            ),
            (
                ServerEvent::ScheduleAccept {
                    revision: None,
                    recipient: None,
                    schedule_id: "sched-1".to_string(),
                    accepted: true,
                },
                "ScheduleAccept",
            ),
            (
                ServerEvent::ScheduleUpdate {
                    revision: None,
                    recipient: None,
                    schedule_id: "sched-1".to_string(),
                    media_id: "media-2".to_string(),
                    planned_preload_utc_ms: 1_786_800_600_000,
                    scheduled_start_utc_ms: 1_786_811_400_000,
                },
                "ScheduleUpdate",
            ),
            (
                ServerEvent::ScheduleCancel {
                    revision: None,
                    recipient: None,
                    schedule_id: "sched-1".to_string(),
                },
                "ScheduleCancel",
            ),
            (
                ServerEvent::PreloadState {
                    revision: None,
                    recipient: None,
                    schedule_id: "sched-1".to_string(),
                    state: "TRANSFERRING".to_string(),
                    progress: 0.43,
                    estimated_ready_utc_ms: 1_786_807_112_345,
                },
                "PreloadState",
            ),
        ];
        for (event, tag) in events {
            let json = serde_json::to_vec(&event).expect("serialize");
            let value: serde_json::Value = serde_json::from_slice(&json).expect("value");
            assert_eq!(value["type"], tag, "wire tag for {tag}");
            let parsed: ServerEvent = serde_json::from_slice(&json).expect("deserialize");
            assert_eq!(parsed, event, "round trip for {tag}");
        }
    }

    /// §57: the progress value is clamped on the wire so a peer can never
    /// imply >100 % preload.
    #[test]
    fn preload_state_progress_is_bounded_on_the_wire() {
        let event = ServerEvent::PreloadState {
            revision: None,
            recipient: None,
            schedule_id: "s".to_string(),
            state: "TRANSFERRING".to_string(),
            progress: 0.43,
            estimated_ready_utc_ms: 0,
        };
        let json = serde_json::to_vec(&event).expect("serialize");
        let parsed: ServerEvent = serde_json::from_slice(&json).expect("deserialize");
        let ServerEvent::PreloadState { progress, .. } = parsed else {
            panic!("expected PreloadState");
        };
        assert!((0.0..=1.0).contains(&progress));
    }

    /// §10 round trip: an envelope built by the host broadcast path
    /// survives the guest receive path unchanged.
    #[test]
    fn event_envelope_round_trips_through_serde() {
        let envelope = EventEnvelope {
            v_major: 1,
            v_minor: 0,
            room_id: "EjRWeJCrze8BI0VniavN7w".to_string(),
            seq: 7,
            sender: TEST_DEVICE_ID.to_string(),
            sent_mono_us: 12_345,
            event: ServerEvent::CallSignal {
                signal_type: "OFFER".to_string(),
                data: "{\"type\":\"offer\",\"sdp\":\"v=0\\r\\n\"}".to_string(),
                to_device_id: None,
            },
        };

        let json = serde_json::to_vec(&envelope).expect("serialize");
        let parsed: EventEnvelope = serde_json::from_slice(&json).expect("deserialize");
        assert_eq!(parsed, envelope);
        assert!(super::validate_event_envelope(&parsed).is_ok());

        // A legacy peer that predates §10 (no version/room fields) cannot
        // be deserialized: the incompatibility surfaces at the parse layer,
        // never mid-application (§68 → major bump documented in ADR-0001).
        let stripped: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&envelope).expect("json")).expect("value");
        let mut legacy = stripped;
        let obj = legacy.as_object_mut().expect("object");
        obj.remove("v_major");
        obj.remove("v_minor");
        obj.remove("room_id");
        let legacy_bytes = serde_json::to_vec(&legacy).expect("legacy bytes");
        assert!(serde_json::from_slice::<EventEnvelope>(&legacy_bytes).is_err());
    }

    /// §52 + §5 property: a call signal larger than 64 KiB is accepted by
    /// the transport (it is under 256 KiB) but must be rejected by the call
    /// subsystem's own payload validation (MP-CALL-001, tightened
    /// further). Here we assert the transport-level boundary so the two
    /// limits stay correctly layered.
    #[tokio::test]
    async fn transport_allows_signal_under_control_limit() {
        let (mut client_send, mut server_recv) = tokio::io::duplex(128 * 1024);

        // 100 KiB signal body — over §52's 64 KiB, under §5's 256 KiB.
        let big = "x".repeat(100 * 1024);
        let request = ClientRequest::CallSignal {
            seq: 1,
            sender: "device".to_string(),
            signal_type: "ICE".to_string(),
            data: big,
            to_device_id: None,
        };
        let frame = serde_json::to_vec(&request).expect("json");
        let handle = tokio::spawn(async move {
            client_send
                .write_all(&(frame.len() as u32).to_be_bytes())
                .await
                .expect("write len");
            client_send.write_all(&frame).await.expect("write body");
        });

        let parsed = super::read_request(&mut server_recv).await;
        handle.await.expect("writer");
        // Transport layer: frame accepted (under 256 KiB).
        assert!(parsed.is_ok());
    }

    /// Build a correctly signed auth request for `identity`.
    fn signed_auth_request(
        identity: &DeviceIdentity,
        credentials: &RoomCredentials,
        invite_nonce: &str,
    ) -> AuthRequest {
        AuthRequest {
            room_id: credentials.room_id.clone(),
            join_secret_hash: credentials.join_secret_hash(),
            invite_nonce: invite_nonce.to_string(),
            device_signature: identity.sign_auth_request(
                &credentials.room_id,
                &credentials.join_secret_hash(),
                invite_nonce,
            ),
        }
    }

    /// Bind a loopback server for the standard test credentials.
    fn bind_test_server(credentials: &RoomCredentials) -> QuicServer {
        QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server")
    }

    // ── MP-16: invite expiry at the host authorization boundary ──────────

    #[test]
    fn m41g_unicode_watchlist_pages_fit_actual_serialized_request_and_event_envelope() {
        use crate::watchlist::{WatchlistEntry, MAX_SYNC_ENTRIES};
        let rows = (0..201)
            .map(|i| WatchlistEntry {
                entry_id: format!("row-{i}"),
                title: "🎬".repeat(200),
                year: Some(2025),
                tmdb_id: None,
                poster_path: None,
                source_kind: "localFile".into(),
                media_id: Some("映".repeat(512)),
                priority: i,
                watched: false,
                added_by_device_id: "actor".into(),
                added_by_name: "🎭".repeat(80),
                created_at_ms: 1000,
                updated_at_ms: 2000,
                updated_by_device_id: "actor".into(),
                deleted: false,
            })
            .collect::<Vec<_>>();
        for pages in [
            super::watchlist_request_pages("actor", &rows).unwrap(),
            super::watchlist_event_pages("room", "actor", &rows).unwrap(),
        ] {
            assert!(pages.len() > 1);
            assert_eq!(pages.iter().flatten().cloned().collect::<Vec<_>>(), rows);
            for page in pages {
                assert!(page.len() <= MAX_SYNC_ENTRIES);
                let request = super::ClientRequest::WatchlistSync {
                    seq: u64::MAX,
                    sender: "actor".into(),
                    entries: page.clone(),
                };
                assert!(
                    serde_json::to_vec(&request).unwrap().len()
                        <= crate::protocol::MAX_CONTROL_MESSAGE_BYTES
                );
            }
        }
        let pages = super::watchlist_event_pages("room", "actor", &rows).unwrap();
        let sizes = pages
            .into_iter()
            .map(|entries| {
                serde_json::to_vec(&super::EventEnvelope {
                    v_major: super::ENVELOPE_V_MAJOR,
                    v_minor: super::ENVELOPE_V_MINOR,
                    room_id: "room".into(),
                    seq: u64::MAX,
                    sender: "actor".into(),
                    sent_mono_us: u64::MAX,
                    event: super::ServerEvent::WatchlistSync { entries },
                })
                .unwrap()
                .len()
            })
            .collect::<Vec<_>>();
        assert!(sizes
            .iter()
            .all(|n| *n <= crate::protocol::MAX_CONTROL_MESSAGE_BYTES));
        println!("M41G actual Unicode event wire page byte lengths {sizes:?}");
    }

    #[test]
    fn mp16_expiry_is_decided_at_the_host_authorization_boundary() {
        let credentials = RoomCredentials::new_for_tests();
        let identity = test_identity();

        let decide = |expires_at_ms: Option<i64>| {
            let authorization = super::HostAuthorization {
                host_device_id: TEST_DEVICE_ID.to_string(),
                require_scoped_ready: false,
                watchlist_slots: std::sync::Arc::new(tokio::sync::Semaphore::new(5)),
                recent_guest_chat: Default::default(),
                recent_reactions: Default::default(),
                invite_expires_at_ms: expires_at_ms,
                peers: super::AuthenticatedPeers::default(),
                live: std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new())),
                manual_website: false,
                direct_video: None,
                provider_room: std::sync::Arc::new(std::sync::Mutex::new(
                    crate::providers::selection::ProviderRoomAuthority::default(),
                )),
            };
            super::validate_handshake(
                &credentials,
                &super::AuthReplayGuard::default(),
                HelloPayload::local("Test Guest".to_string(), &identity),
                signed_auth_request(&identity, &credentials, "nonce"),
                "Host".to_string(),
                &authorization,
            )
        };

        assert!(
            matches!(
                decide(Some(super::epoch_ms() + 60_000)),
                ServerResponse::AuthAccept(_)
            ),
            "a join inside the host's invite window must be accepted"
        );
        assert_eq!(
            decide(Some(super::epoch_ms() - 1)),
            ServerResponse::AuthReject {
                code: "INVITE_EXPIRED".to_string()
            },
            "a join after the host's own invite expiry must be refused"
        );
        assert_eq!(
            decide(Some(super::epoch_ms())),
            ServerResponse::AuthReject {
                code: "INVITE_EXPIRED".to_string()
            },
            "the expiry instant itself is expired"
        );
        assert!(
            matches!(decide(None), ServerResponse::AuthAccept(_)),
            "a server bound without an invite has no expiry to enforce"
        );
    }

    #[tokio::test]
    async fn mp16_host_refuses_a_join_once_its_invite_has_expired() {
        let credentials = RoomCredentials::new_for_tests();
        let server = bind_test_server(&credentials).with_invite_expiry(super::epoch_ms() - 1);
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let result = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await;

        match result {
            Err(QuicError::Auth(code)) => assert_eq!(code, "INVITE_EXPIRED"),
            other => panic!("expected INVITE_EXPIRED, got {other:?}"),
        }
        server_task.abort();
    }

    #[tokio::test]
    async fn mp16_host_accepts_a_join_inside_its_invite_window() {
        let credentials = RoomCredentials::new_for_tests();
        let server = bind_test_server(&credentials).with_invite_expiry(super::epoch_ms() + 60_000);
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let (client, accept) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await
        .expect("a join inside the invite window must succeed");

        assert_eq!(accept.room_role, "guest");
        client.heartbeat().await.expect("heartbeat");
        client.wait_idle().await;
        server_task.abort();
    }

    // ── MP-18: exactly one authenticated peer, race-safely ───────────────

    #[test]
    fn mp18_the_authenticated_peer_slot_is_single_and_survives_replacement() {
        let peers = super::AuthenticatedPeers::default();
        assert!(peers.is_free());

        let first = peers
            .claim("device-a")
            .expect("the free slot must be claimable");
        assert!(!peers.is_free());

        assert!(
            peers.claim("device-b").is_none(),
            "a second, different device must not be given the slot"
        );

        let replacement = peers
            .claim("device-a")
            .expect("a re-authentication from the same device is a transport replacement");

        drop(first);
        assert!(
            !peers.is_free(),
            "a replaced connection's stale guard must not release its replacement's slot"
        );

        drop(replacement);
        assert!(peers.is_free(), "dropping the holder must free the slot");
    }

    #[tokio::test]
    async fn mp18_a_second_different_guest_is_refused() {
        let credentials = RoomCredentials::new_for_tests();
        let server = bind_test_server(&credentials);
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let (first, _) = QuicClient::connect(
            addr,
            fingerprint.clone(),
            credentials.clone(),
            test_identity(),
            "Guest A".to_string(),
        )
        .await
        .expect("the first guest must be admitted");

        let second_identity =
            DeviceIdentity::from_seed_for_tests("0198c3d0-7c55-7f82-9af2-36c9946b2976", [12; 32]);
        let result = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            second_identity,
            "Guest B".to_string(),
        )
        .await;

        match result {
            Err(QuicError::Auth(code)) => assert_eq!(code, "SERVER_FULL"),
            other => panic!("expected SERVER_FULL for a second guest, got {other:?}"),
        }

        // Refusing the newcomer must not disturb the admitted guest.
        first
            .heartbeat()
            .await
            .expect("the admitted guest must still be authenticated");
        first.wait_idle().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn mp18_the_same_guest_may_replace_its_own_transport() {
        let credentials = RoomCredentials::new_for_tests();
        let server = bind_test_server(&credentials);
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let (first, _) = QuicClient::connect(
            addr,
            fingerprint.clone(),
            credentials.clone(),
            test_identity(),
            "Test Guest".to_string(),
        )
        .await
        .expect("first connection");

        // The documented reconnect path opens a fresh connection while the old
        // one may still be registered. It must not be mistaken for a second
        // peer.
        let (replacement, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await
        .expect("a reconnect from the same device must be admitted");

        replacement
            .heartbeat()
            .await
            .expect("the replacement transport must be authenticated");

        drop(first);
        replacement.wait_idle().await;
        server_task.abort();
    }

    // ── M13: bounded group seats ─────────────────────────────────────────

    #[test]
    fn m13_the_seat_registry_admits_its_capacity_and_refuses_the_next() {
        let peers = super::AuthenticatedPeers::new(3);

        let a = peers.claim("device-a").expect("seat 1");
        let b = peers.claim("device-b").expect("seat 2");
        let c = peers.claim("device-c").expect("seat 3");
        assert!(!peers.is_free(), "three seats of three are taken");

        assert!(
            peers.claim("device-d").is_none(),
            "a fourth guest must not be seated in a three-seat room"
        );
        assert_eq!(peers.seated(), vec!["device-a", "device-b", "device-c"]);

        drop(b);
        assert!(
            peers.claim("device-d").is_some(),
            "a freed seat must be claimable by the next guest"
        );

        drop((a, c));
        assert!(peers.is_free());
    }

    #[test]
    fn m13_the_seat_registry_is_clamped_to_the_transport_ceiling() {
        let peers = super::AuthenticatedPeers::new(super::MAX_GUESTS + 10);
        let guards: Vec<_> = (0..super::MAX_GUESTS)
            .map(|index| {
                peers
                    .claim(&format!("device-{index}"))
                    .expect("every seat up to the ceiling")
            })
            .collect();
        assert!(
            peers.claim("device-over").is_none(),
            "the registry must never seat more than MAX_GUESTS"
        );
        drop(guards);

        // A zero or lower capacity would silently create an unusable room.
        let minimum = super::AuthenticatedPeers::new(0);
        assert!(
            minimum.claim("device-a").is_some(),
            "capacity is clamped to at least one seat"
        );
    }

    #[test]
    fn m13_concurrent_claims_never_exceed_the_capacity() {
        let peers = super::AuthenticatedPeers::new(3);
        // Two barriers: every thread races on the claim, then every thread holds
        // its guard until the others have claimed too. Dropping a guard inside
        // the thread would free the seat immediately and prove nothing.
        let claim_barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let hold_barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();

        for index in 0..8 {
            let peers = peers.clone();
            let claim_barrier = claim_barrier.clone();
            let hold_barrier = hold_barrier.clone();
            handles.push(std::thread::spawn(move || {
                claim_barrier.wait();
                let guard = peers.claim(&format!("device-{index}"));
                hold_barrier.wait();
                guard
            }));
        }

        let guards: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().expect("thread"))
            .collect();
        let seated = guards.iter().filter(|guard| guard.is_some()).count();

        assert_eq!(
            seated, 3,
            "exactly the capacity must be seated, never more under a claim race"
        );
        assert_eq!(peers.seated().len(), 3);
        drop(guards);
    }

    #[test]
    fn m13_a_removed_member_loses_the_seat_and_cannot_rejoin() {
        let peers = super::AuthenticatedPeers::new(2);
        let a = peers.claim("device-a").expect("seat");
        let b = peers.claim("device-b").expect("seat");

        peers.remove("device-a");
        drop(a);
        assert!(
            peers.seated().contains(&"device-b".to_string()),
            "removing one member must not disturb the others"
        );
        assert_eq!(
            peers.seated(),
            vec!["device-b"],
            "the removed member must lose its seat"
        );
        assert!(
            peers.claim("device-a").is_none(),
            "a removed member must not be able to rejoin the room by reconnecting"
        );
        assert!(
            peers.claim("device-c").is_some(),
            "the freed seat must be available to a guest who was not removed"
        );
        drop(b);
    }

    #[tokio::test]
    async fn m13_a_group_room_seats_every_guest_up_to_capacity() {
        let credentials = RoomCredentials::new_for_tests();
        let server = bind_test_server(&credentials).with_max_guests(3);
        assert_eq!(server.max_guests(), 3);
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let mut guests = Vec::new();
        for (index, seed) in [
            "0198c3d0-7c55-7f82-9af2-36c9946b2901",
            "0198c3d0-7c55-7f82-9af2-36c9946b2902",
            "0198c3d0-7c55-7f82-9af2-36c9946b2903",
        ]
        .iter()
        .enumerate()
        {
            let identity = DeviceIdentity::from_seed_for_tests(*seed, [index as u8 + 30; 32]);
            let (client, accept) = QuicClient::connect(
                addr,
                fingerprint.clone(),
                credentials.clone(),
                identity,
                format!("Guest {index}"),
            )
            .await
            .expect("every guest within capacity must be admitted");
            assert_eq!(accept.room_role, "guest");
            guests.push(client);
        }

        // All seated guests keep working at the same time: this is the property
        // the single-slot design could not provide.
        for guest in &guests {
            guest.heartbeat().await.expect("heartbeat");
        }

        let over_identity =
            DeviceIdentity::from_seed_for_tests("0198c3d0-7c55-7f82-9af2-36c9946b2904", [44; 32]);
        match QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            over_identity,
            "Guest over".to_string(),
        )
        .await
        {
            Err(QuicError::Auth(code)) => assert_eq!(code, "SERVER_FULL"),
            other => panic!("expected SERVER_FULL past capacity, got {other:?}"),
        }

        for guest in guests {
            guest.wait_idle().await;
        }
        server_task.abort();
    }

    #[cfg(feature = "mpv")]
    #[test]
    fn previous_direct_clients_can_join_mp4_but_get_an_update_prompt_for_webm() {
        let credentials = RoomCredentials::new_for_tests();
        let guest = DeviceIdentity::from_seed_for_tests(TEST_GUEST_DEVICE_ID, [21; 32]);
        let mut hello = HelloPayload::local("Guest", &guest);
        hello.direct_webm_version = None;
        let legacy_json = serde_json::to_value(&hello).unwrap();
        assert!(legacy_json.get("direct_webm_version").is_none());
        let newer = HelloPayload::local("Guest", &guest);
        let outcome = |hello: HelloPayload, version| {
            let mut authorization = super::HostAuthorization::for_tests(TEST_DEVICE_ID);
            authorization.direct_video = Some(crate::media::direct::DirectIdentity {
                version,
                fingerprint: "a".repeat(64),
                byte_length: 50_000,
                duration_ms: 4_000,
            });
            super::validate_handshake(
                &credentials,
                &super::AuthReplayGuard::default(),
                hello,
                signed_auth_request(&guest, &credentials, "webm-compat"),
                "Host".to_string(),
                &authorization,
            )
        };
        assert!(matches!(
            outcome(hello.clone(), super::DIRECT_VERSION),
            ServerResponse::AuthAccept(_)
        ));
        assert_eq!(
            outcome(hello, super::DIRECT_WEBM_VERSION),
            ServerResponse::AuthReject {
                code: "DIRECT_VIDEO_UPDATE_REQUIRED".to_string(),
            }
        );
        assert!(matches!(
            outcome(newer.clone(), super::DIRECT_WEBM_VERSION),
            ServerResponse::AuthAccept(_)
        ));
        use crate::media::direct::{DIRECT_EXACT_MP4_VERSION, DIRECT_EXACT_WEBM_VERSION};
        let mut legacy = newer.clone();
        legacy.direct_hls_version = None;
        legacy.direct_hls_long_version = None;
        legacy.direct_hls_master_version = None;
        let v = crate::media::direct::DIRECT_HLS_VERSION;
        let long = crate::media::direct::DIRECT_HLS_LONG_VERSION;
        let master = crate::media::direct::DIRECT_HLS_MASTER_VERSION;
        let hls_reject = if cfg!(target_os = "macos") {
            "DIRECT_VIDEO_UPDATE_REQUIRED"
        } else {
            "DIRECT_HLS_MAC_ONLY"
        };
        assert_eq!(
            outcome(legacy.clone(), v),
            ServerResponse::AuthReject {
                code: hls_reject.into()
            }
        );
        if cfg!(target_os = "macos") {
            assert!(matches!(
                outcome(newer.clone(), v),
                ServerResponse::AuthAccept(_)
            ));
            assert!(matches!(
                outcome(newer.clone(), long),
                ServerResponse::AuthAccept(_)
            ));
            assert!(matches!(
                outcome(newer.clone(), master),
                ServerResponse::AuthAccept(_)
            ));
            let mut legacy_v6 = newer.clone();
            legacy_v6.direct_hls_master_version = None;
            assert!(serde_json::to_value(&legacy_v6)
                .unwrap()
                .get("direct_hls_master_version")
                .is_none());
            assert!(matches!(
                outcome(legacy_v6.clone(), long),
                ServerResponse::AuthAccept(_)
            ));
            assert_eq!(
                outcome(legacy_v6, master),
                ServerResponse::AuthReject {
                    code: "DIRECT_HLS_UPDATE_REQUIRED".into()
                }
            );
            let mut legacy_v5 = newer.clone();
            legacy_v5.direct_hls_long_version = None;
            assert!(matches!(
                outcome(legacy_v5.clone(), v),
                ServerResponse::AuthAccept(_)
            ));
            assert_eq!(
                outcome(legacy_v5, long),
                ServerResponse::AuthReject {
                    code: "DIRECT_HLS_UPDATE_REQUIRED".into()
                }
            );
        }
        // All platforms reject a Windows declaration even if the handshake
        // falsely claims the new Mac-only HLS capability.
        let mut windows = newer.clone();
        windows.platform = "windows".into();
        windows.direct_hls_version = Some(v);
        windows.direct_hls_long_version = Some(long);
        windows.direct_hls_master_version = Some(master);
        for version in [v, long, master] {
            assert_eq!(
                outcome(windows.clone(), version),
                ServerResponse::AuthReject {
                    code: "DIRECT_HLS_MAC_ONLY".into()
                }
            );
        }
        legacy.direct_exact_version = None;
        for version in [DIRECT_EXACT_MP4_VERSION, DIRECT_EXACT_WEBM_VERSION] {
            assert_eq!(
                outcome(legacy.clone(), version),
                ServerResponse::AuthReject {
                    code: "DIRECT_VIDEO_UPDATE_REQUIRED".into()
                }
            );
            assert!(matches!(
                outcome(newer.clone(), version),
                ServerResponse::AuthAccept(_)
            ));
        }
    }

    // ── MP-15: device id / public key binding ────────────────────────────

    #[test]
    fn mp15_a_guest_may_not_claim_the_hosts_device_id() {
        let credentials = RoomCredentials::new_for_tests();
        let impostor = host_impersonating_identity();

        let response = super::validate_handshake(
            &credentials,
            &super::AuthReplayGuard::default(),
            HelloPayload::local("Impostor".to_string(), &impostor),
            signed_auth_request(&impostor, &credentials, "nonce"),
            "Host".to_string(),
            &super::HostAuthorization::for_tests(TEST_DEVICE_ID),
        );

        assert_eq!(
            response,
            ServerResponse::AuthReject {
                code: "DEVICE_ID_IS_HOST".to_string()
            }
        );
    }

    #[test]
    fn mp15_a_device_id_is_bound_to_the_first_public_key_seen() {
        let credentials = RoomCredentials::new_for_tests();
        let authorization = super::HostAuthorization::for_tests(TEST_DEVICE_ID);
        let replay_guard = super::AuthReplayGuard::default();

        // Same device id, two different key pairs. Both sign correctly *for
        // that device id*, so only the binding can tell them apart.
        let original = DeviceIdentity::from_seed_for_tests(TEST_GUEST_DEVICE_ID, [21; 32]);
        let forger = DeviceIdentity::from_seed_for_tests(TEST_GUEST_DEVICE_ID, [22; 32]);
        assert_ne!(original.public_key_base64(), forger.public_key_base64());

        let authenticate = |identity: &DeviceIdentity, nonce: &str| {
            super::validate_handshake(
                &credentials,
                &replay_guard,
                HelloPayload::local("Test Guest".to_string(), identity),
                signed_auth_request(identity, &credentials, nonce),
                "Host".to_string(),
                &authorization,
            )
        };

        assert!(
            matches!(
                authenticate(&original, "nonce-1"),
                ServerResponse::AuthAccept(_)
            ),
            "the first key for a device id must be accepted and bound"
        );
        assert_eq!(
            authenticate(&forger, "nonce-2"),
            ServerResponse::AuthReject {
                code: "IDENTITY_KEY_MISMATCH".to_string()
            },
            "a second key for the same device id must be refused"
        );
        assert!(
            matches!(
                authenticate(&original, "nonce-3"),
                ServerResponse::AuthAccept(_)
            ),
            "the original key must keep working — the binding must not lock the device out"
        );
    }

    #[tokio::test]
    async fn mp15_host_refuses_a_guest_claiming_its_device_id() {
        let credentials = RoomCredentials::new_for_tests();
        let server = bind_test_server(&credentials);
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let result = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            host_impersonating_identity(),
            "Impostor".to_string(),
        )
        .await;

        match result {
            Err(QuicError::Auth(code)) => assert_eq!(code, "DEVICE_ID_IS_HOST"),
            other => panic!("expected DEVICE_ID_IS_HOST, got {other:?}"),
        }
        server_task.abort();
    }

    // Ordinary application packet loss: the host can take a chat message even
    // if the guest never gets to read the acknowledgement.
    #[tokio::test]
    async fn m31a_lost_ack_retry_across_same_room_reconnect_is_not_rebroadcast() {
        use std::time::Duration;

        let credentials = RoomCredentials::new_for_tests();
        let (events, mut host_history) = tokio::sync::broadcast::channel(32);
        let server = bind_test_server(&credentials).with_event_broadcast(Arc::new(events));
        let addr = server.local_addr().expect("bound fixture");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let (guest, _) = QuicClient::connect(
            addr,
            fingerprint.clone(),
            credentials.clone(),
            test_identity(),
            "Guest".to_owned(),
        )
        .await
        .expect("first connection");
        let id = uuid::Uuid::now_v7();
        let body = "é".repeat(crate::chat::MAX_CHAT_BODY_BYTES / 2);
        let (mut send, mut response) = guest.connection.open_bi().await.expect("open chat request");
        super::write_request(
            &mut send,
            &ClientRequest::ChatMessage {
                seq: guest.next_seq(),
                sender: TEST_GUEST_DEVICE_ID.to_owned(),
                message_id: id.to_string(),
                body: body.clone(),
                created_host_time_us: monotonic_us(),
            },
        )
        .await
        .expect("write ordinary chat request");
        send.finish().expect("complete guest send");
        let accepted = tokio::time::timeout(Duration::from_secs(5), host_history.recv())
            .await
            .expect("first chat is relayed")
            .expect("first chat event");
        assert!(
            matches!(accepted.event, ServerEvent::ChatMessage { message_id, .. } if message_id == id.to_string())
        );

        // Intentionally do not read the response, then close only this test's
        // connection as a local network drop would. The room stays running.
        let _ = response.stop(0_u32.into());
        guest
            .connection
            .close(0_u32.into(), b"test guest link dropped");

        let (reconnected, _) = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let result = QuicClient::connect(
                    addr,
                    fingerprint.clone(),
                    credentials.clone(),
                    test_identity(),
                    "Guest".to_owned(),
                )
                .await;
                if let Ok(session) = result {
                    break session;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("reconnect to the same host room");

        let retry = reconnected
            .send_chat_message(id, body.clone(), monotonic_us())
            .await
            .expect("same-message retry");
        assert!(
            matches!(retry, ServerResponse::ChatAccepted { message_id } if message_id == id.to_string())
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(200), host_history.recv())
                .await
                .is_err(),
            "retrying the unconfirmed message does not broadcast it again"
        );

        let new_id = uuid::Uuid::now_v7();
        let too_long = format!("{body}é");
        let rejection = reconnected
            .send_chat_message(new_id, too_long, monotonic_us())
            .await
            .expect("ordinary length refusal");
        assert!(
            matches!(rejection, ServerResponse::ChatRejected { code, .. } if code.contains("MP-CHAT-002"))
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), host_history.recv())
                .await
                .is_err()
        );
        let repeated_text = reconnected
            .send_chat_message(new_id, body, monotonic_us())
            .await
            .expect("legitimate second message");
        assert!(
            matches!(repeated_text, ServerResponse::ChatAccepted { message_id } if message_id == new_id.to_string())
        );
        let new_event = tokio::time::timeout(Duration::from_secs(5), host_history.recv())
            .await
            .expect("legitimate repeat relayed")
            .expect("new chat event");
        assert!(
            matches!(new_event.event, ServerEvent::ChatMessage { message_id, .. } if message_id == new_id.to_string())
        );
        server_task.abort();
    }

    #[tokio::test]
    async fn m36c_same_reaction_retry_gets_one_host_event_and_exact_receipt() {
        let room = RoomCredentials::new_for_tests();
        let (tx, mut rx) = tokio::sync::broadcast::channel(32);
        let server = bind_test_server(&room).with_event_broadcast(std::sync::Arc::new(tx));
        let addr = server.local_addr().unwrap();
        let pin = server.certificate_fingerprint();
        let task = tokio::spawn(server.run(None));
        let (client, _) =
            QuicClient::connect(addr, pin, room, test_identity(), "Movie guest".into())
                .await
                .unwrap();
        while rx.try_recv().is_ok() {}
        let id = uuid::Uuid::now_v7();
        for _ in 0..2 {
            assert!(
                matches!(client.send_reaction(id,"🔥".into()).await.unwrap(),ServerResponse::ReactionAccepted{reaction_id} if reaction_id==id.to_string())
            );
        }
        assert!(
            matches!(client.send_reaction(id,"😂".into()).await.unwrap(),ServerResponse::ReactionRejected{code,reaction_id} if code=="MP-CHAT-008" && reaction_id==id.to_string())
        );
        let first = tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(first.event,ServerEvent::Reaction{reaction_id,..} if reaction_id==id.to_string())
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(150), rx.recv())
                .await
                .is_err()
        );
        task.abort();
    }

    // ── MP-14: received chat/reaction validation at the host boundary ────

    #[tokio::test]
    async fn mp14_host_refuses_invalid_incoming_chat_and_reactions() {
        let credentials = RoomCredentials::new_for_tests();
        let (events, _host_listener) = tokio::sync::broadcast::channel(32);
        let server =
            bind_test_server(&credentials).with_event_broadcast(std::sync::Arc::new(events));
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let (client, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await
        .expect("client");

        let chat = |message_id: String, body: String| ClientRequest::ChatMessage {
            seq: client.next_seq(),
            sender: TEST_GUEST_DEVICE_ID.to_string(),
            message_id,
            body,
            created_host_time_us: monotonic_us(),
        };
        let reaction = |reaction_id: String, reaction: String| ClientRequest::Reaction {
            seq: client.next_seq(),
            sender: TEST_GUEST_DEVICE_ID.to_string(),
            reaction_id,
            reaction,
        };

        // Oversized. Note this body is far below the 256 KiB control-frame
        // limit, so a rejection here proves the *chat* cap is enforced on its
        // own rather than only by framing.
        let oversized = "a".repeat(crate::chat::MAX_CHAT_BODY_BYTES + 1);
        let response = client
            .send_control(chat(uuid::Uuid::now_v7().to_string(), oversized))
            .await
            .expect("response");
        match response {
            ServerResponse::ChatRejected { code, .. } => {
                assert!(
                    code.contains("MP-CHAT-002"),
                    "expected the size code, got {code}"
                );
            }
            other => panic!("an oversized chat message must be rejected, got {other:?}"),
        }

        // Well-formed body, malformed id.
        let response = client
            .send_control(chat("not-a-uuid".to_string(), "hello".to_string()))
            .await
            .expect("response");
        match response {
            ServerResponse::ChatRejected { code, .. } => {
                assert!(
                    code.contains("MP-CHAT-005"),
                    "expected the id code, got {code}"
                );
            }
            other => panic!("a malformed chat id must be rejected, got {other:?}"),
        }

        // Empty body.
        let response = client
            .send_control(chat(uuid::Uuid::now_v7().to_string(), "   ".to_string()))
            .await
            .expect("response");
        match response {
            ServerResponse::ChatRejected { code, .. } => {
                assert!(
                    code.contains("MP-CHAT-001"),
                    "expected the empty code, got {code}"
                );
            }
            other => panic!("an empty chat message must be rejected, got {other:?}"),
        }

        // A reaction outside the v1 set.
        let response = client
            .send_control(reaction(uuid::Uuid::now_v7().to_string(), "⭐".to_string()))
            .await
            .expect("response");
        match response {
            ServerResponse::ReactionRejected { code, .. } => {
                assert!(
                    code.contains("MP-CHAT-003"),
                    "expected the reaction code, got {code}"
                );
            }
            other => panic!("an unknown reaction must be rejected, got {other:?}"),
        }

        // Malformed reaction id.
        let response = client
            .send_control(reaction("not-a-uuid".to_string(), "🔥".to_string()))
            .await
            .expect("response");
        match response {
            ServerResponse::ReactionRejected { code, .. } => {
                assert!(
                    code.contains("MP-CHAT-006"),
                    "expected the reaction-id code, got {code}"
                );
            }
            other => panic!("a malformed reaction id must be rejected, got {other:?}"),
        }

        // The checks are not blanket refusals: valid input still goes through,
        // and the body cap is inclusive at exactly its limit.
        let accepted = client
            .send_control(chat(uuid::Uuid::now_v7().to_string(), "hello".to_string()))
            .await
            .expect("response");
        assert!(
            matches!(accepted, ServerResponse::ChatAccepted { .. }),
            "a valid chat message must be accepted, got {accepted:?}"
        );

        let at_limit = client
            .send_control(chat(
                uuid::Uuid::now_v7().to_string(),
                "a".repeat(crate::chat::MAX_CHAT_BODY_BYTES),
            ))
            .await
            .expect("response");
        assert!(
            matches!(at_limit, ServerResponse::ChatAccepted { .. }),
            "a body at exactly the limit must be accepted, got {at_limit:?}"
        );

        let accepted = client
            .send_control(reaction(uuid::Uuid::now_v7().to_string(), "🔥".to_string()))
            .await
            .expect("response");
        assert!(
            matches!(accepted, ServerResponse::ReactionAccepted { .. }),
            "a valid reaction must be accepted, got {accepted:?}"
        );

        client.wait_idle().await;
        server_task.abort();
    }

    // ── TLS policy: no 0-RTT, TLS 1.3, ALPN ─────────────────────────────

    #[test]
    fn tls_policy_disables_zero_rtt_on_both_sides() {
        ensure_crypto_provider();

        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).expect("cert");
        let server = super::server_crypto_config(
            CertificateDer::from(cert.cert),
            rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()),
        )
        .expect("server crypto");

        // 0 means "early data is not accepted", i.e. no 0-RTT.
        assert_eq!(
            server.max_early_data_size, 0,
            "the host must not accept 0-RTT early data"
        );
        // quinn requires TLS 1.3; a config that could not negotiate it is
        // rejected by this conversion, so a successful conversion is the
        // TLS-1.3 guarantee for the server side.
        assert!(
            quinn::crypto::rustls::QuicServerConfig::try_from(server).is_ok(),
            "the server config must be TLS 1.3 capable"
        );

        let client = super::client_crypto_config("x".repeat(43));
        assert!(
            !client.enable_early_data,
            "the guest must not offer 0-RTT early data"
        );
        assert!(
            quinn::crypto::rustls::QuicClientConfig::try_from(client).is_ok(),
            "the client config must be TLS 1.3 capable"
        );
    }

    #[tokio::test]
    async fn tls_negotiates_the_movie_party_alpn() {
        let credentials = RoomCredentials::new_for_tests();
        let server = bind_test_server(&credentials);
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let (client, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            test_identity(),
            "Test Guest".to_string(),
        )
        .await
        .expect("client");

        // rustls fails the handshake when ALPN is configured on both sides and
        // there is no overlap, so reaching here already implies agreement.
        // Assert the negotiated value explicitly rather than relying on that.
        let handshake = client
            .connection
            .handshake_data()
            .expect("the handshake must have completed");
        let data = handshake
            .downcast::<quinn::crypto::rustls::HandshakeData>()
            .expect("rustls handshake data");
        assert_eq!(data.protocol.as_deref(), Some(&b"movieparty-v1"[..]));

        client.wait_idle().await;
        server_task.abort();
    }

    /// A commit deadline arrives from the peer. It must not be able to schedule
    /// work decades out: a parked commit task also leaves
    /// `commit_scheduled_for` set, which is the condition that makes a provider
    /// room refuse every later commit.
    #[test]
    fn a_peer_cannot_park_a_commit_beyond_the_deadline_ceiling() {
        let now = monotonic_us();
        let soon = super::instant_for_host_mono(now.saturating_add(500_000), 0);
        let latest_allowed = std::time::Instant::now()
            + std::time::Duration::from_micros(super::MAX_HOST_DEADLINE_AHEAD_US);

        // Both a value that overflows i64 and one that would previously have
        // wrapped to a negative (i.e. "the past") are clamped to the ceiling.
        for absurd in [i64::MAX as u64, u64::MAX] {
            let deadline = super::instant_for_host_mono(absurd, 0);
            // Measured after the call, so the bound can only be more generous
            // than the clamp the call applied.
            let ceiling = std::time::Instant::now()
                + std::time::Duration::from_micros(super::MAX_HOST_DEADLINE_AHEAD_US);
            assert!(
                deadline <= ceiling,
                "a peer deadline was scheduled further than the ceiling"
            );
        }
        assert!(soon <= latest_allowed, "an ordinary deadline is untouched");

        // A deadline already in the past still fires immediately.
        let past = super::instant_for_host_mono(0, 0);
        assert!(past <= std::time::Instant::now());
    }

    /// M19B: an uplink figure may only come from a transfer large enough and
    /// slow enough to have been paced by the link. A tiny or instant write
    /// measures socket buffers, not the host's uplink, and must be refused.
    #[test]
    fn uplink_samples_need_real_bytes_over_real_time() {
        use std::time::Duration;

        assert_eq!(
            super::uplink_sample_bps(64 * 1024, Duration::from_millis(500)),
            None
        );
        assert_eq!(
            super::uplink_sample_bps(4_000_000, Duration::from_micros(100)),
            None,
            "an instant write is not an uplink measurement"
        );

        // 4 MB in 2 s = 16 Mbps.
        assert_eq!(
            super::uplink_sample_bps(4_000_000, Duration::from_secs(2)),
            Some(16_000_000)
        );
    }

    /// `chunk_index` is peer-controlled and unbounded. Multiplying it by the
    /// chunk size panicked in a debug build and wrapped silently in release.
    #[test]
    fn a_chunk_index_that_cannot_be_multiplied_is_an_error_not_a_panic() {
        let path = std::env::temp_dir().join(format!("mp-chunk-{}.bin", std::process::id()));
        std::fs::write(&path, b"0123456789abcdef").expect("fixture");
        assert!(super::read_chunk_from_file(&path, 0).is_ok());
        // 2^44 * 1 MiB is exactly 2^64: the first index that cannot be
        // multiplied without overflowing.
        assert!(super::read_chunk_from_file(&path, 1u64 << 44).is_err());
        assert!(super::read_chunk_from_file(&path, u64::MAX).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bound_chunk_requires_exact_private_snapshot_digest_even_with_matching_stamp() {
        let dir = std::env::temp_dir().join(uuid::Uuid::now_v7().to_string());
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("movie.bin");
        std::fs::write(&path, b"authorized block").unwrap();
        let stamp = super::FileStamp::at_path(&path).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        let (manifest, block_hashes) =
            crate::media::manifest::build_bound_manifest(&path, &mut file, stamp.len).unwrap();
        drop(file);
        let mut entry = super::ServedManifest {
            path: path.to_string_lossy().into_owned(),
            stamp,
            manifest,
            chunk_hashes: std::sync::Arc::new(block_hashes),
        };
        let (_, bytes) = super::read_bound_chunk(&path, 0, Some(&entry)).unwrap();
        assert_eq!(bytes, b"authorized block");
        // Simulate a stale content authority under identical file metadata:
        // no newly-read bytes may be relabelled as this manifest block.
        entry.chunk_hashes = std::sync::Arc::new(vec![blake3::hash(b"different block")]);
        assert!(super::read_bound_chunk(&path, 0, Some(&entry)).is_err());
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    /// A reader that falls behind must keep reading. Both delivery loops used
    /// to treat `Lagged` as terminal, which silently ended an event stream whose
    /// connection was still healthy.
    #[test]
    fn a_lagged_reader_is_told_to_keep_going_not_to_stop() {
        assert_eq!(
            super::classify_event_poll::<u8>(Err(
                tokio::sync::broadcast::error::RecvError::Lagged(7)
            )),
            super::EventPoll::Lagged(7)
        );
        assert_eq!(
            super::classify_event_poll::<u8>(Err(tokio::sync::broadcast::error::RecvError::Closed)),
            super::EventPoll::Closed
        );
        assert_eq!(
            super::classify_event_poll(Ok(3u8)),
            super::EventPoll::Item(3)
        );
    }

    /// The room's events are not public to anyone who can reach the port. A
    /// completed QUIC handshake authenticates the *host* to the guest; the
    /// reverse direction is `HelloAuth`, and until that succeeds no envelope
    /// may leave the connection.
    #[tokio::test]
    async fn an_unauthenticated_peer_never_receives_room_events() {
        let credentials = RoomCredentials::new_for_tests();
        let (tx, _keepalive) = tokio::sync::broadcast::channel(16);
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            TEST_DEVICE_ID.to_string(),
        )
        .expect("server")
        .with_event_broadcast(Arc::new(tx.clone()));
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let endpoint = super::make_client_endpoint(fingerprint.clone()).expect("client endpoint");
        let stranger = endpoint
            .connect(addr, "localhost")
            .expect("connect")
            .await
            .expect("handshake");

        // Prove the server is really serving this connection before deciding
        // that silence means "nothing was sent": an unauthenticated request is
        // answered with an auth rejection, so the per-connection dispatcher —
        // and therefore its event forwarder — is running.
        let (mut send, mut recv) = stranger.open_bi().await.expect("open");
        super::write_request(
            &mut send,
            &ClientRequest::ProviderSelectionGet {
                seq: 1,
                sender: TEST_GUEST_DEVICE_ID.to_string(),
            },
        )
        .await
        .expect("write");
        send.finish().expect("finish");
        match super::read_response(&mut recv).await.expect("response") {
            ServerResponse::AuthReject { code } => assert_eq!(code, "AUTH_REQUIRED"),
            other => panic!("expected an auth rejection, got {other:?}"),
        }

        for index in 0..4u64 {
            let _ = tx.send(EventEnvelope {
                v_major: crate::protocol::ENVELOPE_V_MAJOR,
                v_minor: crate::protocol::ENVELOPE_V_MINOR,
                room_id: credentials.room_id.clone(),
                seq: index + 1,
                sender: TEST_DEVICE_ID.to_string(),
                sent_mono_us: monotonic_us(),
                event: ServerEvent::BufferLow {
                    position_ms: index * 1_000,
                    buffer_ahead_ms: 0,
                },
            });
        }
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(500), stranger.accept_bi())
                .await
                .is_err(),
            "an unauthenticated peer received a room event"
        );

        // ... while a peer that authenticated receives the very next one.
        let (guest, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials.clone(),
            test_identity(),
            "Guest".to_string(),
        )
        .await
        .expect("guest");
        let _ = tx.send(EventEnvelope {
            v_major: crate::protocol::ENVELOPE_V_MAJOR,
            v_minor: crate::protocol::ENVELOPE_V_MINOR,
            room_id: credentials.room_id.clone(),
            seq: 99,
            sender: TEST_DEVICE_ID.to_string(),
            sent_mono_us: monotonic_us(),
            event: ServerEvent::BufferLow {
                position_ms: 9_000,
                buffer_ahead_ms: 0,
            },
        });
        let delivered = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            guest.listen_for_server_event(),
        )
        .await
        .expect("an authenticated peer timed out")
        .expect("event");
        assert_eq!(delivered.seq, 99);

        stranger.close(0u32.into(), b"done");
        guest.wait_idle().await;
        server_task.abort();
    }
}

#[cfg(test)]
mod provider_handshake_tests {
    use super::*;
    #[test]
    fn optional_negotiation_preserves_legacy_local_handshake_and_rejects_incompatible_provider_peer(
    ) {
        let credentials = RoomCredentials::generate();
        let identity = DeviceIdentity::new_ephemeral();
        let authorization =
            HostAuthorization::for_tests(&DeviceIdentity::new_ephemeral().device_id);
        let hello = HelloPayload::local("Guest", &identity);
        let mut legacy_json = serde_json::to_value(&hello).unwrap();
        legacy_json
            .as_object_mut()
            .unwrap()
            .remove("provider_selection_version");
        let legacy: HelloPayload = serde_json::from_value(legacy_json.clone()).unwrap();
        assert_eq!(legacy.provider_selection_version, None);
        let decide = |hello: HelloPayload, authorization: &HostAuthorization| {
            let hash = credentials.join_secret_hash();
            let nonce = "test-provider-negotiation";
            let auth = AuthRequest {
                room_id: credentials.room_id.clone(),
                join_secret_hash: hash.clone(),
                invite_nonce: nonce.into(),
                device_signature: identity.sign_auth_request(&credentials.room_id, &hash, nonce),
            };
            validate_handshake(
                &credentials,
                &AuthReplayGuard::default(),
                hello,
                auth,
                "Host".into(),
                authorization,
            )
        };
        assert!(matches!(
            decide(legacy.clone(), &authorization),
            ServerResponse::AuthAccept(_)
        ));
        let selected = crate::providers::content::parse_content(
            "youtube",
            "https://www.youtube.com/watch?v=abcdefghijk",
        )
        .unwrap();
        authorization
            .provider_room
            .lock()
            .unwrap()
            .publish(
                &credentials.room_id,
                &selected,
                crate::providers::selection::ContentEvidence {
                    title: "Public fixture title".into(),
                    duration_ms: 90_000,
                    player_content_id: Some("abcdefghijk".into()),
                },
            )
            .unwrap();
        assert!(
            matches!(decide(legacy, &authorization), ServerResponse::AuthReject { code } if code == "PROVIDER_SELECTION_VERSION_UNSUPPORTED")
        );
        let mut future = hello.clone();
        future.provider_selection_version = Some(SELECTION_VERSION + 1);
        assert!(
            matches!(decide(future, &authorization), ServerResponse::AuthReject { code } if code == "PROVIDER_SELECTION_VERSION_UNSUPPORTED")
        );
        assert!(matches!(
            decide(hello, &authorization),
            ServerResponse::AuthAccept(_)
        ));
        let mut batch3_peer = legacy_json;
        batch3_peer["provider_selection_version"] = serde_json::json!(1);
        assert!(
            matches!(decide(serde_json::from_value(batch3_peer).unwrap(),&authorization),ServerResponse::AuthReject{code} if code=="PROVIDER_SELECTION_VERSION_UNSUPPORTED")
        );
        let old_accept = serde_json::json!({"session_id":"legacy","room_role":"guest","host_display_name":"Host","host_device_id":authorization.host_device_id});
        assert!(serde_json::from_value::<AuthAccept>(old_accept)
            .unwrap()
            .provider_room
            .is_none());
    }

    /// MP-19 regression: connect without authenticating and hold the
    /// connection open; the host must close it once the auth deadline
    /// expires instead of serving it indefinitely.
    #[tokio::test]
    async fn closes_unauthenticated_connection_after_auth_deadline() {
        let credentials = RoomCredentials::new_for_tests();
        let mut server = QuicServer::bind(
            loopback_bind_addr(),
            credentials,
            "Host".to_string(),
            "0198c3d0-7c55-7f82-9af2-36c9946b2974".to_string(),
        )
        .expect("server");
        server.auth_deadline = Duration::from_millis(300);
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let endpoint = super::make_client_endpoint(fingerprint).expect("endpoint");
        let connection = endpoint
            .connect(addr, "localhost")
            .expect("connect")
            .await
            .expect("tls handshake completes without authenticating");

        // Pre-auth: the peer is connected but has sent nothing. The deadline
        // (300 ms here) is well inside quinn's default no-idle-timeout, so
        // only the watchdog can end this connection.
        let closed = connection.closed().await;
        match closed {
            quinn::ConnectionError::ApplicationClosed(_) => {}
            other => panic!("expected application close from auth watchdog, got {other:?}"),
        }
        server_task.abort();
    }

    /// MP-19 regression: flood the host with more simultaneous connections
    /// than the cap allows; the surplus handshakes must be refused, not
    /// spawned.
    #[tokio::test]
    async fn refuses_connections_beyond_the_concurrency_cap() {
        let credentials = RoomCredentials::new_for_tests();
        let mut server = QuicServer::bind(
            loopback_bind_addr(),
            credentials,
            "Host".to_string(),
            "0198c3d0-7c55-7f82-9af2-36c9946b2974".to_string(),
        )
        .expect("server");
        server.max_connections = 2;
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let mut live = Vec::new();
        let mut connected = 0_usize;
        for _ in 0..4 {
            let endpoint = super::make_client_endpoint(fingerprint.clone()).expect("endpoint");
            match endpoint.connect(addr, "localhost").expect("connect").await {
                // Keep every accepted connection alive for the duration of
                // the loop; dropping one would free a slot for the next.
                Ok(connection) => {
                    connected += 1;
                    live.push(connection);
                }
                // A refused handshake surfaces here as a connect error; both
                // outcomes are acceptable as long as the live count stays
                // under the cap.
                Err(_refused) => {}
            }
        }
        drop(live);

        assert!(
            connected <= 2,
            "expected at most 2 live connections under the cap, got {connected}"
        );
        server_task.abort();
    }

    /// M12: the social frame keeps its shape on the wire — a recommendation
    /// with votes, an episode advance and the opt-in switch survive a JSON
    /// round trip with their camelCase names intact.
    #[test]
    fn social_frames_round_trip_with_their_wire_shape() {
        let recommendation = crate::social::Recommendation::new(
            crate::social::RecommendationInput {
                title: "Arrival".into(),
                year: Some(2016),
                tmdb_id: None,
                source_kind: "localFile".into(),
                media_id: None,
                note: None,
            },
            "device-a",
            "Abhi",
            1_000,
        )
        .expect("valid recommendation");
        let request = ClientRequest::SocialSync {
            seq: 7,
            sender: "device-a".into(),
            snapshot: crate::social::SocialSnapshot {
                recommendations: vec![recommendation],
                ..Default::default()
            },
        };
        let encoded = serde_json::to_string(&request).expect("serializes");
        assert!(encoded.contains("\"SocialSync\""));
        assert!(encoded.contains("recommendations"));
        let decoded: ClientRequest = serde_json::from_str(&encoded).expect("round trip");
        match decoded {
            ClientRequest::SocialSync { snapshot, .. } => {
                assert_eq!(snapshot.recommendations.len(), 1);
                assert_eq!(snapshot.recommendations[0].title, "Arrival");
            }
            other => panic!("expected a SocialSync, got {other:?}"),
        }

        let advance = ServerEvent::EpisodeAdvance {
            playlist_id: "playlist-1".into(),
            episode_id: "episode-2".into(),
            ordinal: 2,
            from_episode_id: Some("episode-1".into()),
            source: None,
            transition_id: Some("playlist-1:episode-2:1".into()),
        };
        let encoded = serde_json::to_string(&advance).expect("serializes");
        let decoded: ServerEvent = serde_json::from_str(&encoded).expect("round trip");
        match decoded {
            ServerEvent::EpisodeAdvance { ordinal, .. } => assert_eq!(ordinal, 2),
            other => panic!("expected an EpisodeAdvance, got {other:?}"),
        }
    }

    /// M20B follow-up: a guest can read the exact rendition the room is
    /// deciding on, by media id, while the original file still serves — and
    /// once the offer is withdrawn a named request can only get the original,
    /// which the guest's own check then refuses.
    #[tokio::test]
    async fn a_guest_reads_the_offered_rendition_without_the_original_leaving() {
        const HOST_DEVICE_ID: &str = "0198c3d0-7c55-7f82-9af2-36c9946b2974";
        let guest_identity =
            DeviceIdentity::from_seed_for_tests("0198c3d0-7c55-7f82-9af2-36c9946b2975", [9; 32]);
        let dir = std::env::temp_dir().join(format!(
            "mp-quic-rendition-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let original_path = dir.join("original.mp4");
        let rendition_path = dir.join("rendition-720p.mp4");
        std::fs::write(&original_path, b"original-file-bytes-for-the-room").unwrap();
        std::fs::write(&rendition_path, b"lighter-rendition-bytes-720p").unwrap();
        let original = crate::media::manifest::build_manifest(&original_path).unwrap();
        let rendition = crate::media::manifest::build_manifest(&rendition_path).unwrap();

        let credentials = RoomCredentials::new_for_tests();
        let server = QuicServer::bind(
            loopback_bind_addr(),
            credentials.clone(),
            "Host".to_string(),
            HOST_DEVICE_ID.to_string(),
        )
        .expect("server");
        server.set_local_media(Some(original_path.display().to_string()));
        let rendition_handle = server.rendition_handle();
        *rendition_handle.lock().unwrap() = Some(PreparedRenditionMedia {
            media_id: rendition.media_id.clone(),
            path: rendition_path.display().to_string(),
        });
        let addr = server.local_addr().expect("addr");
        let fingerprint = server.certificate_fingerprint();
        let server_task = tokio::spawn(server.run(None));

        let (client, _) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            guest_identity,
            "Test Guest".to_string(),
        )
        .await
        .expect("client");

        let active = client
            .fetch_local_media_manifest()
            .await
            .expect("active manifest");
        assert_eq!(active.media_id, original.media_id);

        let offered = client
            .fetch_local_media_manifest_for(Some(&rendition.media_id))
            .await
            .expect("offered rendition manifest");
        assert_eq!(
            offered.media_id, rendition.media_id,
            "the guest reads the exact announced rendition"
        );
        let chunk = client
            .fetch_local_media_chunk(&offered.media_id, 0)
            .await
            .expect("rendition chunk");
        assert_eq!(
            chunk.media_id, rendition.media_id,
            "the bytes served under the rendition id are the rendition's"
        );

        // The original keeps serving under its own id for every other guest.
        let active_chunk = client
            .fetch_local_media_chunk(&original.media_id, 0)
            .await
            .expect("active chunk");
        assert_eq!(active_chunk.media_id, original.media_id);

        // Withdrawn renditions do not relabel the original. A consumer must
        // explicitly reselect the canonical source and validate its own ID.
        *rendition_handle.lock().unwrap() = None;
        assert!(client
            .fetch_local_media_manifest_for(Some(&rendition.media_id))
            .await
            .is_err());
        assert!(client
            .fetch_local_media_chunk(&rendition.media_id, 0)
            .await
            .is_err());
        let late = client
            .fetch_local_media_manifest()
            .await
            .expect("explicitly reselect active original");
        assert_eq!(late.media_id, original.media_id);
        let original_again = client
            .fetch_local_media_chunk(&late.media_id, 0)
            .await
            .expect("reselected bytes");
        assert_eq!(original_again.payload, active_chunk.payload); // genuinely the original movie

        let refused = crate::playback::rendition::verify_guest_rendition(
            crate::playback::rendition::GuestSwitchCheck {
                announced: &crate::playback::rendition::RenditionAnnouncement {
                    switch_id: "switch-1".into(),
                    media_id: rendition.media_id.clone(),
                    source_media_id: original.media_id.clone(),
                    height: 720,
                    duration_ms: 60_000,
                    position_ms: 1_000,
                    was_playing: true,
                    room_generation: 1,
                },
                room_generation: 1,
                current_media_id: Some(original.media_id.as_str()),
                manifest: &late,
                height_supported: true,
            },
        );
        assert!(refused
            .unwrap_err()
            .starts_with(crate::playback::rendition::FAILURE_WRONG_RENDITION));

        // In-place edit with unchanged filename and length: an old named
        // request must never return replacement bytes relabelled as original.
        let mut edited = active_chunk.payload.clone();
        edited.reverse();
        assert_ne!(edited, active_chunk.payload);
        std::fs::write(&original_path, &edited).unwrap();
        assert!(client
            .fetch_local_media_chunk(&original.media_id, 0)
            .await
            .is_err());
        assert!(client
            .fetch_local_media_manifest_for(Some(&original.media_id))
            .await
            .is_err());
        let fresh = client.fetch_local_media_manifest().await.unwrap();
        assert_ne!(fresh.media_id, original.media_id);
        let returned = client
            .fetch_local_media_chunk(&fresh.media_id, 0)
            .await
            .unwrap();
        assert_eq!(returned.payload, edited);
        eprintln!("M41E actual QUIC same-path same-length edit refused the old identity; new manifest and exact bytes matched");
        client.wait_idle().await;
        server_task.abort();
        std::fs::remove_dir_all(&dir).ok();
    }
}
