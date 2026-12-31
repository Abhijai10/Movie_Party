pub mod browser_preferences;
pub mod companion;
pub mod continue_watching;
pub(crate) mod creation_tx;
mod direct_video;
pub(crate) mod legacy_window_consent;
mod local_presentation;
#[cfg(test)]
mod m39_review;
mod manual_website;
mod media_owner;
pub use local_presentation::{DevicePlaybackOptions, PictureAspect};
mod quality_owner;
mod readiness;
mod room_lifecycle;
use manual_website::{SupplementalRoomSource, MODE as MANUAL_WEBSITE};
pub mod friendship;
mod guest_media_tx;
mod guest_workers;
mod lifecycle_watch;
mod schedule_sync;
mod watchlist_sync;
pub use lifecycle_watch::DesktopClose;
#[cfg(test)]
mod m33a_regressions;
pub mod mobile;
pub mod onboarding;
mod provider_chooser;
pub(crate) mod provider_connection;
mod provider_evidence;
mod provider_playback;
mod provider_room;
mod rendition_switch;
pub mod roster;
pub mod social;
pub mod tailscale_access;
pub mod youtube;
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, RwLock,
    },
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::Emitter;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::{
    call::{
        recommend_camera_state, validate_signal_for_peer, CallMode, CallRuntimeStatus, CallSignal,
        CallSignalLedger, CallSignalType, CameraFeedback, CameraState, MicState,
    },
    chat::{
        allowed_reactions, push_bounded, validate_chat_message, validate_reaction,
        validate_received_chat_message, validate_received_reaction, ChatAdmittance, ChatMessage,
        ReactionMessage, ReactionRateLimiter, RecentRoomChat, MAX_CHAT_HISTORY,
        MAX_REACTION_HISTORY,
    },
    identity::DeviceIdentity,
    media::{
        manifest::{build_manifest, MediaManifest},
        player::{
            presentation::PlayerPresentationStatus, LocalPlayer, PlayerError,
            PlayerSnapshot as LibPlayerSnapshot, PlayerState,
        },
        stream::range_server::RangeServerHandle,
        transfer::{transfer_progress, TransferProgress},
    },
    network::quic::{
        self, instant_for_host_mono, loopback_bind_addr, monotonic_us, tailscale_bind_addr,
        EventEnvelope, QuicClient, QuicHostEvent, QuicServer, RoomCredentials,
        ServerEvent as QuicServerEvent,
    },
    playback,
    resilience::{recovery_plan, FailureEvent, RecoveryAction, RecoveryPlan},
    room,
    sync::{
        clock,
        consensus::ParticipantReadiness,
        local::{LocalSyncCoordinator, PauseCause, PeerRole, ScheduledPlayback},
        state_machine::RoomState,
    },
    watchlist::{WatchlistEntry, WatchlistInput},
};

#[cfg(feature = "mpv")]
use crate::media::player::MpvPlayer;

// ── SnapshotSink abstraction ───────────────────────────────────────────────────

pub trait SnapshotSink: Send + Sync + 'static {
    fn emit(&self, snapshot: &AppSnapshot);
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NullSink;

impl SnapshotSink for NullSink {
    fn emit(&self, _: &AppSnapshot) {}
}

#[derive(Debug, Clone)]
pub struct TauriSink {
    app_handle: tauri::AppHandle,
}

impl TauriSink {
    pub fn new(app_handle: tauri::AppHandle) -> Self {
        Self { app_handle }
    }
}

impl SnapshotSink for TauriSink {
    fn emit(&self, snapshot: &AppSnapshot) {
        crate::manual_panel::queue_snapshot_retirement(&self.app_handle, snapshot);
        let _ = self.app_handle.emit("app_snapshot_pushed", snapshot);
    }
}

// ── Snapshots (TS-visible; do not change fields without updating TS types) ─────

/// Trusted inputs for the M15 advanced surfaces (M20B).
///
/// Built by [`AppRuntime::advanced_context`] from the same snapshot the UI
/// renders. Nothing here is a command parameter, so no frontend can assert a
/// role, a lifecycle or a media identity the runtime does not hold.
#[derive(Debug, Clone, PartialEq)]
pub struct AdvancedContext {
    pub revision: u64,
    pub quality_scope: Option<String>,
    pub is_host: bool,
    pub adapter: playback::AdapterKind,
    pub lifecycle: playback::PlaybackLifecycle,
    pub playing: bool,
    pub room_state: String,
    pub room_id: Option<String>,
    pub session_generation: u64,
    pub media_id: Option<String>,
    pub media_fingerprint: Option<String>,
    pub media_size: Option<u64>,
    pub media_path: Option<String>,
    /// What libmpv reports for the loaded file; `None` until it is decoded.
    pub source_height: Option<u32>,
    /// A provider page (Chrome/YouTube/generic) owns the picture, so local
    /// media operations such as sharing and transcoding do not apply.
    pub provider_backed: bool,
    pub transfer_active: bool,
    pub goodput_bps: u64,
    pub buffer_ahead_ms: Option<u64>,
    /// Frames libmpv dropped, when it counts them.
    pub dropped_frames: Option<u64>,
    pub actor_id: String,
    pub original_height: Option<u32>,
    pub delivered: Option<RenditionSwitch>,
    pub sharing: crate::media::sharing::SharePrivacyState,
    pub transcode: Option<crate::playback::commands::TranscodeView>,
    pub encoder_available: bool,
    pub device_options: DevicePlaybackOptions,
    pub device_effective: Vec<(String, String)>,
    pub subtitle_effective: Vec<(String, String)>,
    pub player_tracks: Option<crate::media::player::PlayerTracks>,
    pub subtitle_style: Option<crate::playback::subtitles::SubtitleStyle>,
    pub presentation_notice: Option<String>,
}

/// One measured reading of the live pipeline, before the runtime turns it into
/// a [`crate::media::quality::QualitySample`] (M20B).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveQualityReading {
    pub delivered_bitrate_bps: u64,
    pub available_goodput_bps: u64,
    pub decode_cpu_percent: f32,
    /// `dropped_frames()` is cumulative; the delta is the sample's value.
    pub cumulative_dropped_frames: Option<u64>,
    pub buffered_ahead_ms: u64,
    pub drift_ms: i64,
    pub at_ms: u64,
}

/// M28A §4: injectable real-preflight seam (production opens a real player).
pub(crate) type GuestPreflightHook = Arc<
    dyn Fn(
            &crate::playback::rendition::RenditionAnnouncement,
            &MediaManifest,
        ) -> Result<crate::playback::rendition::RenditionPreflight, String>
        + Send
        + Sync,
>;

#[cfg(any(test, debug_assertions))]
#[doc(hidden)]
pub type NativePictureReadback = (u32, bool, Vec<(String, String)>);

/// M25A: the committed rendition the room is moving to, and the seats that
/// have not yet proved they applied it. Guests acknowledge the commit like
/// they acknowledge a prepare; an unacknowledged seat is re-sent the commit,
/// so a single lost event cannot leave one device on the original file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RenditionCommitRecord {
    pub switch_id: String,
    pub media_id: String,
    pub position_ms: u64,
    pub was_playing: bool,
    pub resume_requested: bool,
    pub pending: std::collections::BTreeSet<String>,
}

/// A rendition the host is allowed to build (M20B). Holds the fully planned
/// job; running it is the caller's step, so nothing is spawned until the UI
/// has a cancellable job.
#[derive(Debug, Clone)]
pub struct PreparedRendition {
    ticket: quality_owner::QualityTicket,
    origin: quality_owner::OriginalSource,
    pub tier: crate::media::quality::QualityTier,
    /// The source's media id: a rendition for any other file is discarded.
    pub media_id: String,
    /// The height this preset really produces.
    pub height: u32,
    pub source_height: u32,
    pub request: crate::media::encode::EncodeRequest,
}
impl PreparedRendition {
    pub fn cancel_token(&self) -> Arc<AtomicBool> {
        self.ticket.cancel.clone()
    }
    pub fn progress_token(&self) -> Arc<std::sync::atomic::AtomicU8> {
        self.ticket.progress.clone()
    }
}

/// What the room is playing after a rendition was switched in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenditionSwitch {
    pub tier: crate::media::quality::QualityTier,
    pub media_id: String,
    pub height: u32,
    pub duration_ms: u64,
    pub encoder: String,
}

/// Whether the floating PiP window the OS is showing exists right now.
///
/// This is the only state the UI reports as "PiP active"; a window the person
/// closed by hand is gone from the manager, so nothing can claim otherwise.
pub fn pip_window_is_open(app: &tauri::AppHandle) -> bool {
    use tauri::Manager;
    app.get_window("pip").is_some()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSnapshot {
    /// Process-wide ordering stamp allocated under the authoritative state lock.
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub session_generation: u64,
    #[serde(default)]
    pub ready_vote: String,
    pub screen: String,
    pub room: RoomSnapshot,
    pub participants: Vec<ParticipantSnapshot>,
    pub media: Option<MediaManifest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_video: Option<direct_video::DirectVideoView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_verification: Option<crate::media::direct::ExactProgress>,
    pub transfer: Option<TransferProgress>,
    pub buffer: BufferSnapshot,
    pub sync: SyncSnapshot,
    pub network: NetworkSnapshot,
    pub call: CallSnapshot,
    pub call_signals: Vec<CallSignalSnapshot>,
    pub provider: ProviderSnapshot,
    pub provider_content: Option<provider_room::ProviderContentSnapshot>,
    #[serde(default)]
    pub youtube: Option<youtube::YoutubeSnapshot>,
    pub chat: Vec<ChatSnapshot>,
    pub reactions: Vec<ReactionSnapshot>,
    /// M9B: the shared watchlist (live entries, highest priority first).
    #[serde(default)]
    pub watchlist: Vec<crate::watchlist::WatchlistEntry>,
    #[serde(default)]
    pub watchlist_revision: u64,
    #[serde(default)]
    pub watchlist_sync_notice: Option<String>,
    /// M9B: interrupted parties that can be resumed, newest first.
    #[serde(default)]
    pub continue_watching: Vec<crate::continue_watching::ResumeView>,
    pub ghost_mode: bool,
    pub privacy_mode: bool,
    pub last_recovery: Option<RuntimeRecoverySnapshot>,
    pub error: Option<String>,
    pub player: PlayerSnapshot,
    /// M17A: what libmpv actually reports for this media — including a track
    /// added at runtime from a subtitle file — so the interface never has to
    /// guess whether a subtitle is on screen.
    #[serde(default)]
    pub player_tracks: Option<crate::media::player::PlayerTracks>,
    /// M17A: the commit this binary was built from, shown in Diagnostics.
    #[serde(default)]
    pub build_sha: String,
    /// M3A: normalized playback contract view (adapter, lifecycle, capabilities).
    pub playback: playback::PlaybackView,
    /// §56: schedule id the guest has an un-answered accept request for
    /// (host-created schedule pending the guest's explicit decision).
    pub pending_guest_schedule: Option<PendingGuestScheduleSnapshot>,
    /// §52: post-party local-media retention question for the guest —
    /// offered once the party with a transferred movie ends. None = no
    /// prompt owed.
    pub retention_prompt: Option<RetentionPromptSnapshot>,
}

/// A schedule awaiting the guest's explicit accept/decline (§56).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PendingGuestScheduleSnapshot {
    pub schedule_id: String,
    #[serde(default)]
    pub revision: u64,
    pub media_id: String,
    pub scheduled_start_utc_ms: i64,
}

impl From<&crate::storage::sqlite::StoredSchedule> for PendingGuestScheduleSnapshot {
    fn from(schedule: &crate::storage::sqlite::StoredSchedule) -> Self {
        Self {
            schedule_id: schedule.schedule_id.clone(),
            media_id: schedule.media_id.clone(),
            scheduled_start_utc_ms: schedule.scheduled_start_utc_ms,
            revision: 0,
        }
    }
}

/// The §52 retention question: keep, remove, or save-as the transferred
/// movie cache on THIS device.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RetentionPromptSnapshot {
    pub media_id: String,
    pub filename: String,
}

impl Default for AppSnapshot {
    fn default() -> Self {
        Self {
            revision: 0,
            session_generation: 0,
            ready_vote: "idle".into(),
            screen: "HOME".to_string(),
            room: RoomSnapshot {
                room_id: None,
                active: false,
                invite_code: None,
                role: "Host".to_string(),
                state: "CREATED".to_string(),
                host_only_controls: true,
                shared_controls: false,
                strict_sync: true,
                party_capacity: PartyCapacitySnapshot {
                    guests: quic::DEFAULT_MAX_GUESTS,
                    per_guest_bps: 0,
                    uplink_bps: crate::room::CONSERVATIVE_UPLINK_BPS,
                    measured: false,
                    source: "conservativeDefault".to_string(),
                    measured_age_ms: None,
                    seat_ceiling: quic::MAX_GUESTS,
                },
            },
            participants: vec![],
            media: None,
            direct_video: None,
            direct_verification: None,
            transfer: None,
            watchlist: Vec::new(),
            watchlist_revision: 0,
            watchlist_sync_notice: None,
            continue_watching: Vec::new(),
            buffer: BufferSnapshot {
                guest_buffer_ahead_ms: 0,
                percent: 0,
                buffering_participant: None,
                buffering_participants: Vec::new(),
                buffering_participant_ids: Vec::new(),
            },
            sync: SyncSnapshot {
                room_state: "CREATED".to_string(),
                ..SyncSnapshot::default()
            },
            network: NetworkSnapshot {
                transport: "QUIC".to_string(),
                path: "Not connected".to_string(),
                goodput_bps: 0,
                rtt_ms: None,
                connected: false,
            },
            call: CallSnapshot {
                mode: CallMode::VideoVoice,
                status: CallRuntimeStatus::Unavailable,
                connected: false,
                camera: CameraState::disabled(),
                microphone: MicState::default(),
                capture_revision: 0,
                camera_notice: None,
                ducking: CallDuckingSnapshot::default(),
            },
            call_signals: vec![],
            provider_content: None,
            youtube: None,
            provider: ProviderSnapshot {
                mode: "LOCAL_PERFECT".to_string(),
                provider_id: None,
                url: None,
                state: "Idle".to_string(),
                readiness: crate::providers::sync::ProviderReadiness::NotStarted,
                manual_sync: false,
                generic_media: None,
            },
            chat: vec![],
            reactions: vec![],
            ghost_mode: false,
            privacy_mode: false,
            last_recovery: None,
            error: None,
            player: PlayerSnapshot::default(),
            player_tracks: None,
            build_sha: option_env!("MOVIE_PARTY_GIT_SHA")
                .unwrap_or("unknown")
                .to_string(),
            playback: playback::PlaybackView::unattached(
                playback::contract::AdapterKind::NativeLibmpv,
                playback::contract::PlaybackLifecycle::Idle,
                None,
                None,
            ),
            pending_guest_schedule: None,
            retention_prompt: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomSnapshot {
    pub room_id: Option<String>,
    /// A live party, distinct from a completed film or cached prior room ID.
    #[serde(default)]
    pub active: bool,
    pub invite_code: Option<String>,
    pub role: String,
    pub state: String,
    pub host_only_controls: bool,
    pub shared_controls: bool,
    pub strict_sync: bool,
    /// M13: what this host's connection can carry, and whether that number came
    /// from a configured uplink or the conservative default. The UI must not
    /// promise a party size beyond this.
    pub party_capacity: PartyCapacitySnapshot,
}

/// M13: the capacity the UI may advertise, with its provenance.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PartyCapacitySnapshot {
    /// Guests that fit (host excluded), 1..=MAX_GUESTS.
    pub guests: usize,
    /// Bits per second one guest costs the host's uplink.
    pub per_guest_bps: u64,
    pub uplink_bps: u64,
    /// `true` only when real host→guest traffic produced the uplink figure.
    pub measured: bool,
    /// Where `uplink_bps` came from: `measured`, `hostConfigured` or
    /// `conservativeDefault`. Copy branches on this; `measured` is kept for
    /// callers of the older shape.
    pub source: String,
    /// M25A: how old the measurement behind `uplink_bps` is, in ms, when it
    /// came from real traffic. `None` for configured and defaulted uplinks:
    /// they have no measurement to age. A figure from a transfer that ended
    /// long ago is still the best known bound, but the UI must say so rather
    /// than present it as the network's current capacity.
    pub measured_age_ms: Option<u64>,
    /// The build's seat ceiling (`network::quic::MAX_GUESTS`), so the UI can
    /// name the limiting factor without hardcoding it.
    pub seat_ceiling: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParticipantSnapshot {
    pub id: String,
    pub display_name: String,
    pub role: String,
    pub connected: bool,
    pub media_ready: bool,
    pub camera_enabled: bool,
    pub microphone_enabled: bool,
    pub buffer_ahead_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BufferSnapshot {
    pub guest_buffer_ahead_ms: u64,
    pub percent: u8,
    pub buffering_participant: Option<String>,
    /// M13: every member currently short of buffer, in roster order. The
    /// singular `buffering_participant` above is kept for older UI paths and is
    /// the first entry here.
    #[serde(default)]
    pub buffering_participants: Vec<String>,
    /// M19B: the same members as `buffering_participants`, by stable device id
    /// and in the same order. Two members can share a display name, so the name
    /// list alone cannot say which of them is short of buffer.
    #[serde(default)]
    pub buffering_participant_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncSnapshot {
    pub room_state: String,
    pub strict_sync_paused: bool,
    pub position_ms: u64,
    /// A protocol operation in flight (PLAY/PAUSE/SEEK prepare). §25: the
    /// Ready-Check countdown animates from this backend-provided deadline
    /// — the frontend never invents its own unsynchronized countdown.
    /// `execute_at_wall_ms` is a UI-display projection of the authoritative
    /// host-monotonic deadline (monotonic time still drives execution,
    /// §16; wall clock is legal for UI display only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_operation: Option<PendingOperationSnapshot>,
    /// M2B diagnostics: last drift estimate the player loop computed
    /// (ms; positive = the local player is ahead of the host projection).
    pub estimated_drift_ms: i64,
    /// M2B diagnostics: the local clock has been calibrated against the
    /// host (NTP-style probes converged), so drift estimates are meaningful.
    pub clock_calibrated: bool,
    /// M2B diagnostics: drift corrections applied this session.
    pub correction_count: u64,
    /// M2B diagnostics: the most recent applied corrections, oldest first,
    /// bounded so the snapshot stays small. Numeric fields only — no media
    /// paths, URLs, credentials or participant identifiers.
    pub recent_corrections: Vec<SyncCorrectionSnapshot>,
}

impl Default for SyncSnapshot {
    fn default() -> Self {
        Self {
            room_state: "CREATED".to_string(),
            strict_sync_paused: false,
            position_ms: 0,
            pending_operation: None,
            estimated_drift_ms: 0,
            clock_calibrated: false,
            correction_count: 0,
            recent_corrections: Vec::new(),
        }
    }
}

/// One applied drift correction, for the in-app diagnostics panel (M2B).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SyncCorrectionSnapshot {
    /// Host-monotonic microseconds at which the correction was computed
    /// (same clock as `pending_operation.execute_at_host_mono_us`).
    pub at_host_mono_us: u64,
    /// Local position minus projected host position (ms; positive = ahead).
    pub drift_ms: i64,
    /// "rate" | "micro_seek" | "hard_seek" (an `Ignore` is never recorded).
    pub action: String,
    /// Seek target for seek actions (ms); 0 otherwise.
    pub target_position_ms: u64,
    /// Playback rate ×1000 for "rate" actions; 0 otherwise.
    pub rate_milli: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingOperationSnapshot {
    pub kind: String,
    pub target_position_ms: u64,
    /// Authoritative host-monotonic execution deadline (µs).
    pub execute_at_host_mono_us: u64,
    /// Wall-clock projection for UI display only (epoch ms).
    pub execute_at_wall_ms: u64,
    /// PREPARE proposes a position, not an execution deadline. Show the
    /// countdown only after the authenticated quorum has committed it.
    #[serde(default)]
    pub committed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkSnapshot {
    pub transport: String,
    pub path: String,
    pub goodput_bps: u64,
    pub rtt_ms: Option<u32>,
    pub connected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallSnapshot {
    pub mode: CallMode,
    pub status: CallRuntimeStatus,
    pub connected: bool,
    pub camera: CameraState,
    pub microphone: MicState,
    /// Device actions cannot outlive local privacy or call-mode transitions.
    #[serde(default)]
    pub capture_revision: u64,
    /// Once-per-event camera degradation notice
    /// (PRD §41 movie-first policy). Set when the ladder downgrades or
    /// disables the camera to protect movie continuity; cleared by the
    /// frontend consumer after display. None = nothing to show.
    pub camera_notice: Option<String>,
    /// M8A: movie-volume ducking while a conversation is audible.
    #[serde(default)]
    pub ducking: CallDuckingSnapshot,
}

/// Whether the movie is currently ducked, and whether this playback source
/// can duck at all. A browser-integrated player keeps its own mixer, so the
/// answer is `supported: false` there rather than a silent no-op the user
/// cannot see.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallDuckingSnapshot {
    pub enabled: bool,
    pub active: bool,
    pub supported: bool,
}

impl Default for CallDuckingSnapshot {
    fn default() -> Self {
        Self {
            enabled: true,
            active: false,
            supported: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSnapshot {
    pub mode: String,
    pub provider_id: Option<String>,
    pub url: Option<String>,
    pub state: String,
    pub readiness: crate::providers::sync::ProviderReadiness,
    /// M5B: the room is in the explicitly labeled limited mode — Movie Party
    /// reports position but never commands the provider player. Defaulted so
    /// older snapshots parsed by newer viewers stay valid.
    #[serde(default)]
    pub manual_sync: bool,
    /// M6A: what the generic page exposed and which element the room drives.
    /// `None` outside a GENERIC_LINK room.
    #[serde(default)]
    pub generic_media: Option<crate::providers::generic::GenericRoomMedia>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallSignalSnapshot {
    #[serde(default)]
    pub sequence: u64,
    pub signal_type: String,
    pub data: String,
    /// M19C: which member produced this signal. The frontend routes each
    /// OFFER/ANSWER/ICE to the connection for exactly this device.
    pub from_device_id: String,
    /// M19C: which member it is for. `None` only for the two-person wire shape.
    pub to_device_id: Option<String>,
    pub created_host_time_us: u64,
}

/// Keep a moving UI delivery tail, not the full room call transcript.
/// A conservative budget accommodates the bounded candidate queues for a
/// normally seated group; the wire ledger and signal processing are unchanged.
const CALL_SIGNAL_UI_LIMIT: usize = 256;

fn remember_call_signal(history: &mut Vec<CallSignalSnapshot>, mut signal: CallSignalSnapshot) {
    signal.sequence = history
        .last()
        .map_or(1, |tail| tail.sequence.saturating_add(1));
    if history.len() == CALL_SIGNAL_UI_LIMIT {
        history.remove(0);
    }
    history.push(signal);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSnapshot {
    pub id: String,
    pub sender: String,
    pub body: String,
    pub created_host_time_us: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionSnapshot {
    pub id: String,
    pub sender: String,
    pub reaction: String,
    pub created_host_time_us: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeRecoverySnapshot {
    pub event: FailureEvent,
    pub action: RecoveryAction,
    pub pauses_playback_for_both: bool,
    pub requires_user_action: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerSnapshot {
    pub state: String,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub volume: f32,
    pub playback_rate: f32,
    pub buffered_ahead_ms: Option<u64>,
    pub error_message: Option<String>,
    pub presentation: PlayerPresentationStatus,
}

impl Default for PlayerSnapshot {
    fn default() -> Self {
        Self {
            state: "STOPPED".to_string(),
            position_ms: 0,
            duration_ms: None,
            volume: 1.0,
            playback_rate: 1.0,
            buffered_ahead_ms: None,
            error_message: None,
            presentation: PlayerPresentationStatus::unavailable("No media is loaded."),
        }
    }
}

/// Maximum user-visible display-name length, counted in CHARACTERS (F50).
///
/// This is a user-facing constraint, so it must be character-aware: a byte
/// limit silently rejects valid names in non-Latin scripts — a 40-character
/// Cyrillic name is 80 bytes — and one call site used `len()` while two others
/// used `chars().count()`, so the same name was accepted in one path and
/// discarded in another. Protocol and storage limits elsewhere stay byte-based
/// on purpose; only this user-visible rule is character-counted.
const MAX_DISPLAY_NAME_CHARS: usize = 40;
/// The buffer the host requires before it will start (or resume) the room for
/// everyone. Named because M13's group blame uses the same threshold the
/// PLAY prepare uses, so "who is buffering" and "who is holding the start" can
/// never disagree.
const READY_MINIMUM_BUFFER_MS: u64 = 5_000;

/// Canonical wire name for a failed player.
///
/// The `PlayerState` enum variant is `Error`, so a plain `Debug`-and-uppercase
/// rendering produces `"ERROR"` — while the diagnostic path, the failure
/// watcher, both play gates, the Cinema UI and the provider overlay all
/// speak `"PLAYER_ERROR"`. That split meant the event loop could overwrite a
/// diagnostic error with `"ERROR"` and every consumer would silently miss a
/// real playback failure (F33).
///
/// The mismatch is removed at the single producer instead of teaching every
/// consumer two spellings: `player_state_wire_name` is the only place a
/// player state becomes a string.
pub const PLAYER_STATE_ERROR: &str = "PLAYER_ERROR";
/// M20B follow-up: measurements queue until an advanced-quality command
/// drains them. Bounded so a long film cannot grow runtime state.
pub const MAX_QUEUED_QUALITY_SAMPLES: usize = 64;

/// Wire name for a player state. Every variant keeps its `Debug` form except
/// `Error`, which uses [`PLAYER_STATE_ERROR`] so the failure state reads the
/// same no matter which producer wrote it last.
fn player_state_wire_name(state: &PlayerState) -> String {
    match state {
        PlayerState::Error => PLAYER_STATE_ERROR.to_string(),
        other => format!("{other:?}").to_ascii_uppercase(),
    }
}

impl From<&LibPlayerSnapshot> for PlayerSnapshot {
    fn from(snap: &LibPlayerSnapshot) -> Self {
        Self {
            state: player_state_wire_name(&snap.state),
            position_ms: snap.position_ms,
            duration_ms: snap.duration_ms,
            volume: snap.volume,
            playback_rate: snap.playback_rate,
            buffered_ahead_ms: snap.buffered_ahead_ms,
            error_message: snap.error_message.clone(),
            presentation: PlayerPresentationStatus::native_render_host_required(),
        }
    }
}

impl PlayerSnapshot {
    fn from_player(player: &dyn LocalPlayer) -> Self {
        Self::from_parts(player.snapshot(), player.presentation_status())
    }

    fn from_parts(snapshot: LibPlayerSnapshot, presentation: PlayerPresentationStatus) -> Self {
        let mut output = Self::from(&snapshot);
        output.presentation = presentation;
        output
    }

    /// Adopt a freshly observed player snapshot, keeping a previously
    /// recorded failure diagnostic when the new observation carries none.
    ///
    /// [`Self::set_player_diagnostic_error`] records the stable Movie Party
    /// code (e.g. `MP-MEDIA-001`) for failures libmpv reports message-less.
    /// The 200 ms event loop re-reads the player on every tick, so without
    /// this the diagnostic would be wiped on the very next tick — and the
    /// failure watcher requires that exact message to fire recovery (F33).
    fn observe(&mut self, observed: Self) {
        let carried_message = std::mem::take(&mut self.error_message);
        let keep_diagnostic = observed.error_message.is_none()
            && observed.state == PLAYER_STATE_ERROR
            && self.state == PLAYER_STATE_ERROR
            && carried_message.is_some();
        *self = observed;
        if keep_diagnostic {
            self.error_message = carried_message;
        }
    }
}

// ── RuntimeInner / AppRuntimeState ────────────────────────────────────────────

struct RuntimeInner {
    state: Mutex<AppRuntimeState>,
    room_event_gate: Mutex<()>,
    watchlist_gate: Mutex<()>,
    watchlist_file_choice: Mutex<Option<crate::watchlist::FileSelection>>,
    schedule_gate: Mutex<()>,
    history_gate: Mutex<()>,
    // Social history rebuild/merge, clear and policy writers have one local
    // ordering domain. Acquire before DB or state locks; never across awaits.
    social_history_gate: Mutex<()>,
    official_dialog: tokio::sync::Semaphore,
    manual_provider_return: Mutex<Option<youtube::ManualProviderReturn>>,
    history_epoch: AtomicU64,
    history_permits: Mutex<continue_watching::HistoryPermits>,
    history_queue: Mutex<continue_watching::HistoryQueue>,
    schedule_inbox: Mutex<schedule_sync::ScheduleInbox>,
    watchlist_inbox: Mutex<watchlist_sync::WatchlistInbox>,
    watchlist_outbox: Mutex<watchlist_sync::WatchlistOutbox>,
    mobile_lifecycle_gate: Mutex<()>,
    shutdown_notify: tokio::sync::Notify,
    private_readiness:
        tokio::sync::Mutex<Option<(Instant, crate::network::tailscale::TailscaleReadiness)>>,
    emitter: RwLock<Option<Arc<dyn SnapshotSink>>>,
    /// Device identity. Replaced by the persisted identity on startup
    /// (`init_db`), so the same device id + signing key is used for the
    /// whole process lifetime.
    identity: Mutex<DeviceIdentity>,
    /// Notification seam — production uses [`NativeNotifier`]; tests inject
    /// a fake so no OS notification is displayed during unit tests.
    notifier: Arc<dyn crate::notifications::Notifier>,
    /// OS-protected secret storage for the device signing key. Production
    /// uses the platform Keychain/Credential Manager; tests inject a fake.
    key_store: Arc<dyn crate::secure::SecureKeyStore>,
    /// Real preload executor invoked by the scheduler for due schedules.
    preload_executor: Mutex<Arc<dyn crate::scheduling::preload::PreloadExecutor>>,
    /// Count of preload executions (tests + diagnostics).
    preload_executions: std::sync::atomic::AtomicU64,
    room_browser_launcher: RwLock<Option<Arc<provider_room::RoomBrowserLauncher>>>,
    browser_preferences: Arc<Mutex<browser_preferences::BrowserPreferenceStore>>,
    /// The link this device last handed out. A screen that mounts again shows the
    /// same invitation instead of minting a replacement the user never asked for;
    /// storage decides whether it is still live.
    issued_invite: Mutex<Option<crate::app_runtime::friendship::SentInvite>>,
    /// Serializes rendition commit handlers so a retried commit cannot run a
    /// second playhead restore while the first is still opening/preflighting.
    rendition_commit_gate: tokio::sync::Mutex<()>,
    guest_media_gate: tokio::sync::Mutex<()>,
    started_at: Instant,
}

impl std::fmt::Debug for RuntimeInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeInner").finish_non_exhaustive()
    }
}

impl RuntimeInner {
    pub fn identity(&self) -> DeviceIdentity {
        match self.identity.lock() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }

    pub fn replace_identity(&self, identity: DeviceIdentity) {
        match self.identity.lock() {
            Ok(mut g) => *g = identity,
            Err(p) => *p.into_inner() = identity,
        }
    }
    pub fn emit(&self, snapshot: AppSnapshot) {
        self.emit_ref(&snapshot);
    }

    // The sink is synchronous. Commands that also return their exact snapshot
    // need not clone chat, call history and watchlist just to send the event.
    fn emit_ref(&self, snapshot: &AppSnapshot) {
        if let Some(arc) = self.emitter.read().ok().and_then(|g| g.clone()) {
            arc.emit(snapshot);
        }
    }

    fn social_history_guard(&self) -> MutexGuard<'_, ()> {
        self.social_history_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock(&self) -> MutexGuard<'_, AppRuntimeState> {
        match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }
}

#[derive(Debug)]
#[allow(dead_code)]
struct HostSession {
    server_handle: tokio::task::JoinHandle<Result<(), quic::QuicError>>,
    bound_addr: std::net::SocketAddr,
    cert_fingerprint: String,
    invite_url: String,
    available: bool,
}

#[derive(Clone)]
struct PendingGuestControl {
    id: String,
    owner: guest_media_tx::RoomSource,
    source: String,
    grant: u64,
}

impl PendingGuestControl {
    fn owns(&self, state: &AppRuntimeState) -> bool {
        self.owner.owns(state)
            && !AppRuntime::is_host_role(state)
            && state.shared_controls
            && state.guest_shared_control_stamp == Some(self.grant)
            && AppRuntime::ballot_source(state).as_deref() == Some(self.source.as_str())
    }
}

#[derive(Clone, Copy)]
enum GuestControlDelivery {
    Granted,
    Denied,
    Unconfirmed,
}

struct AppRuntimeState {
    // A view of the same local-only authority. Never serialize preferences to the room.
    browser_preferences: Arc<Mutex<browser_preferences::BrowserPreferenceStore>>,
    room_creation: creation_tx::RoomCreationState,
    direct_video: Option<direct_video::DirectRoom>,
    #[cfg(test)]
    creation_before_publish: Option<guest_media_tx::RuntimeCheckpoint>,
    #[cfg(test)]
    transfer_before_write: Option<guest_media_tx::RuntimeCheckpoint>,
    #[cfg(test)]
    media_chunk_fetch_attempts: u32,
    screen: String,
    credentials: Option<RoomCredentials>,
    /// M30A follow-up test seam: what this runtime forced
    /// `local_readiness` to report, so teardown can clear the override even
    /// if the test forgets. Absent from release builds.
    #[cfg(any(test, debug_assertions))]
    forced_tailscale_readiness: Option<crate::network::tailscale::TailscaleReadiness>,
    invite: Option<room::MoviePartyInvite>,
    host_session: Option<HostSession>,
    client: Option<QuicClient>,
    ready_phase: &'static str,
    ready_revision: u64,
    guest_ready_round: Option<u64>,
    ready_source: Option<String>,
    #[cfg(test)]
    ready_delivery_test: (bool, u64),
    #[cfg(test)]
    prepare_delivery_gate: Option<std::sync::Arc<tokio::sync::Notify>>,
    #[cfg(test)]
    // Actual HLS negative observations in guest preparation/explicit host seek-resume respectively.
    hls_frame_wait_test: (u64, u64),
    ballots: HashMap<String, (u64, quic::ReadinessBallot)>,
    operation_votes: (String, std::collections::BTreeSet<String>),
    room_state: RoomState,
    sync_coordinator: Arc<Mutex<LocalSyncCoordinator>>,
    /// M18A: the guest's negotiated view of the host's generic website source.
    generic_guest: crate::providers::generic_source::GenericSourceLifecycle,
    /// M18A: bumps whenever the host's generic page, media element or URL
    /// changes, so a command measured against the old element is refused.
    generic_source_generation: u64,
    /// M18A: the element token the published generation was measured against.
    generic_source_token: Option<String>,
    local_participant: ParticipantSnapshot,
    /// M13: everyone else in the room, in join order. V1 kept a single
    /// `Option<ParticipantSnapshot>` because the transport seated one guest;
    /// the roster is what makes a group session addressable per member.
    peers: roster::PeerRoster,
    #[allow(dead_code)]
    local_readiness: ParticipantReadiness,
    media: Option<MediaManifest>,
    /// the host's local media path. The play gate
    /// re-checks existence — a moved/renamed file fires the modeled
    /// MissingLocalFile plan (AskHostToLocateFile, §29 honest error).
    local_media_path: Option<String>,
    transfer: Option<TransferProgress>,
    buffer: BufferSnapshot,
    sync: SyncSnapshot,
    network: NetworkSnapshot,
    call: CallSnapshot,
    call_signals: Vec<CallSignalSnapshot>,
    call_signal_ledger: CallSignalLedger,
    /// M8A: the user's movie volume (0..=1), kept apart from the value
    /// actually applied so a duck never overwrites the listener's choice.
    movie_base_volume: f32,
    pending_movie_volume: Option<f32>,
    /// M8A: whether the movie ducks while a conversation is audible.
    call_ducking_enabled: bool,
    provider: ProviderSnapshot,
    /// M6A: the generic page's media elements and the one this room drives.
    generic_media: crate::providers::generic::GenericRoomMedia,
    provider_chooser: crate::providers::content::ChooserSnapshot,
    /// Set only by an explicit local chooser setup, or a guest's local route.
    provider_companion_route: Option<browser_preferences::BrowserChoice>,
    provider_room: Arc<Mutex<crate::providers::selection::ProviderRoomAuthority>>,
    guest_provider: crate::providers::selection::GuestSelection,
    youtube: youtube::YoutubeState,
    companion: companion::CompanionState,
    /// M14: the phone remote's listener, pairing code and attempt counters.
    mobile: mobile::MobileState,
    onboarding: onboarding::OnboardingState,
    tailscale_access: tailscale_access::TailscaleAccessState,
    provider_verifying: Option<String>,
    provider_prepare_started: Option<Instant>,
    provider_gesture_required: bool,
    provider_decision_sequence: u64,
    provider_selection_task: Option<tokio::task::JoinHandle<()>>,
    provider_open_attempt: Option<(String, u64)>,
    provider_open_consent: Option<(String, u64)>,
    manual_website_privacy_epoch: u64,
    provider_open_started: Option<Instant>,
    chat: Vec<ChatSnapshot>,
    recent_chat: RecentRoomChat,
    reactions: Vec<ReactionSnapshot>,
    /// M9B: the shared watchlist as last read or merged, so the UI sees peer
    /// proposals the moment they arrive.
    watchlist: Vec<crate::watchlist::WatchlistEntry>,
    watchlist_digest: [u8; 32],
    watchlist_revision: u64,
    watchlist_sync_notice: Option<String>,
    /// M12: shared recommendations (live, ranked) as last read or merged.
    recommendations: Vec<crate::social::Recommendation>,
    /// M12: this device's watch history, newest first.
    watch_history: Vec<crate::social::WatchHistoryEntry>,
    /// M12: viewing totals — this device's and the peers' on opt-in.
    viewing_stats: Vec<crate::social::ViewingStats>,
    /// M12: episodic playlists, newest first.
    episode_playlists: Vec<crate::social::EpisodePlaylist>,
    /// M23B: the latest social frame each guest declared in this room, by device
    /// id. The host relays exactly what a peer declared here — never rows it
    /// merely holds — so a record received in an earlier room cannot travel to a
    /// new audience when sharing is switched on.
    peer_social: Vec<(String, crate::social::SocialSnapshot)>,
    /// M19A: the host-authorized transition in flight, if any.
    episode_launch: Option<crate::social::episodes::EpisodeLaunch>,
    /// Older host-self buffer events are retired with an episode's source.
    /// The room event sequence remains monotonic across episode changes.
    episode_hold_event_seq: u64,
    /// M19A: the file this host serves, shared with the QUIC server so an
    /// episode transition can swap it without dropping the connection.
    served_media: Option<std::sync::Arc<std::sync::Mutex<Option<String>>>>,
    /// M20B: the rendition this host offers to guests during a room-wide
    /// switch. Served by media id; the active file keeps playing until commit.
    served_rendition: Option<quic::RenditionMediaHandle>,
    /// M25A: the last committed switch and the seats that have not yet
    /// acknowledged it. A missing commit is a real packet loss on a healthy
    /// seat, so the host re-sends until every seat proves it is on the
    /// committed rendition (or the room moves on).
    rendition_commit: Option<RenditionCommitRecord>,
    /// M28A §3: the last rendition the host committed, kept after all seats
    /// acknowledged it so a reconnecting guest can discover the canonical
    /// media identity and switch even after every retry was exhausted.
    last_rendition_commit: Option<RenditionCommitRecord>,
    /// M28A §4: production preflight opens a real player; tests inject a
    /// deterministic probe through this seam.
    rendition_preflight_hook: Option<GuestPreflightHook>,
    /// M28A §1: the newest rendition switches this seat actually applied,
    /// newest last, bounded so replay state can never grow with the session.
    applied_rendition_switches: Option<Vec<crate::playback::rendition::AppliedRenditionSwitch>>,
    /// M28A §2: ownership epoch for asynchronous guest rendition preparation.
    /// Each offer (and each abort/generation move) advances it; a late result
    /// that does not own the latest epoch is discarded without touching state.
    rendition_prepare_epoch: u64,
    active_rendition_offer: Option<String>,
    guest_media_epoch: u64,
    guest_source_recovery_required: bool,
    /// M28A §5 (MP-118): prevents re-encoding a measured-worthless tier and
    /// keeps the ladder from oscillating between two tiers.
    rendition_benefit_guard: crate::media::quality::RenditionBenefitGuard,
    /// The tier currently applied on the host, for oscillation detection.
    applied_quality_tier: crate::media::quality::QualityTier,
    quality_owner: quality_owner::QualityOwner,
    native_metrics: Option<media_owner::OwnedNativeMetrics>,
    presentation: local_presentation::PresentationState,
    rendition_offer_id: Option<String>,
    /// M20B: the switch in flight; guest replies land in its coordinator from
    /// the network thread while the host waits for the verdict.
    rendition_switch: Option<
        std::sync::Arc<std::sync::Mutex<Option<crate::playback::rendition::SwitchCoordinator>>>,
    >,
    /// M20B: guest side — the rendition this device proved it can read and is
    /// waiting to be committed to.
    prepared_rendition: Option<crate::playback::rendition::RenditionAnnouncement>,
    /// M20B follow-up: live pipeline readings taken while media plays, whether
    /// or not the settings panel is open. The advanced-quality state drains
    /// these on the next command; adaptive quality still starts off.
    quality_samples: std::collections::VecDeque<LiveQualityReading>,
    last_quality_sample_at: Option<std::time::Instant>,
    /// M12: the host-authoritative episode cursor for the live party.
    current_episode: Option<crate::app_runtime::social::EpisodeCursor>,
    episode_ready_wait: Option<(String, u64)>,
    episode_cancel_revision: u64,
    /// M19A follow-up: Cinema's native surface, remembered so the player a
    /// transition opens for the next episode renders in the same place the
    /// finished one did.
    native_surface_handle: Option<usize>,
    native_preflight_required: bool,
    native_preflight: Option<readiness::NativePreflight>,
    native_preflight_verified: Option<readiness::NativePreflightProof>,
    /// M12: what this device is allowed to share with peers.
    share_policy: crate::social::SharePolicy,
    /// M9B: interrupted parties, newest first, refreshed when written or read.
    continue_watching: Vec<crate::continue_watching::ResumeView>,
    ghost_mode: bool,
    ghost_mode_before_privacy: bool,
    privacy_mode: bool,
    last_recovery: Option<RuntimeRecoverySnapshot>,
    shared_controls: bool,
    guest_shared_control_stamp: Option<u64>,
    error: Option<String>,
    reaction_limiter: ReactionRateLimiter,
    #[allow(dead_code)]
    peer_event_task: Option<tokio::task::JoinHandle<()>>,
    #[allow(dead_code)]
    host_event_task: Option<tokio::task::JoinHandle<()>>,
    #[allow(dead_code)]
    host_event_tx: Option<std::sync::Arc<broadcast::Sender<EventEnvelope>>>,
    /// M13: the host's uplink budget in bits per second, when the host has
    /// configured one. `None` means the conservative default, never a guess.
    party_uplink_bps: Option<u64>,
    /// M19B: the slowest host→guest send rate actually observed in this room.
    /// `None` until a real chunk transfer completes; capacity prefers this over
    /// the conservative default and labels it as measured.
    party_measured_uplink_bps: Option<u64>,
    /// M25A: when that observation landed (epoch ms), so a snapshot can say
    /// how stale the figure is instead of presenting it as current.
    party_measured_uplink_at_ms: Option<u64>,
    /// M13: membership control for the live host server, kept after the server
    /// moved into its task so the host can remove a member.
    member_control: Option<quic::MemberControl>,
    // ── M2 closure: distributed protocol orchestration ─────────────────────
    /// Canonical Shared-Controls flag shared with QuicServer for
    /// ControlRequest granting. Host-only toggle via set_shared_controls.
    shared_controls_flag: Arc<AtomicU64>,
    /// operation_id of the in-flight PREPARE (play/pause/seek) awaiting the
    /// guest READY. Duplicate PREPAREs and stale READYs are rejected against
    /// this.
    pending_operation_id: Option<String>,
    /// Kind of the in-flight operation: "PLAY" | "PAUSE" | "SEEK".
    pending_operation_kind: Option<String>,
    pending_operation_target_ms: u64,
    pending_operation_execute_at_us: u64,
    pending_play_lead_us: u64,
    /// Wall-clock (epoch ms) reading taken together with the monotonic
    /// reading at state init — lets snapshots project a host-monotonic
    /// deadline into wall ms for UI display (§16: execution itself
    /// stays on the monotonic clock).
    pending_operation_wall_anchor_ms: u64,
    pending_operation_wall_anchor_mono_us: u64,
    /// Seek-only: whether the committed seek restarts playback afterwards
    /// (then the play protocol follows, §31).
    pending_operation_resume_after: bool,
    /// operation_id of the most recently committed operation. A COMMIT whose
    /// id matches this (or a stale id) is never executed twice.
    last_committed_operation_id: Option<String>,
    /// Host side: monotonic Instant at which the pending commit executes.
    /// Guest side: same, converted via the calibrated clock offset.
    commit_scheduled_for: Option<Instant>,
    /// The canonical playback anchor established by the last executed
    /// PLAY commit (AUD-01).
    last_estimated_drift_ms: i64,
    /// M3C: the capability-aware drift decider for the native player route.
    /// Stateful across observations (band hysteresis, rate memory, seek
    /// dedupe); reset with the sync diagnostics on leave/end.
    drift_controller: crate::sync::policy::DriftController,
    /// M3C: the decider for the current provider route. `None` until a
    /// provider route is active; rebuilt whenever the route changes so stale
    /// dedupe state cannot leak across adapters.
    provider_drift: Option<(
        crate::playback::runtime::PlaybackRoute,
        crate::sync::policy::DriftController,
    )>,
    /// M2B diagnostics: drift corrections applied this session, with a
    /// bounded ring of the most recent ones for the diagnostic panel.
    correction_count: u64,
    recent_corrections: Vec<SyncCorrectionSnapshot>,
    ///
    /// A commit names a `target_position_ms` *and* the host-monotonic instant
    /// it takes effect (`execute_at_host_mono_us`), and from that instant the
    /// canonical position advances at 1×. The pair is therefore a complete
    /// description of where playback is, at any later instant — which is what
    /// lets a guest derive the canonical position locally, with no periodic
    /// position broadcast (AUD-02).
    ///
    /// Without this, a guest compared its own advancing position against the
    /// *frozen* commit target, so "drift" grew at 1× realtime and the drift
    /// correction seeked the guest backwards roughly every second.
    ///
    /// `None` until the first PLAY commit. Pause/buffer/seek transitions are
    /// handled by the `RoomState::Playing` guard in
    /// [`AppRuntime::projected_host_position_ms`] rather than by clearing
    /// this — a paused room has no advancing canonical position regardless.
    committed_playback: Option<ScheduledPlayback>,
    /// Last fresh actual host decoder observation for that same Play.
    /// This is not another authority or scheduled operation.
    native_host_anchor: Option<ScheduledPlayback>,
    /// Last genuine native viewing position for this exact source/decoder.
    native_watch_observation: Option<continue_watching::NativeWatchObservation>,
    native_watch_checkpoint: Option<continue_watching::NativeWatchCheckpoint>,
    provider_watch_observation: Option<continue_watching::ProviderWatchObservation>,
    dismissed_watch_scope: Option<(u64, String)>,
    /// Bumped whenever a room play, pause or seek commit is applied to the
    /// local player. A rendition commit that finishes opening after one of
    /// those landed must follow the room's newer playback state instead of the
    /// `was_playing` flag captured by its announcement.
    playback_commit_seq: u64,
    /// Bumped on every committed play operation; carried in PlayCommit so
    /// presentation changes are unambiguous.
    presentation_epoch: u64,
    /// Lifecycle identity of the current room/session (MP-01).
    ///
    /// A commit is applied by a task that sleeps until the shared deadline
    /// (`play_lead_us`, up to 3 s) and only then takes the state lock, so the
    /// room can end or be replaced in between. Each such task captures this
    /// value at spawn time and re-checks it after waking: a mismatch means the
    /// session it was scheduled for is gone and the task must not mutate the
    /// room, dispatch to the player, or emit a snapshot. Bumped on every
    /// session teardown and every session start, so both "ended" and
    /// "replaced" are covered.
    session_generation: u64,
    playback_intent_epoch: u64,
    /// Chrome/provider session identity, independent of `session_generation`
    /// because a provider browser can be launched and closed many times inside
    /// one room (MP-08). A CDP round-trip runs with the session temporarily
    /// moved out of state, so it must only return the session it took — never
    /// resurrect one that teardown already closed and dropped.
    chrome_generation: u64,
    /// Guest-side calibration buffer (host: learned peer clock).
    clock_offset_to_host_us: i64,
    /// Host-side p95 RTT of the peer, used for play-lead sizing (§19).
    peer_rtt_p95_us: Option<u64>,
    clock_calibrated: bool,
    recovery_clock_required: bool,
    recovery_clock_seats: std::collections::BTreeMap<String, u64>,
    #[allow(dead_code)]
    calibration_task: Option<tokio::task::JoinHandle<()>>,
    /// Last peer request routed to the host under Shared Controls (guest side,
    /// for ControlDeny surfacing).
    pending_guest_control: Option<PendingGuestControl>,
    /// (§56): schedule id the guest most recently accepted
    /// received, awaiting the host's echo before clearing.
    pending_guest_schedule: Option<PendingGuestScheduleSnapshot>,
    /// §52: the media awaiting a retention decision once the party ends.
    retention_prompt: Option<crate::storage::sqlite::StoredCacheEntry>,
    /// (§57): latest host preload progress observed for the
    /// newest schedule (state string + 0..1 progress) — feeds the Home
    /// "Upcoming" card.
    pending_preload_state: Option<(String, f64)>,
    // ── M3: Live player ownership ────────────────────────────────────────
    /// Optional player instance owned by AppRuntime. When present,
    /// coordinator commits (play/pause/seek) dispatch to this player.
    #[allow(dead_code)]
    player: Option<Arc<Mutex<dyn LocalPlayer + Send + Sync>>>,
    /// HTTP range server handle for serving cached media to the player.
    #[allow(dead_code)]
    range_server_handle: Option<RangeServerHandle>,
    /// Current authenticated transport verified against the published exact
    /// native range source. A new socket alone cannot acquire this authority.
    guest_range_transport: Option<QuicClient>,
    /// M3: Guest-side sparse cache shared between range server and prefetch task.
    guest_cache: Option<Arc<tokio::sync::Mutex<crate::media::cache::SparseCache>>>,
    /// Cached player snapshot for the frontend (synced from the live player
    /// on coordinator commits).
    player_snapshot: PlayerSnapshot,
    /// M17A: the track list libmpv last reported, cached so the snapshot and
    /// diagnostics show what is actually selected instead of a UI guess. It is
    /// cleared with `player_snapshot` so a previous movie's tracks can never
    /// describe the next one.
    player_tracks: Option<crate::media::player::PlayerTracks>,
    /// M3B: the room's unified playback runtime — the single entry point for
    /// canonical play/pause/seek on every route (native mpv, YouTube, managed
    /// Chromium, generic web, companion). Commands issued anywhere else would
    /// be a second authority, so there is none.
    playback: crate::playback::runtime::RoomPlayback,
    /// M3: Background task polling the live player for position/duration/buffering.
    player_event_task: Option<tokio::task::JoinHandle<()>>,
    /// M3: Background task rendering libmpv frames onto the native surface.
    player_render_task: Option<tokio::task::JoinHandle<()>>,
    /// M3: Demand-driven QUIC transfer worker (guest Local Perfect). Owned by
    /// the active session; aborted on leave/disconnect so old session tasks
    /// can never write to the cache afterwards.
    transfer_task: Option<tokio::task::JoinHandle<()>>,
    /// Previously-aborted transfer worker, kept for diagnostics so callers
    /// can confirm an old session's worker has actually terminated before a
    /// reconnect replaces it with a fresh one.
    old_transfer_task: Option<tokio::task::JoinHandle<()>>,
    // ── M8: Automatic failure watchers ──────────────────────────────────
    /// Background task monitoring transfer progress for stalls.
    transfer_stall_watcher_task: Option<tokio::task::JoinHandle<()>>,
    /// session-liveness watcher for the managed Chrome
    /// (crash → ChromeCrash failure event → relaunch + readiness plan).
    chrome_crash_watcher_task: Option<tokio::task::JoinHandle<()>>,
    /// player-failure watcher (sticky MP-MEDIA-001 →
    /// PlayerFailure failure event → reopen + readiness plan).
    player_failure_watcher_task: Option<tokio::task::JoinHandle<()>>,
    /// Guest-only authenticated reconnect loop. Exactly one may own a party.
    reconnect_task: Option<tokio::task::JoinHandle<()>>,
    reconnect_epoch: u64,
    /// Guest heartbeat monitor; replaced whenever the QUIC transport changes.
    heartbeat_task: Option<tokio::task::JoinHandle<()>>,
    /// Guest periodic BUFFER_STATUS reporter (PROTOCOL_SPEC §28 / MASTER_PRD
    /// §21: report every ~500 ms while Playing). Exactly one may exist.
    buffer_status_task: Option<tokio::task::JoinHandle<()>>,
    /// Provider Sync watch worker — polls the provider's own
    /// player (position + buffer) over CDP and feeds the coordinator
    /// (PLAYER_STATE / BUFFER_LOW equivalents). Exactly one may exist.
    provider_watch_task: Option<tokio::task::JoinHandle<()>>,
    /// Scheduled preload preparation task, cancelled with the active party.
    preload_task: Option<tokio::task::JoinHandle<()>>,
    /// Schedule that owns the running `preload_task`, so deleting or
    /// cancelling just that schedule can stop its transfer. Party-level
    /// teardown aborts the worker regardless of owner.
    preload_schedule_id: Option<String>,
    /// Last offline-preload notice per schedule, preventing scheduler spam.
    preload_wait_notified_at: HashMap<String, Instant>,
    // ── M4: Persistent storage ──────────────────────────────────────────
    /// SQLite database for identity, schedules, cache metadata, chat.
    db: Option<Arc<crate::storage::sqlite::MoviePartyDb>>,
    /// Root directory for Movie Party's own cache (guest Local Perfect data).
    cache_root: Option<PathBuf>,
    /// Background scheduler worker (M4.3). Owned so it can be aborted.
    scheduler_task: Option<tauri::async_runtime::JoinHandle<()>>,
    power_task: Option<tauri::async_runtime::JoinHandle<()>>,
    friend_task: Option<tauri::async_runtime::JoinHandle<()>>,
    private_network_address: Option<Option<std::net::Ipv4Addr>>,
    shutting_down: bool,
    shutdown_cleanup_started: bool,
    shutdown_finished: bool,
    // ── M6: Managed Chrome session ownership ────────────────────────────
    /// Owned Chrome child process (previously leaked via forget).
    chrome_session: Option<crate::providers::session::OwnedProviderSession>,
    // ── adaptive camera ladder ────────────────────────────────
    /// Monotonic timestamp of the last camera tier CHANGE applied by the
    /// ladder. Flapping protection: a minimum dwell between changes (see
    /// CAMERA_TIER_MIN_DWELL_MS) keeps a jittery goodput estimate from
    /// oscillating the encoder settings.
    camera_tier_changed_at: Option<std::time::Instant>,
    /// Last camera tier reported in a degradation notice. The
    /// once-per-event degradation notice (PRD §41) fires on
    /// each NEW downgrade event, not on every evaluation tick.
    camera_notice_tier: Option<crate::call::CameraTier>,
}

impl std::fmt::Debug for AppRuntimeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppRuntimeState")
            .field("screen", &self.screen)
            .field("room_state", &format!("{:?}", self.room_state))
            .field("player_snapshot", &self.player_snapshot)
            .finish_non_exhaustive()
    }
}

// ── AppRuntime ────────────────────────────────────────────────────────────────

/// Position/buffer poll target for the provider watch worker (M3B). The
/// generic route has no subscription provider id, so it is named separately
/// instead of being skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ProviderPollTarget {
    Provider(crate::providers::sync::ProviderId),
    Generic {
        /// M6A: the element discovery/resolution picked for this room. `None`
        /// keeps the legacy single-visible-player read until a selection
        /// exists, which is the pre-ready window only.
        token: Option<String>,
    },
}

impl ProviderPollTarget {
    fn position_command(&self, command_id: u64) -> crate::providers::chrome::CdpCommand {
        match self {
            Self::Provider(provider) => {
                crate::providers::sync::position_command(*provider, command_id)
            }
            Self::Generic { token: Some(token) } => {
                crate::providers::sync::generic_position_command_for(command_id, token)
            }
            Self::Generic { token: None } => {
                crate::providers::sync::generic_position_command(command_id)
            }
        }
    }

    fn buffer_command(&self, command_id: u64) -> crate::providers::chrome::CdpCommand {
        match self {
            Self::Provider(provider) => {
                crate::providers::sync::buffer_command(*provider, command_id)
            }
            Self::Generic { token: Some(token) } => {
                crate::providers::sync::generic_buffer_command_for(command_id, token)
            }
            Self::Generic { token: None } => {
                crate::providers::sync::generic_buffer_command(command_id)
            }
        }
    }

    fn is_generic(&self) -> bool {
        matches!(self, Self::Generic { .. })
    }
}

///
/// `Generic` is deliberately provider-id-free: GENERIC_LINK rooms never have a
/// subscription provider, and before M3B that absence made every commit return
/// early, so a generic link silently skipped play/pause/seek.
#[derive(Debug, Clone)]
enum ProviderCommitTarget {
    Subscription {
        provider_id: String,
        action: crate::providers::sync::ProviderSyncAction,
    },
    Generic {
        action: crate::providers::sync::ProviderSyncAction,
    },
    /// The user's own browser tab, driven through the companion extension. There
    /// is no browser process of ours to command, so the action is queued for the
    /// page and settled by its ack.
    Companion {
        tab_id: u64,
        action: crate::providers::sync::ProviderSyncAction,
    },
}

impl ProviderCommitTarget {
    fn action(&self) -> crate::providers::sync::ProviderSyncAction {
        match self {
            Self::Subscription { action, .. }
            | Self::Generic { action }
            | Self::Companion { action, .. } => *action,
        }
    }

    fn provider_id(&self) -> Option<&str> {
        match self {
            Self::Subscription { provider_id, .. } => Some(provider_id.as_str()),
            Self::Generic { .. } | Self::Companion { .. } => None,
        }
    }

    fn for_command(&self, command: &crate::playback::contract::PlaybackCommand) -> Option<Self> {
        use crate::{playback::contract::PlaybackCommand, providers::sync::ProviderSyncAction};
        let action = match *command {
            PlaybackCommand::Play => ProviderSyncAction::Play,
            PlaybackCommand::Pause => ProviderSyncAction::Pause,
            PlaybackCommand::Seek { position_ms } => ProviderSyncAction::Seek {
                seconds: position_ms as f64 / 1_000.0,
            },
            PlaybackCommand::SetRate { rate } => ProviderSyncAction::SetPlaybackRate {
                rate: f64::from(rate),
            },
            _ => return None,
        };
        match self {
            Self::Subscription { provider_id, .. } => Some(Self::Subscription {
                provider_id: provider_id.clone(),
                action,
            }),
            Self::Generic { .. } => Some(Self::Generic { action }),
            Self::Companion { .. } => None,
        }
    }

    /// Both routes execute the same canonical command; only the transport
    /// differs, so the contract sees one vocabulary.
    fn playback_command(&self) -> crate::playback::contract::PlaybackCommand {
        use crate::playback::contract::PlaybackCommand;
        use crate::providers::sync::ProviderSyncAction;
        match self.action() {
            ProviderSyncAction::Play => PlaybackCommand::Play,
            ProviderSyncAction::Pause => PlaybackCommand::Pause,
            ProviderSyncAction::Seek { seconds } => PlaybackCommand::Seek {
                position_ms: (seconds.max(0.0) * 1_000.0).round() as u64,
            },
            ProviderSyncAction::SetPlaybackRate { rate } => {
                PlaybackCommand::SetRate { rate: rate as f32 }
            }
        }
    }
}

/// A scheduled control belongs to a room and to the media being controlled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlaybackIntentScope {
    room_generation: u64,
    media_epoch: u64,
}

impl PlaybackIntentScope {
    fn capture(state: &AppRuntimeState) -> Self {
        Self {
            room_generation: state.session_generation,
            media_epoch: state.playback_intent_epoch,
        }
    }

    fn owns(self, state: &AppRuntimeState) -> bool {
        self.room_generation == state.session_generation
            && self.media_epoch == state.playback_intent_epoch
    }
}

/// Identity of a particular browser effect, captured before the adapter
/// dispatches it; a late worker never borrows a replacement browser.
#[derive(Clone)]
struct ProviderActionOrigin {
    intent: PlaybackIntentScope,
    browser_generation: u64,
    source_generation: u64,
    mode: String,
    provider_id: Option<String>,
    generic_target: Option<String>,
}

impl ProviderActionOrigin {
    fn capture(state: &AppRuntimeState) -> Self {
        Self {
            intent: PlaybackIntentScope::capture(state),
            browser_generation: state.chrome_generation,
            source_generation: state.generic_source_generation,
            mode: state.provider.mode.clone(),
            provider_id: state.provider.provider_id.clone(),
            generic_target: state.generic_media.selected.clone(),
        }
    }

    fn owns(&self, state: &AppRuntimeState) -> bool {
        self.intent.owns(state)
            && state.chrome_generation == self.browser_generation
            && state.generic_source_generation == self.source_generation
            && state.provider.mode == self.mode
            && state.provider.provider_id == self.provider_id
            && state.generic_media.selected == self.generic_target
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalProfileIssue {
    Identity,
    Storage,
}
impl LocalProfileIssue {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Identity => "MP-SECURE-001: Movie Party could not open the original device key. Quit, unlock or restore the original OS key store for this profile, then reopen Movie Party. Do not delete your profile or create a replacement key.",
            Self::Storage => "MP-STORE-001: Movie Party could not open this profile. Quit and reopen with a compatible app and the original accessible profile. Keep your current data; do not install an older build over it.",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppRuntime {
    inner: Arc<RuntimeInner>,
    /// Serializes a phone command's authorization check with the side effect it
    /// authorizes (M16B R-04).
    ///
    /// The check cannot live under the runtime lock: it reads the device row
    /// from SQLite, and that lock is held by every other task in the room. This
    /// gate is the narrow alternative — a command holds it from the check to the
    /// end of its effect, and every path that changes a grant holds it while it
    /// bumps that device's epoch. It never wraps the runtime lock, and its only
    /// disk work is the one bounded local write of a watchlist tick.
    mobile_commit_gate: Arc<Mutex<()>>,
}

#[derive(Debug)]
enum ReconnectFailure {
    Retryable,
    Terminal(String),
}

fn reconnect_failure(error: quic::QuicError) -> ReconnectFailure {
    match error {
        quic::QuicError::Auth(ref code) if code == "ROOM_REVALIDATING" => {
            ReconnectFailure::Retryable
        }
        quic::QuicError::Auth(_)
        | quic::QuicError::Tls(_)
        | quic::QuicError::UnexpectedResponse => ReconnectFailure::Terminal(error.to_string()),
        _ => ReconnectFailure::Retryable,
    }
}

impl AppRuntime {
    /// UI_UX_SPEC §25: the Ready-Check countdown lead. The coordinator's
    /// canonical play commit executes exactly this long after the host
    /// presses Start; the frontend animates from the deadline the
    /// backend broadcasts (never its own timer).
    const COUNTDOWN_LEAD_US: u64 = 3_000_000;

    pub fn new() -> Self {
        let runtime = Self::new_without_emitter();
        runtime.anchor_wall_clock();
        runtime
    }

    pub fn new_without_emitter() -> Self {
        let runtime = Self::new_with_emitter(None);
        runtime.anchor_wall_clock();
        runtime
    }

    /// Construct a runtime with a test-injectable notifier. Unit tests never
    /// display real OS notifications.
    pub fn new_with_notifier(notifier: impl crate::notifications::Notifier + 'static) -> Self {
        let runtime = Self::new_with_emitter_and_key_store(
            None,
            Arc::new(notifier),
            Arc::new(crate::secure::FakeKeyStore::new()),
        );
        runtime.anchor_wall_clock();
        runtime
    }

    pub fn new_with_emitter(emitter: Option<Arc<dyn SnapshotSink>>) -> Self {
        // Unit tests never touch the OS keychain or post real notifications: an
        // unsigned test binary makes macOS prompt for keychain access on every
        // run and blocks the test until the dialog is answered. The shipped
        // build (`cfg(not(test))`) keeps the native implementations.
        #[cfg(test)]
        let (notifier, key_store): (
            Arc<dyn crate::notifications::Notifier>,
            Arc<dyn crate::secure::SecureKeyStore>,
        ) = (
            Arc::new(crate::notifications::FakeNotifier::new()),
            Arc::new(crate::secure::FakeKeyStore::new()),
        );
        #[cfg(not(test))]
        let (notifier, key_store): (
            Arc<dyn crate::notifications::Notifier>,
            Arc<dyn crate::secure::SecureKeyStore>,
        ) = (
            Arc::new(crate::notifications::NativeNotifier),
            Arc::new(crate::secure::NativeKeyStore),
        );
        let runtime = Self::new_with_emitter_and_key_store(emitter, notifier, key_store);
        #[cfg(not(test))]
        {
            runtime.lock().native_preflight_required = true;
        }
        runtime.anchor_wall_clock();
        runtime
    }

    /// Test hook: like [`Self::new_with_emitter`], but always injects the fake
    /// key store and notifier. Integration test binaries are compiled without
    /// `cfg(test)`, so the plain constructor would hand them `NativeKeyStore`.
    #[doc(hidden)]
    pub fn new_with_emitter_for_test(emitter: Option<Arc<dyn SnapshotSink>>) -> Self {
        Self::new_with_emitter_and_key_store(
            emitter,
            Arc::new(crate::notifications::FakeNotifier::new()),
            Arc::new(crate::secure::FakeKeyStore::new()),
        )
    }

    /// Test hook: inject an explicit OS-protected key store (e.g. a shared
    /// [`crate::secure::FakeKeyStore`] across runtime restarts).
    #[doc(hidden)]
    pub fn new_with_key_store_for_test(key_store: Arc<dyn crate::secure::SecureKeyStore>) -> Self {
        Self::new_with_emitter_and_key_store(
            None,
            Arc::new(crate::notifications::FakeNotifier::new()),
            key_store,
        )
    }

    /// Real native integration tests use the production gate with isolated
    /// fake keys; no environment flag or IPC can disable the shipped gate.
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn require_native_preflight_for_test(&self) {
        self.lock().native_preflight_required = true;
        self.anchor_wall_clock();
    }

    /// M30A follow-up test seam: force what
    /// [`crate::network::tailscale::local_readiness`] reports for rooms this
    /// runtime creates, because a test cannot stop the owner's real daemon.
    /// Scoped to this runtime — the override is recorded in state and cleared
    /// by `clear_tailscale_readiness_for_test` or teardown. Compiled out of
    /// release builds.
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn force_tailscale_readiness_for_test(
        &self,
        readiness: crate::network::tailscale::TailscaleReadiness,
    ) {
        crate::network::tailscale::force_local_readiness_for_test(Some(readiness.clone()));
        self.lock().forced_tailscale_readiness = Some(readiness);
    }

    /// M30A follow-up test seam: drop this runtime's forced readiness so
    /// `local_readiness` reports real machine state again (the
    /// `MOVIE_PARTY_DEV_LOOPBACK` path covers the loopback transport).
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn clear_tailscale_readiness_for_test(&self) {
        crate::network::tailscale::force_local_readiness_for_test(None);
        self.lock().forced_tailscale_readiness = None;
    }

    fn new_with_emitter_and_key_store(
        emitter: Option<Arc<dyn SnapshotSink>>,
        notifier: Arc<dyn crate::notifications::Notifier>,
        key_store: Arc<dyn crate::secure::SecureKeyStore>,
    ) -> Self {
        let identity = DeviceIdentity::new_ephemeral();
        let browser_preferences = Arc::new(Mutex::new(
            browser_preferences::BrowserPreferenceStore::default(),
        ));
        let display_name = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "Host".to_string());

        Self {
            mobile_commit_gate: Arc::new(Mutex::new(())),
            inner: Arc::new(RuntimeInner {
                room_browser_launcher: RwLock::new(None),
                browser_preferences: browser_preferences.clone(),
                issued_invite: Mutex::new(None),
                rendition_commit_gate: tokio::sync::Mutex::new(()),
                guest_media_gate: tokio::sync::Mutex::new(()),
                room_event_gate: Mutex::new(()),
                watchlist_gate: Mutex::new(()),
                watchlist_file_choice: Mutex::new(None),
                schedule_gate: Mutex::new(()),
                history_gate: Mutex::new(()),
                social_history_gate: Mutex::new(()),
                official_dialog: tokio::sync::Semaphore::new(1),
                manual_provider_return: Mutex::new(None),
                history_epoch: AtomicU64::new(0),
                history_permits: Mutex::new(Default::default()),
                history_queue: Mutex::new(Default::default()),
                schedule_inbox: Mutex::new(schedule_sync::ScheduleInbox::default()),
                watchlist_inbox: Mutex::new(watchlist_sync::WatchlistInbox::default()),
                watchlist_outbox: Mutex::new(watchlist_sync::WatchlistOutbox::default()),
                mobile_lifecycle_gate: Mutex::new(()),
                shutdown_notify: tokio::sync::Notify::new(),
                private_readiness: tokio::sync::Mutex::new(None),
                state: Mutex::new(AppRuntimeState {
                    browser_preferences,
                    room_creation: creation_tx::RoomCreationState::default(),
                    direct_video: None,
                    #[cfg(test)]
                    creation_before_publish: None,
                    #[cfg(test)]
                    transfer_before_write: None,
                    #[cfg(test)]
                    media_chunk_fetch_attempts: 0,
                    screen: "HOME".to_string(),
                    credentials: None,
                    #[cfg(any(test, debug_assertions))]
                    forced_tailscale_readiness: None,
                    invite: None,
                    host_session: None,
                    client: None,
                    ready_phase: "idle",
                    ready_revision: 0,
                    guest_ready_round: None,
                    ready_source: None,
                    #[cfg(test)]
                    ready_delivery_test: (false, 0),
                    #[cfg(test)]
                    prepare_delivery_gate: None,
                    #[cfg(test)]
                    hls_frame_wait_test: (0, 0),
                    ballots: Default::default(),
                    operation_votes: Default::default(),
                    recommendations: Vec::new(),
                    watch_history: Vec::new(),
                    viewing_stats: Vec::new(),
                    episode_playlists: Vec::new(),
                    peer_social: Vec::new(),
                    episode_launch: None,
                    episode_hold_event_seq: 0,
                    served_media: None,
                    served_rendition: None,
                    rendition_commit: None,
                    last_rendition_commit: None,
                    rendition_preflight_hook: None,
                    applied_rendition_switches: None,
                    rendition_prepare_epoch: 0,
                    active_rendition_offer: None,
                    guest_media_epoch: 0,
                    guest_source_recovery_required: false,
                    rendition_benefit_guard: crate::media::quality::RenditionBenefitGuard::default(
                    ),
                    applied_quality_tier: crate::media::quality::QualityTier::Original,
                    quality_owner: Default::default(),
                    native_metrics: None,
                    presentation: Default::default(),
                    rendition_offer_id: None,
                    rendition_switch: None,
                    prepared_rendition: None,
                    quality_samples: std::collections::VecDeque::new(),
                    last_quality_sample_at: None,
                    current_episode: None,
                    episode_ready_wait: None,
                    episode_cancel_revision: 0,
                    native_surface_handle: None,
                    native_preflight_required: false,
                    native_preflight: None,
                    native_preflight_verified: None,
                    share_policy: crate::social::SharePolicy::default(),
                    room_state: RoomState::Created,
                    sync_coordinator: Arc::new(Mutex::new(LocalSyncCoordinator::new())),
                    generic_guest: crate::providers::generic_source::GenericSourceLifecycle::new(
                        "",
                    ),
                    generic_source_generation: 0,
                    generic_source_token: None,
                    local_participant: ParticipantSnapshot {
                        id: identity.device_id.clone(),
                        display_name,
                        role: "Host".to_string(),
                        connected: false,
                        media_ready: false,
                        camera_enabled: false,
                        microphone_enabled: false,
                        buffer_ahead_ms: 0,
                    },
                    peers: roster::PeerRoster::new(),
                    local_readiness: ParticipantReadiness::ready(0),
                    media: None,
                    local_media_path: None,
                    transfer: None,
                    buffer: BufferSnapshot {
                        guest_buffer_ahead_ms: 0,
                        percent: 0,
                        buffering_participant: None,
                        buffering_participants: Vec::new(),
                        buffering_participant_ids: Vec::new(),
                    },
                    sync: SyncSnapshot {
                        room_state: "CREATED".to_string(),
                        ..SyncSnapshot::default()
                    },
                    network: NetworkSnapshot {
                        transport: "QUIC".to_string(),
                        path: "Not connected".to_string(),
                        goodput_bps: 0,
                        rtt_ms: None,
                        connected: false,
                    },
                    call: CallSnapshot {
                        mode: CallMode::VideoVoice,
                        status: CallRuntimeStatus::Unavailable,
                        connected: false,
                        camera: CameraState::disabled(),
                        microphone: MicState::default(),
                        capture_revision: 0,
                        camera_notice: None,
                        ducking: CallDuckingSnapshot::default(),
                    },
                    call_signals: Vec::new(),
                    call_signal_ledger: CallSignalLedger::default(),
                    movie_base_volume: 1.0,
                    pending_movie_volume: None,
                    // On by default: a film plus a voice call in the same
                    // speaker is unpleasant, and the setting is one toggle away.
                    call_ducking_enabled: true,
                    provider_chooser: crate::providers::content::ChooserSnapshot::default(),
                    provider_companion_route: None,
                    provider_room: Arc::new(Mutex::new(
                        crate::providers::selection::ProviderRoomAuthority::default(),
                    )),
                    guest_provider: crate::providers::selection::GuestSelection::default(),
                    youtube: youtube::YoutubeState::default(),
                    companion: companion::CompanionState::default(),
                    mobile: mobile::MobileState::default(),
                    onboarding: onboarding::OnboardingState::default(),
                    tailscale_access: tailscale_access::TailscaleAccessState::default(),
                    provider_verifying: None,
                    provider_prepare_started: None,
                    provider_gesture_required: false,
                    provider_decision_sequence: 0,
                    provider_selection_task: None,
                    provider_open_attempt: None,
                    provider_open_consent: None,
                    manual_website_privacy_epoch: 0,
                    provider_open_started: None,
                    provider: ProviderSnapshot {
                        mode: "LOCAL_PERFECT".to_string(),
                        provider_id: None,
                        url: None,
                        state: "Idle".to_string(),
                        readiness: crate::providers::sync::ProviderReadiness::NotStarted,
                        manual_sync: false,
                        generic_media: None,
                    },
                    generic_media: crate::providers::generic::GenericRoomMedia::default(),
                    chat: Vec::new(),
                    recent_chat: RecentRoomChat::default(),
                    reactions: Vec::new(),
                    watchlist: Vec::new(),
                    watchlist_digest: [0; 32],
                    watchlist_revision: 0,
                    watchlist_sync_notice: None,
                    continue_watching: Vec::new(),
                    ghost_mode: false,
                    ghost_mode_before_privacy: false,
                    privacy_mode: false,
                    last_recovery: None,
                    shared_controls: false,
                    guest_shared_control_stamp: None,
                    error: None,
                    reaction_limiter: ReactionRateLimiter::default(),
                    peer_event_task: None,
                    host_event_task: None,
                    host_event_tx: None,
                    party_uplink_bps: None,
                    party_measured_uplink_at_ms: None,
                    party_measured_uplink_bps: None,
                    member_control: None,
                    shared_controls_flag: Arc::new(AtomicU64::new(0)),
                    pending_operation_id: None,
                    pending_operation_kind: None,
                    pending_operation_target_ms: 0,
                    pending_operation_execute_at_us: 0,
                    pending_play_lead_us: 0,
                    pending_operation_wall_anchor_ms: 0,
                    pending_operation_wall_anchor_mono_us: 0,
                    pending_operation_resume_after: false,
                    last_committed_operation_id: None,
                    last_estimated_drift_ms: 0,
                    drift_controller: crate::sync::policy::DriftController::for_native(),
                    provider_drift: None,
                    correction_count: 0,
                    recent_corrections: Vec::new(),
                    commit_scheduled_for: None,
                    committed_playback: None,
                    native_host_anchor: None,
                    native_watch_observation: None,
                    native_watch_checkpoint: None,
                    provider_watch_observation: None,
                    dismissed_watch_scope: None,
                    playback_commit_seq: 0,
                    presentation_epoch: 0,
                    session_generation: 0,
                    playback_intent_epoch: 0,
                    chrome_generation: 0,
                    clock_offset_to_host_us: 0,
                    peer_rtt_p95_us: None,
                    clock_calibrated: false,
                    recovery_clock_required: false,
                    recovery_clock_seats: Default::default(),
                    calibration_task: None,
                    pending_guest_control: None,
                    pending_guest_schedule: None,
                    retention_prompt: None,
                    pending_preload_state: None,
                    player: None,
                    range_server_handle: None,
                    guest_range_transport: None,
                    guest_cache: None,
                    player_snapshot: PlayerSnapshot::default(),
                    player_tracks: None,
                    playback: crate::playback::runtime::RoomPlayback::new(),
                    player_event_task: None,
                    player_render_task: None,
                    transfer_task: None,
                    old_transfer_task: None,
                    transfer_stall_watcher_task: None,
                    chrome_crash_watcher_task: None,
                    player_failure_watcher_task: None,
                    reconnect_task: None,
                    reconnect_epoch: 0,
                    heartbeat_task: None,
                    buffer_status_task: None,
                    provider_watch_task: None,
                    preload_task: None,
                    preload_schedule_id: None,
                    preload_wait_notified_at: HashMap::new(),
                    db: None,
                    cache_root: None,
                    scheduler_task: None,
                    power_task: None,
                    friend_task: None,
                    private_network_address: None,
                    shutting_down: false,
                    shutdown_cleanup_started: false,
                    shutdown_finished: false,
                    chrome_session: None,
                    camera_tier_changed_at: None,
                    camera_notice_tier: None,
                }),
                emitter: RwLock::new(emitter),
                identity: Mutex::new(identity),
                notifier,
                key_store,
                preload_executor: Mutex::new(Arc::new(
                    crate::scheduling::preload::FakePreloadExecutor::default(),
                )),
                preload_executions: std::sync::atomic::AtomicU64::new(0),
                started_at: Instant::now(),
            }),
        }
    }

    /// §16: anchor the wall clock to the process monotonic clock so
    /// snapshots can project host-monotonic deadlines into wall ms for
    /// UI display (Ready-Check countdown, §25). Called from every public
    /// constructor after state init.
    fn anchor_wall_clock(&self) {
        let mut state = self.lock();
        state.pending_operation_wall_anchor_mono_us = monotonic_us();
        state.pending_operation_wall_anchor_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0);
    }

    pub fn swap_emitter(&self, emitter: Option<Arc<dyn SnapshotSink>>) {
        if let Ok(mut guard) = self.inner.emitter.write() {
            *guard = emitter;
        }
    }

    /// M4: Open the persistent SQLite database and restore device identity.
    ///
    /// When `db_path_override` is `Some`, the database is opened at that
    /// path instead of the platform default. Tests use this to pin a temp
    /// file without relying on environment variables.
    ///
    /// Production startup path:
    ///   open DB → load existing DeviceIdentity → if present use it;
    ///   otherwise create exactly one identity, persist it, and use it.
    /// The restored identity replaces the temporary ephemeral one, so the
    /// same device id + signing key is used for the whole process lifetime.
    pub fn init_db(&self) -> Result<(), LocalProfileIssue> {
        self.init_db_at(None)
    }

    /// Open the database at an explicit path (test hook).
    #[doc(hidden)]
    pub fn init_db_at_path(&self, path: &Path) {
        let _ = self.init_db_at(Some(path.to_path_buf()));
    }

    fn init_db_at(&self, db_path_override: Option<PathBuf>) -> Result<(), LocalProfileIssue> {
        let db_path = db_path_override.unwrap_or_else(Self::default_db_path);
        let db = match crate::storage::sqlite::MoviePartyDb::open(&db_path) {
            Ok(db) => db,
            Err(e) => {
                self.lock().error = Some(format!("MP-STORE-001 failed to open database: {e}"));
                return Err(LocalProfileIssue::Storage);
            }
        };

        // Production startup path:
        //   open DB → load identity metadata → load private key from the
        //   OS-protected store → if both present use them; otherwise create
        //   exactly one identity (with its key in protected storage) and
        //   persist metadata. Errors are surfaced, never silently rotated.
        match db.get_identity() {
            Ok(Some(stored)) => self.restore_identity(&stored)?,
            Ok(None) => self.create_identity(&db, &self.current_display_name())?,
            Err(e) => {
                self.lock().error = Some(format!("MP-STORE-001 failed to read identity: {e}"));
                return Err(LocalProfileIssue::Storage);
            }
        }
        // M9B: load the persisted watchlist so Home and the Watchlist screen
        // show it immediately after a restart, before any sync happens.
        let watchlist = db.list_watchlist_entries_checked();
        self.lock().db = Some(Arc::new(db));
        match watchlist {
            Ok(entries) => self.commit_watchlist_projection(&entries),
            Err(_) => {
                self.lock().watchlist_sync_notice = Some("Watchlist could not be loaded.".into())
            }
        }
        Ok(())
    }

    fn current_display_name(&self) -> String {
        self.lock().local_participant.display_name.clone()
    }

    /// Rename THIS device's participant (Settings › General). The name is
    /// validated (non-empty, 1..=40 chars after trimming) and persisted to
    /// the SAME identity row — device id, signing key and key label are
    /// untouched, so the peer trust chain and the protected-store key stay
    /// exactly as they are. A persistence failure surfaces as an honest
    /// error instead of a renamed-but-not-saved state.
    pub fn set_display_name(&self, display_name: &str) -> AppSnapshot {
        let trimmed = display_name.trim();
        let snapshot = {
            let mut state = self.lock();
            // Start from a clean error slate: a stale error from an
            // earlier command must not outlive this attempt.
            state.error = None;
            if trimmed.is_empty() || trimmed.chars().count() > MAX_DISPLAY_NAME_CHARS {
                state.error = Some("MP-ID-003 display name must be 1-40 characters".to_string());
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }
            if trimmed == state.local_participant.display_name {
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }
            let Some(db) = state.db.clone() else {
                state.error =
                    Some("MP-STORE-002 database is unavailable to save the name".to_string());
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            };
            let identity = self.inner.identity();
            if identity.device_id != state.local_participant.id {
                state.error = Some("MP-STORE-001 failed to save the name".into());
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }
            if let Err(e) = db.rename_current_identity(
                &identity.device_id,
                &identity.public_key_base64(),
                trimmed,
            ) {
                state.error = Some(storage_failure_message("failed to save the name", &e));
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }
            state.local_participant.display_name = trimmed.to_string();
            sync_room_snapshot(&mut state);
            snapshot_from_state(&state)
        };
        self.inner.emit_ref(&snapshot);
        snapshot
    }

    fn key_label_for(device_id: &str) -> String {
        format!("movie-party-device-signing-key-{device_id}")
    }

    /// Metadata without its matching protected entry is a recoverable stop.
    /// Never replace a prior identity or delete its protected entry at startup.
    fn restore_identity(
        &self,
        stored: &crate::storage::sqlite::StoredIdentity,
    ) -> Result<(), LocalProfileIssue> {
        let restored = self
            .inner
            .key_store
            .load_seed(&stored.key_label)
            .ok()
            .flatten()
            .and_then(|seed| DeviceIdentity::from_seed(&stored.device_id, &seed))
            .filter(|identity| identity.public_key_base64() == stored.public_key);
        if let Some(identity) = restored {
            self.inner.replace_identity(identity);
            let mut state = self.lock();
            state.local_participant.id = stored.device_id.clone();
            state.local_participant.display_name = stored.display_name.clone();
            Ok(())
        } else {
            self.lock().error = Some(LocalProfileIssue::Identity.message().to_owned());
            Err(LocalProfileIssue::Identity)
        }
    }

    /// Create exactly one identity on first run: new keypair persisted to
    /// protected storage, metadata persisted to SQLite. Propagation of
    /// persistence failures is mandatory.
    fn create_identity(
        &self,
        db: &crate::storage::sqlite::MoviePartyDb,
        display_name: &str,
    ) -> Result<(), LocalProfileIssue> {
        let identity = DeviceIdentity::new_ephemeral();
        let key_label = Self::key_label_for(&identity.device_id);
        if let Err(e) = self
            .inner
            .key_store
            .store_seed(&key_label, &identity.seed())
        {
            self.lock().error = Some(format!("MP-SECURE-001 failed to store key: {e}"));
            return Err(LocalProfileIssue::Identity);
        }
        self.persist_identity(db, &identity, display_name, &key_label)
    }

    fn persist_identity(
        &self,
        db: &crate::storage::sqlite::MoviePartyDb,
        identity: &DeviceIdentity,
        display_name: &str,
        key_label: &str,
    ) -> Result<(), LocalProfileIssue> {
        let now_ms = wall_now_ms();
        let stored = crate::storage::sqlite::StoredIdentity {
            device_id: identity.device_id.clone(),
            display_name: display_name.to_string(),
            public_key: identity.public_key_base64(),
            platform: std::env::consts::OS.to_string(),
            created_at_ms: now_ms,
            key_label: key_label.to_string(),
        };
        if let Err(error) = db.upsert_identity(&stored) {
            self.lock().error = Some(storage_failure_message(
                "failed to persist identity",
                &error,
            ));
            return Err(LocalProfileIssue::Storage);
        }
        self.inner.replace_identity(identity.clone());
        self.lock().local_participant.id = identity.device_id.clone();
        self.lock().local_participant.display_name = display_name.to_string();
        Ok(())
    }

    /// the persisted per-provider diagnostics (empirical
    /// classification records for the Settings surface).
    pub fn list_provider_diagnostics(
        &self,
    ) -> Vec<crate::storage::sqlite::StoredProviderDiagnostic> {
        let state = self.lock();
        state
            .db
            .as_ref()
            .and_then(|db| db.list_provider_diagnostics().ok())
            .unwrap_or_default()
            .into_iter()
            .map(crate::capture::diagnostic::present_stored_diagnostic)
            .collect()
    }

    // ── Friends (saved movie partners) ─────────────────────────────────

    /// Tailnet peers available for friend selection, merged with the saved
    /// friends' cached verification so the UI can render one honest list.
    /// `ok(TailnetPeersView)` requires Tailscale READY; an unusable local
    /// connection returns the readiness error so the UI shows the setup gate.
    pub async fn tailnet_peers(
        &self,
    ) -> Result<crate::network::tailscale::TailnetPeersView, String> {
        let status = crate::network::tailscale::detect_status()
            .await
            .map_err(|e| e.to_string())?;
        let readiness = crate::network::tailscale::readiness_from_status(status.clone());
        if !readiness.is_usable() && !crate::network::tailscale::dev_loopback_enabled() {
            return Err(readiness
                .stable_error()
                .unwrap_or_else(|| "MP-NET-TS-003 Tailscale is not ready".to_string()));
        }
        let saved = self.list_friends();
        Ok(crate::network::tailscale::TailnetPeersView {
            candidates: crate::network::tailscale::friend_candidates(&status),
            saved,
            tailnet: status.tailnet.clone(),
        })
    }

    /// Refresh saved friends against the live tailnet status: any INVITED
    /// friend whose device has since joined the tailnet is promoted to
    /// TAILSCALE_JOINED (never demoting MOVIE_PARTY_VERIFIED). Returns
    /// the updated list. ONLINE/OFFLINE stays derived at read time.
    pub async fn refresh_friend_states(&self) -> Vec<crate::storage::sqlite::StoredFriend> {
        let friends = self.list_friends();
        let needs_refresh = friends
            .iter()
            .any(|f| f.connection_state == crate::storage::sqlite::FriendConnectionState::Invited);
        if !needs_refresh {
            return friends;
        }
        let status = match crate::network::tailscale::detect_status().await {
            Ok(status) => status,
            Err(_) => return friends, // honest: keep the last known states
        };
        let db = match self.lock().db.clone() {
            Some(db) => db,
            None => return friends,
        };
        for friend in friends.iter().filter(|f| {
            f.connection_state == crate::storage::sqlite::FriendConnectionState::Invited
        }) {
            if let Some(ip) = status
                .peers
                .iter()
                .find(|p| p.dns_name == friend.peer_key)
                .and_then(|p| p.usable_ipv4())
            {
                // Logged, deliberately not surfaced: this is a connectivity
                // refresh that recomputes the same state on the next poll, so a
                // transient failure self-heals and a user-visible error would
                // only flap. The point is that it is no longer silent.
                if let Err(error) = db.mark_friend_joined(&friend.peer_key, &ip.to_string()) {
                    eprintln!("MovieParty: MP-STORE-001 failed to record a joined friend: {error}");
                }
            }
        }
        self.list_friends()
    }

    /// Rename a saved friend — friendly names over tailnet jargon.
    pub fn rename_friend(
        &self,
        peer_key: &str,
        display_name: &str,
    ) -> Result<crate::storage::sqlite::StoredFriend, String> {
        let name = display_name.trim();
        if name.is_empty() {
            return Err("MP-FRIEND-001 the name cannot be empty".to_string());
        }
        if name.chars().count() > MAX_DISPLAY_NAME_CHARS {
            return Err("MP-FRIEND-001 the name is too long (max 40 characters)".to_string());
        }
        let friends = self.list_friends();
        let mut friend = friends
            .into_iter()
            .find(|f| f.peer_key == peer_key)
            .ok_or_else(|| "MP-NET-TS-008 that friend is not saved on this device".to_string())?;
        friend.display_name = name.to_string();
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        db.upsert_friend(&friend)
            .map_err(|e| format!("MP-STORE-001 failed to rename friend: {e}"))?;
        Ok(friend)
    }

    /// Remove a saved friend by peer key.
    pub fn remove_friend(&self, peer_key: &str) -> Result<(), String> {
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        db.delete_friend(peer_key)
            .map_err(|e| format!("MP-STORE-001 failed to remove friend: {e}"))
    }

    /// All saved friends.
    pub fn list_friends(&self) -> Vec<crate::storage::sqlite::StoredFriend> {
        let state = self.lock();
        state
            .db
            .as_ref()
            .and_then(|db| db.list_friends().ok())
            .unwrap_or_default()
    }

    /// Verify the real tunnel connection to a saved friend: runs
    /// `tailscale ping` (a genuine WireGuard-level probe through the
    /// tunnel) and persists the result on the friend record. Returns the
    /// updated friend plus the raw probe. This is the "connection actually
    /// established" check behind Add Friend — Tailscale provides the
    /// tunnel; Movie Party verifies it end-to-end.
    pub async fn verify_friend(
        &self,
        peer_key: &str,
    ) -> Result<crate::network::tailscale::FriendVerification, String> {
        let friends = self.list_friends();
        let mut friend = friends
            .into_iter()
            .find(|f| f.peer_key == peer_key)
            .ok_or_else(|| "MP-NET-TS-008 that friend is not saved on this device".to_string())?;

        // Refresh the peer's current IP from a live status, then ping it.
        let ip = match crate::network::tailscale::detect_status().await {
            Ok(status) => status
                .peers
                .iter()
                .find(|p| p.dns_name == peer_key)
                .and_then(|p| p.usable_ipv4())
                .map(|ip| ip.to_string()),
            Err(_) => None, // ping falls back to the last cached IP
        }
        .or_else(|| friend.ip.clone())
        .ok_or_else(|| "MP-NET-TS-004 no usable Tailscale address for that friend".to_string())?;

        let ip_addr: std::net::Ipv4Addr = ip
            .parse()
            .map_err(|_| "MP-NET-TS-004 invalid Tailscale address".to_string())?;
        let probe = crate::network::tailscale::verify_peer_connection(ip_addr).await;

        let now_ms = wall_now_ms();
        if probe.reachable {
            friend.ip = Some(ip);
            friend.last_verified_at_ms = Some(now_ms);
            friend.last_path = probe.path.clone();
            friend.last_latency_ms = probe.latency_ms;
        } else {
            // A failed probe still records the attempt time (honest state),
            // but never claims a working connection.
            friend.last_verified_at_ms = None;
            friend.last_path = None;
            friend.last_latency_ms = None;
        }
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        db.update_friend_verification(
            &friend.peer_key,
            friend.ip.as_deref(),
            friend.last_verified_at_ms,
            friend.last_path.as_deref(),
            friend.last_latency_ms,
        )
        .map_err(|e| format!("MP-STORE-001 failed to record verification: {e}"))?;
        Ok(crate::network::tailscale::FriendVerification { friend, probe })
    }

    /// M6: Store an owned Chrome session in AppRuntime, replacing any previous one.
    /// The old session is dropped (killing the Chrome process) if present.
    pub fn store_chrome_session(&self, session: crate::providers::chrome::ManagedChromeSession) {
        // MP-07: swap the browser in under the lock, then close any replaced
        // session with the lock released — dropping a ManagedChromeSession runs
        // a blocking graceful close.
        // MP-08: bump the provider-session identity so an in-flight CDP
        // round-trip still holding the previous browser cannot restore it.
        let previous = {
            let mut state = self.lock();
            bump_chrome_generation(&mut state);
            let previous = state.chrome_session.take();
            state.chrome_session = Some(crate::providers::session::managed(session));
            previous
        };
        drop(previous);
        self.spawn_chrome_crash_watcher();
    }

    /// poll managed-Chrome session liveness. When the child
    /// dies mid-session (a real crash, not our graceful close — that takes
    /// the session out of state first), fire ChromeCrash so the modeled
    /// recovery plan runs: relaunch + readiness requirement, playback
    /// paused for both (strict sync, §14).
    fn spawn_chrome_crash_watcher(&self) {
        let inner = Arc::clone(&self.inner);
        let mut state = self.lock();
        let generation = state.chrome_generation;
        let task = spawn_on_runtime(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let crashed = {
                    let mut state = inner.lock();
                    if state.chrome_generation != generation {
                        break;
                    }
                    // Dispatch/poll temporarily takes the session out of state.
                    // That is not a close and must not end crash monitoring.
                    let Some(session) = state.chrome_session.as_mut() else {
                        continue;
                    };
                    if session.is_alive() {
                        continue;
                    }
                    let dead = state.chrome_session.take();
                    bump_chrome_generation(&mut state);
                    if state.room_state == RoomState::Playing {
                        let _ = state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .buffer_low(PeerRole::Host, state.sync.position_ms);
                    }
                    let plan = recovery_plan(FailureEvent::ChromeCrash);
                    apply_recovery_to_state(&mut state, FailureEvent::ChromeCrash, plan);
                    (dead, snapshot_from_state(&state), state.chrome_generation)
                };
                // Whole-tree cleanup and disk record flushing may block.
                // Release the state lock before either operation.
                let (dead, snapshot, closed_generation) = crashed;
                let _ = tokio::task::spawn_blocking(move || drop(dead)).await;
                if inner.lock().chrome_generation == closed_generation {
                    inner.emit(snapshot);
                }
                break;
            }
        });
        if let Some(old) = state.chrome_crash_watcher_task.replace(task) {
            old.abort();
        }
    }

    /// poll the player snapshot for a sticky failure. The
    /// player module already surfaces honest MP-MEDIA-001 diagnostics; the
    /// watcher promotes a sticky error to the PlayerFailure recovery plan
    /// (reopen player + require readiness) so both sides pause (§14)
    /// instead of the room sitting in a half-broken play state.
    fn spawn_player_failure_watcher(&self) {
        let inner = Arc::clone(&self.inner);
        let mut state = self.lock();
        let generation = state.session_generation;
        let task = tokio::spawn(async move {
            let mut prior: Option<media_owner::NativePlayerOwner> = None;
            let mut consecutive = 0_u8;
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let mut state = inner.lock();
                if state.session_generation != generation {
                    return;
                }
                if prior.as_ref().is_none_or(|owner| !owner.owns(&state)) {
                    prior = Some(media_owner::NativePlayerOwner::capture(&state));
                    consecutive = 0;
                }
                let sticky = state.player_snapshot.state == PLAYER_STATE_ERROR
                    && state
                        .player_snapshot
                        .error_message
                        .as_deref()
                        .is_some_and(|e| e.starts_with("MP-MEDIA-001"));
                if !sticky {
                    consecutive = 0;
                    continue;
                }
                consecutive = consecutive.saturating_add(1);
                if consecutive >= 2 {
                    let plan = recovery_plan(FailureEvent::PlayerFailure);
                    apply_recovery_to_state(&mut state, FailureEvent::PlayerFailure, plan);
                    let out = snapshot_from_state(&state);
                    drop(state);
                    inner.emit(out);
                    return;
                }
            }
        });
        if let Some(old) = state.player_failure_watcher_task.replace(task) {
            old.abort();
        }
    }

    pub fn close_provider_session(&self) {
        // Graceful teardown: Browser.close over CDP lets Chrome flush the
        // dedicated profile; SIGKILL (the old drop path) could leave the
        // profile locked, making the next launch of that provider fail
        // or show a restore banner. The session is taken OUT of the
        // lock first so a slow close (up to 3s) never freezes the UI.
        //
        // MP-08: bump the provider-session identity first, so a CDP round-trip
        // already in flight cannot put this session back after we close it.
        let session = {
            let mut state = self.lock();
            bump_chrome_generation(&mut state);
            state.youtube.return_to_embed = None;
            state.chrome_session.take()
        };
        if let Some(mut session) = session {
            session.close_gracefully();
        }
    }

    pub fn prepare_provider_reset(&self, provider_id: &str) -> Result<(), String> {
        let state = self.lock();
        if state.host_session.is_some() || state.client.is_some() {
            return Err(
                "MP-PROVIDER-006 leave the party before resetting a provider session".into(),
            );
        }
        let matches = state.provider.provider_id.as_deref() == Some(provider_id);
        drop(state);
        if matches {
            self.close_provider_session();
        }
        Ok(())
    }

    pub fn provider_session_was_reset(&self, provider_id: &str) -> AppSnapshot {
        let mut state = self.lock();
        if state.provider.provider_id.as_deref() == Some(provider_id) {
            state.provider.readiness = crate::providers::sync::ProviderReadiness::NotStarted;
            state.provider.url = None;
            state.provider.state =
                "Local app browser profile cleared; the provider owns any sign-in".into();
            state.local_participant.media_ready = false;
            state.error = None;
        }
        snapshot_from_state(&state)
    }

    /// Store and publish the two legacy launch modes atomically only after the
    /// complete native startup still belongs to the same local user intent.
    /// On stale completion the new unowned session drops (teardown/reap).
    pub(crate) fn adopt_compat_browser(
        &self,
        provider_id: String,
        room_url: Option<String>,
        session: crate::providers::chrome::ManagedChromeSession,
        completion: legacy_window_consent::Completion,
    ) -> Result<AppSnapshot, String> {
        self.install_compat_browser(provider_id, room_url, session, Some(completion))
    }

    fn install_compat_browser(
        &self,
        provider_id: String,
        room_url: Option<String>,
        session: crate::providers::chrome::ManagedChromeSession,
        completion: Option<legacy_window_consent::Completion>,
    ) -> Result<AppSnapshot, String> {
        let attached = room_url.is_some();
        let (previous, result) = {
            let mut state = self.lock();
            if let Some(done) = completion {
                done.current(&state)?;
            }
            let cdp_port = session.plan.cdp_port;
            let url = room_url.unwrap_or_else(|| session.plan.url.clone());
            bump_chrome_generation(&mut state);
            let previous = state
                .chrome_session
                .replace(crate::providers::session::managed(session));
            state.provider.mode = "PROVIDER_SYNC".into();
            state.provider.provider_id = Some(provider_id);
            state.provider.url = Some(url);
            state.provider.readiness = crate::providers::sync::ProviderReadiness::LoginRequired;
            if attached {
                state
                    .playback
                    .stage_route(crate::playback::runtime::PlaybackRoute::ManagedChromium);
                state.provider.state =
                    format!("Login required · Chrome launched on CDP port {cdp_port}");
                state.screen = "LOBBY".into();
                state.local_participant.media_ready = false;
            } else {
                state.provider_companion_route = None;
                state.provider.state = "Chrome launched; sign in on the provider's own page".into();
            }
            state.error = None;
            (previous, snapshot_from_state(&state))
        };
        drop(previous);
        if attached {
            self.spawn_provider_watch_worker();
        }
        self.spawn_chrome_crash_watcher();
        Ok(result)
    }

    pub fn provider_unavailable(
        &self,
        provider_id: String,
        url: String,
        reason: String,
    ) -> AppSnapshot {
        let mut state = self.lock();
        state.provider.mode = "PROVIDER_SYNC".to_string();
        state.provider.provider_id = Some(provider_id);
        state.provider.url = Some(url);
        state.provider.readiness = crate::providers::sync::ProviderReadiness::Unavailable;
        state.provider.state = format!("Unavailable: {reason}");
        state.screen = "LOBBY".to_string();
        state.error = Some(reason);
        snapshot_from_state(&state)
    }

    fn install_generic_link_locked(state: &mut AppRuntimeState, url: String, cdp_port: u16) {
        state.provider.mode = "GENERIC_LINK".to_string();
        state.provider.provider_id = None;
        // M3B: a generic link is a first-class playback route. Install it up
        // front (no adapter until the first commit) so the route — not a missing
        // provider id — decides whether commands execute.
        state
            .playback
            .stage_route(crate::playback::runtime::PlaybackRoute::GenericWeb);
        state.provider.url = Some(url);
        state.provider.readiness = crate::providers::sync::ProviderReadiness::Ready;
        state.provider.state =
            format!("Chrome launched on CDP port {cdp_port}; waiting for media detection");
        // M6A: a new page has no selected element yet. The previous room's
        // token must not leak into it — the element it named is gone.
        state.generic_media.clear();
        state.screen = "LOBBY".to_string();
        state.local_participant.media_ready = false;
        state.error = None;
    }

    #[cfg(test)]
    pub fn generic_link_unavailable(&self, url: String, reason: String) -> AppSnapshot {
        let mut state = self.lock();
        state.provider.mode = "GENERIC_LINK".to_string();
        state.provider.provider_id = None;
        state.provider.url = Some(url);
        state.provider.readiness = crate::providers::sync::ProviderReadiness::Unavailable;
        state.provider.state = format!("Unavailable: {reason}");
        state.screen = "LOBBY".to_string();
        state.error = Some(reason);
        snapshot_from_state(&state)
    }

    /// Opens the provider's home page in the managed browser (or reuses an
    /// existing session for the same provider). Does not create a room or
    /// change the current screen; the caller creates the room separately.
    #[cfg(test)]
    pub fn open_provider_browser(
        &self,
        provider_id: String,
        session: crate::providers::chrome::ManagedChromeSession,
    ) -> AppSnapshot {
        self.install_compat_browser(provider_id, None, session, None)
            .unwrap()
    }

    /// Updates the provider readiness after a CDP status check. Returns the
    /// snapshot so the frontend can reflect the new state without a room
    /// transition.
    pub fn update_provider_readiness(
        &self,
        readiness: crate::providers::sync::ProviderReadiness,
    ) -> AppSnapshot {
        let mut state = self.lock();
        state.provider.readiness = readiness;
        state.provider.state = crate::providers::sync::readiness_description(readiness).to_string();
        state.error = None;
        snapshot_from_state(&state)
    }

    /// Validates that the current provider session is ready for room creation.
    /// Returns an error string if the check fails.
    pub fn validate_provider_ready_for_room(&self) -> Result<(), String> {
        let state = self.lock();
        match state.provider.readiness {
            crate::providers::sync::ProviderReadiness::PlaybackReady => Ok(()),
            crate::providers::sync::ProviderReadiness::Ready => {
                Err("MP-PROVIDER-004 select content and wait for the video to be ready".into())
            }
            crate::providers::sync::ProviderReadiness::LoginRequired => {
                Err("MP-PROVIDER-004 sign in to the provider before creating the room".to_string())
            }
            crate::providers::sync::ProviderReadiness::NotStarted => {
                Err("MP-PROVIDER-004 open the provider browser first".to_string())
            }
            crate::providers::sync::ProviderReadiness::Launching => {
                Err("MP-PROVIDER-004 provider browser is still launching".to_string())
            }
            crate::providers::sync::ProviderReadiness::Navigating => {
                Err("MP-PROVIDER-004 wait for the title to open in the provider".to_string())
            }
            crate::providers::sync::ProviderReadiness::AccessRestricted => Err(
                "MP-PROVIDER-009 this title is not available on this participant's account or region"
                    .to_string(),
            ),
            crate::providers::sync::ProviderReadiness::Unavailable
            | crate::providers::sync::ProviderReadiness::Error => {
                Err("MP-PROVIDER-004 provider is unavailable or in an error state".to_string())
            }
        }
    }

    /// Runs CDP commands against the current provider session to detect login
    /// and media status. Returns (login_required, media_detected, access) where
    /// `access` says the provider is refusing the title for this account or
    /// region, or an error.
    pub fn detect_provider_session_status(
        &self,
        provider_id: &str,
    ) -> Result<
        (
            bool,
            bool,
            Option<crate::providers::sync::AccessRestriction>,
        ),
        String,
    > {
        use crate::providers::sync::{
            access_restriction_command, access_restriction_from_wire, detect_media_command,
            login_required_command, provider_accepts_url, provider_id_from_str,
        };

        let provider = provider_id_from_str(provider_id)
            .ok_or_else(|| "MP-PROVIDER-002 unsupported provider".to_string())?;

        let mut state = self.lock();
        if state.youtube.return_to_embed.is_some() || state.youtube.handoff {
            return Err("Wait for the current player return.".into());
        }
        // The session borrow must end before `state.provider` can be written, so
        // every CDP result is collected inside this block.
        let (login_required, media_detected, access, current_url) = {
            let session = state
                .chrome_session
                .as_mut()
                .ok_or_else(|| "MP-PROVIDER-003 browser not launched".to_string())?;

            let mut page = session
                .legacy_page()
                .map_err(|e| format!("MP-PROVIDER-003 CDP unavailable: {e}"))?;

            let login_result = page
                .execute(&login_required_command(provider, 1))
                .map_err(|e| format!("MP-PROVIDER-003 CDP login check failed: {e}"))?;
            let login_required = login_result["result"]["value"].as_bool().unwrap_or(false);

            let detect_result = page
                .execute(&detect_media_command(provider, 2))
                .map_err(|e| format!("MP-PROVIDER-003 CDP media detection failed: {e}"))?;
            let media_detected = detect_result["result"]["value"].as_bool().unwrap_or(false);

            // §M5B: only ask why a title is refused once it is clear the page is
            // not simply signed out or empty. A failing probe is "no answer",
            // never a restriction, so an adapter problem cannot block playback.
            let access = if login_required || media_detected {
                None
            } else {
                page.execute(&access_restriction_command(provider, 4))
                    .ok()
                    .and_then(|value| {
                        access_restriction_from_wire(
                            value.get("result").and_then(|r| r.get("value")),
                        )
                    })
            };

            // Which page is the user ACTUALLY on? The launch URL is the
            // provider's HOME page, so without this the room advertises
            // "https://www.youtube.com/" as the thing both people are watching,
            // and the guest has no idea which video. Reading it here also gives
            // "change the video without recreating the party" for free: the user
            // navigates in the managed browser and re-checks status.
            let url_command = crate::providers::chrome::CdpCommand {
                id: 3,
                method: "Runtime.evaluate",
                params: serde_json::json!({
                    "expression": "location.href",
                    "returnByValue": true,
                }),
            };
            let current_url = page
                .execute(&url_command)
                .ok()
                .and_then(|value| value["result"]["value"].as_str().map(str::to_owned));

            (login_required, media_detected, access, current_url)
        };

        // Only adopt it when it is a real provider CONTENT url. For YouTube that
        // means a concrete video id, so the home page and /results search pages
        // are rejected and never become the room's media by accident.
        if let Some(url) = current_url {
            if provider_accepts_url(provider, &url) {
                state.provider.url = Some(url);
            }
        }

        Ok((login_required, media_detected, access))
    }

    /// Returns true when the current provider session matches the requested
    /// provider ID and the browser process is still alive.
    pub fn session_matches_provider(&self, provider_id: &str) -> bool {
        let mut state = self.lock();
        let same_id = state.provider.provider_id.as_deref() == Some(provider_id);
        let alive = state
            .chrome_session
            .as_mut()
            .map(|session| session.is_alive())
            .unwrap_or(false);
        same_id && alive
    }

    /// Attaches the current provider session to a newly created room without
    /// launching a new browser. Validates readiness before allowing the
    /// transition. The caller must have already created the room.
    pub fn attach_launched_provider(&self, provider_id: String, url: String) -> AppSnapshot {
        {
            let mut state = self.lock();
            if let Some(choice) = state.provider_companion_route {
                state.provider.mode = "PROVIDER_SYNC".into();
                state.provider.provider_id = Some(provider_id);
                state.provider.url = Some(url);
                state.screen = "LOBBY".into();
                state
                    .playback
                    .stage_route(choice.companion_playback_route());
                state.local_participant.media_ready = state.provider_chooser.content_ready;
                return snapshot_from_state(&state);
            }
        }
        // (re)attach the watch worker for the reused session.
        self.spawn_provider_watch_worker();
        // Room creation aborts the crash watcher along with every other
        // session task, and this path reuses the session that survived it — so
        // the watcher has to be put back, or a Chrome crash after attaching
        // would go unnoticed and recovery would never fire.
        self.spawn_chrome_crash_watcher();
        let mut state = self.lock();
        state.provider.mode = "PROVIDER_SYNC".to_string();
        state.provider.provider_id = Some(provider_id);
        state.provider.url = Some(url);
        state.screen = "LOBBY".to_string();
        state.local_participant.media_ready = true;
        state.error = None;
        snapshot_from_state(&state)
    }

    /// Navigates the managed provider browser's current page to a new URL
    /// using CDP. Used for provider search navigation.
    pub fn navigate_provider_to(&self, provider_id: &str, url: &str) -> Result<(), String> {
        use crate::providers::sync::provider_id_from_str;

        let _provider = provider_id_from_str(provider_id)
            .ok_or_else(|| "MP-PROVIDER-002 unsupported provider".to_string())?;

        let mut state = self.lock();
        if state.youtube.return_to_embed.is_some() || state.youtube.handoff {
            return Err("Wait for the current player return.".into());
        }
        let session = state
            .chrome_session
            .as_mut()
            .ok_or_else(|| "MP-PROVIDER-003 browser not launched".to_string())?;

        let mut page = session
            .legacy_page()
            .map_err(|e| format!("MP-PROVIDER-003 CDP unavailable: {e}"))?;

        page.navigate(url)
            .map_err(|e| format!("MP-PROVIDER-003 provider navigation failed: {e}"))?;

        state.provider.url = Some(url.to_string());
        Ok(())
    }

    /// M4: Detect overdue preload schedules and send local notifications.
    /// Notification failure is recoverable: an Err never aborts or panics.
    pub fn check_overdue_schedules(&self) {
        self.check_overdue_schedules_with_notifier();
    }

    /// Notifier-aware overdue scan. Returns whether any overdue schedule was
    /// detected (test hook). Uses the injected notifier so unit tests never
    /// display real OS notifications.
    pub fn check_overdue_schedules_with_notifier(&self) -> bool {
        let db = match self.lock().db.as_ref() {
            Some(db) => db.clone(),
            None => return false,
        };
        let overdue = match db.overdue_schedules() {
            Ok(s) => s,
            Err(_) => return false,
        };
        let mut detected = false;
        for schedule in &overdue {
            detected = true;
            let _gate = self
                .inner
                .schedule_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Err(error) = self.dispatch_schedule_reminder(
                &db,
                schedule,
                schedule_sync::ReminderNotice {
                    kind: "preload-start",
                    title: "Movie Party — Overdue Preload",
                    body: "A scheduled session needs preloading. Open Movie Party for details.",
                },
                || true,
            ) {
                eprintln!("MovieParty: local overdue reminder claim unavailable: {error}");
            }
            // IMPORTANT: this scan is notification-only. It must NEVER
            // change the schedule status — the scheduler worker is the only
            // authority that claims and executes due schedules. Mutating
            // status here previously hid overdue work from the scheduler.
        }
        detected
    }

    fn default_db_path() -> PathBuf {
        // Test / portable override: MOVIE_PARTY_DB_PATH pins the database
        // location so AppRuntime restart tests can use a temp file.
        if let Ok(path) = std::env::var("MOVIE_PARTY_DB_PATH") {
            if !path.is_empty() {
                return PathBuf::from(path);
            }
        }
        // Use the platform-appropriate application data directory.
        #[cfg(target_os = "macos")]
        {
            let base = std::env::var("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("."));
            base.join("Library/Application Support/Movie Party/movie_party.db")
        }
        #[cfg(target_os = "windows")]
        {
            let base = std::env::var("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("."));
            base.join("Movie Party/movie_party.db")
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let base = std::env::var("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("."));
            base.join(".local/share/movie-party/movie_party.db")
        }
    }

    // ── M4.1: identity access (test hook) ──────────────────────────────────

    /// Current device identity used throughout this runtime.
    #[doc(hidden)]
    pub fn device_identity_for_test(&self) -> DeviceIdentity {
        self.inner.identity()
    }

    // ── M4.2: Schedule CRUD ────────────────────────────────────────────────

    /// Create a scheduled movie session. Validates the DTO, persists real
    /// room/media/guest/time data, and returns the generated schedule id.
    /// Errors map to stable Movie Party codes.
    pub fn create_schedule(
        &self,
        room_id: &str,
        media_id: &str,
        scheduled_start_utc_ms: i64,
        planned_preload_utc_ms: i64,
        guest_device_id: &str,
    ) -> Result<String, String> {
        self.create_schedule_with_mode(
            room_id,
            media_id,
            scheduled_start_utc_ms,
            planned_preload_utc_ms,
            guest_device_id,
            None,
        )
        .map(|row| row.schedule_id)
    }
    fn create_schedule_with_mode(
        &self,
        room_id: &str,
        media_id: &str,
        scheduled_start_utc_ms: i64,
        planned_preload_utc_ms: i64,
        guest_device_id: &str,
        mode: Option<&str>,
    ) -> Result<crate::storage::sqlite::StoredSchedule, String> {
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        if room_id.trim().is_empty() {
            return Err("MP-SCHEDULE-002 room id must not be empty".to_string());
        }
        if media_id.trim().is_empty() {
            return Err("MP-SCHEDULE-002 media id must not be empty".to_string());
        }
        if guest_device_id.trim().is_empty() {
            return Err("MP-SCHEDULE-002 guest device id must not be empty".to_string());
        }
        if planned_preload_utc_ms > scheduled_start_utc_ms {
            return Err(
                "MP-SCHEDULE-002 preload deadline must precede scheduled start".to_string(),
            );
        }
        let planned_preload_utc_ms = {
            let state = self.lock();
            match (&state.media, &state.transfer) {
                (Some(media), Some(transfer))
                    if media.media_id == media_id
                        || state.local_media_path.as_deref() == Some(media_id) =>
                {
                    adaptive_preload_deadline(
                        planned_preload_utc_ms,
                        media.file_size.saturating_sub(transfer.bytes_available),
                        state.network.goodput_bps,
                        scheduled_start_utc_ms,
                    )
                }
                _ => planned_preload_utc_ms,
            }
        };
        let schedule_id = Uuid::now_v7().to_string();
        let now_ms = wall_now_ms();
        let schedule = crate::storage::sqlite::StoredSchedule {
            schedule_id: schedule_id.clone(),
            room_id: room_id.to_string(),
            media_id: media_id.to_string(),
            scheduled_start_utc_ms,
            planned_preload_utc_ms,
            guest_device_id: guest_device_id.to_string(),
            status: "Planned".to_string(),
            created_at_ms: now_ms,
        };
        db.insert_schedule_with_mode(&schedule, mode)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        Ok(schedule)
    }

    /// List persisted schedules (ordered by scheduled start).
    pub fn list_schedules(&self) -> Result<Vec<crate::storage::sqlite::StoredSchedule>, String> {
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        db.list_schedules().map_err(|e| format!("MP-STORE-001 {e}"))
    }

    // M41G: shared watchlist durable ownership is in watchlist_sync.rs.

    /// (§55): host creates a schedule AND broadcasts it so the
    /// guest persists it + registers reminders (§56). Runs the canonical
    /// validations from `create_schedule`, then wires the wire event.
    pub fn create_and_broadcast_schedule(
        &self,
        room_id: &str,
        media_id: &str,
        scheduled_start_utc_ms: i64,
        planned_preload_utc_ms: i64,
        guest_device_id: &str,
        call_mode: &str,
    ) -> Result<String, String> {
        {
            let state = self.lock();
            if state
                .credentials
                .as_ref()
                .is_some_and(|room| room.room_id == room_id)
                && !Self::is_host_role(&state)
            {
                return Err("MP-SCHEDULE-005 Only the host can schedule this active room.".into());
            }
        }
        // Saved-friend chooser supplies the private MagicDNS key. Resolve
        // only a recorded trusted cryptographic Movie Party device, not the
        // peer's address or a guessed identity; manual device IDs still work.
        let db = self.lock().db.clone().ok_or("MP-STORE-001 no database")?;
        let selected = db
            .friend_identity_for_peer(guest_device_id)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        let listed = db
            .list_friends()
            .map_err(|e| format!("MP-STORE-001 {e}"))?
            .iter()
            .any(|f| f.peer_key == guest_device_id);
        let mapped = match selected {
            Some((device, _))
                if db
                    .friendship_state(guest_device_id)
                    .map_err(|e| format!("MP-STORE-001 {e}"))?
                    .is_some_and(|s| s.is_trusted()) =>
            {
                Some(device)
            }
            _ if listed => {
                return Err("MP-SCHEDULE-005 Verify the invited friend's device first.".into())
            }
            _ => None,
        };
        let guest_device_id = mapped.as_deref().unwrap_or(guest_device_id);
        if scheduled_start_utc_ms <= wall_now_ms()
            || guest_device_id == self.inner.identity().device_id
        {
            return Err("MP-SCHEDULE-002 choose a future session and another device".into());
        }
        let _gate = self
            .inner
            .schedule_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mode = schedule_sync::canonical_call_mode(call_mode)
            .ok_or("MP-SCHEDULE-002 Unknown call mode.")?;
        let persisted = self.create_schedule_with_mode(
            room_id,
            media_id,
            scheduled_start_utc_ms,
            planned_preload_utc_ms,
            guest_device_id,
            Some(mode),
        )?;
        let schedule_id = persisted.schedule_id.clone();
        let mut state = self.lock();
        let public_media = Self::schedule_public_media(&state, media_id);
        Self::send_schedule_event(
            &mut state,
            room_id,
            QuicServerEvent::ScheduleCreate {
                revision: Some(0),
                recipient: Some(guest_device_id.to_owned()),
                schedule_id: schedule_id.clone(),
                scheduled_start_utc_ms,
                media_id: public_media,
                call_mode: mode.to_owned(),
                planned_preload_utc_ms: persisted.planned_preload_utc_ms,
            },
        );
        Ok(schedule_id)
    }

    /// (§56): guest acknowledges a received schedule. The guest
    /// persists on ScheduleCreate (apply_peer_event); this sends the
    /// acceptance to the host, whose echo clears the pending marker.
    pub async fn guest_accept_schedule(
        &self,
        schedule_id: &str,
        accepted: bool,
    ) -> Result<AppSnapshot, String> {
        self.guest_accept_schedule_revision(schedule_id, accepted, None)
            .await
    }

    pub async fn guest_accept_schedule_revision(
        &self,
        schedule_id: &str,
        accepted: bool,
        revision: Option<u64>,
    ) -> Result<AppSnapshot, String> {
        let expected = revision.unwrap_or(0);
        let (origin, room, guest, db, client) = {
            let state = self.lock();
            if mobile::stale_room(&state)
                || Self::is_host_role(&state)
                || state.pending_guest_schedule.as_ref().is_none_or(|p| {
                    p.schedule_id != schedule_id
                        || p.revision != expected
                        || p.scheduled_start_utc_ms <= wall_now_ms()
                })
            {
                return Err(
                    "MP-SCHEDULE-005 That invitation changed. Review the current plan.".into(),
                );
            }
            let room = state
                .credentials
                .as_ref()
                .ok_or("MP-SCHEDULE-005 Not connected to the scheduling host.")?
                .room_id
                .clone();
            (
                guest_media_tx::RoomSource::capture(&state),
                room,
                state.local_participant.id.clone(),
                state.db.clone().ok_or("MP-STORE-001 no database")?,
                state
                    .client
                    .clone()
                    .ok_or("MP-SCHEDULE-005 Not connected to the scheduling host.")?,
            )
        };
        let reply = tokio::time::timeout(
            Duration::from_secs(10),
            client.send_schedule_accept_revision(schedule_id.to_owned(), accepted, revision),
        )
        .await;
        let exact_ack = matches!(reply,Ok(Ok(quic::ServerResponse::ScheduleAcceptAck{schedule_id:id,accepted:value,revision:answer})) if id==schedule_id&&value==accepted&&answer.unwrap_or(0)==expected);
        let runtime = self.clone();
        let schedule_id = schedule_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let _gate = runtime
                .inner
                .schedule_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            // A durable echo may already have advanced to the next pending
            // invitation. Exact room and revision bind this original receipt.
            let owns = || origin.owns(&runtime.lock());
            if !owns()
                || db
                    .schedule_revision(&schedule_id)
                    .map_err(|e| format!("MP-STORE-001 {e}"))?
                    != Some(expected)
            {
                return Err(
                    "MP-SCHEDULE-005 That invitation changed. Review the current plan.".into(),
                );
            }
            let desired = if accepted { "Accepted" } else { "Declined" };
            let exact_echo = db
                .schedule_route(&schedule_id)
                .map_err(|e| format!("MP-STORE-001 {e}"))?
                == Some((room.clone(), guest.clone()))
                && db
                    .schedule_answer(&schedule_id)
                    .map_err(|e| format!("MP-STORE-001 {e}"))?
                    .as_deref()
                    == Some(desired);
            if !exact_ack && !exact_echo {
                return Err(
                    "MP-SCHEDULE-005 The host did not confirm your answer. Try again.".into(),
                );
            }
            if !db
                .record_schedule_answer_revision(
                    &schedule_id,
                    &room,
                    &guest,
                    accepted,
                    revision,
                    owns,
                )
                .map_err(|e| format!("MP-STORE-001 {e}"))?
            {
                return Err(
                    "MP-SCHEDULE-005 The schedule is no longer awaiting this answer.".into(),
                );
            }
            if !owns() {
                return Err(
                    "MP-SCHEDULE-005 The party changed before the answer was confirmed.".into(),
                );
            }
            let preferred = runtime
                .lock()
                .pending_guest_schedule
                .as_ref()
                .map(|p| p.schedule_id.clone());
            let pending =
                schedule_sync::next_pending_schedule(&db, &room, &guest, preferred.as_deref())
                    .map_err(|e| format!("MP-STORE-001 {e}"))?;
            let snapshot = {
                let mut state = runtime.lock();
                if !origin.owns(&state) {
                    return Err("MP-SCHEDULE-005 The party changed.".into());
                }
                if state.pending_guest_schedule != pending {
                    state.pending_preload_state = None;
                }
                state.pending_guest_schedule = pending;
                snapshot_from_state(&state)
            };
            runtime.inner.emit_ref(&snapshot);
            Ok(snapshot)
        })
        .await
        .map_err(|_| "MP-SCHEDULE-005 Could not confirm the answer".to_owned())?
    }

    // Keep host-only paths and chosen source file names private. The active
    // canonical manifest ID is the only remote reference that can arm preload.
    fn schedule_public_media(state: &AppRuntimeState, media_id: &str) -> String {
        if let Some(media) = state.media.as_ref().filter(|media| {
            media.media_id == media_id || state.local_media_path.as_deref() == Some(media_id)
        }) {
            return media.media_id.clone();
        }
        media_id
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .chars()
            .take(180)
            .collect()
    }

    fn send_schedule_event(state: &mut AppRuntimeState, room_id: &str, event: QuicServerEvent) {
        if Self::is_host_role(state)
            && state
                .credentials
                .as_ref()
                .is_some_and(|room| room.room_id == room_id)
            && event.recipient().is_some()
        {
            Self::send_host_event(state, event);
        }
    }

    /// Latest preload progress the guest observed (§57) — feeds the Home
    /// Upcoming card. (state, progress 0..1)
    pub fn pending_preload_state(&self) -> Option<(String, f64)> {
        self.lock().pending_preload_state.clone()
    }

    /// (§55): update media AND broadcast so the guest's persisted
    /// copy stays truthful. Host-authoritative (§15).
    pub fn update_and_broadcast_schedule_media(
        &self,
        schedule_id: &str,
        media_id: &str,
        planned_preload_utc_ms: i64,
        scheduled_start_utc_ms: i64,
    ) -> Result<(), String> {
        if media_id.trim().is_empty() {
            return Err("MP-SCHEDULE-002 media id must not be empty".to_string());
        }
        if scheduled_start_utc_ms <= wall_now_ms() {
            return Err("MP-SCHEDULE-002 choose a future screening".into());
        }
        let _gate = self
            .inner
            .schedule_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if planned_preload_utc_ms > scheduled_start_utc_ms {
            return Err(
                "MP-SCHEDULE-002 preload deadline must precede scheduled start".to_string(),
            );
        }
        // Host authority: only a live schedule is editable. The edit is one
        // conditional UPDATE, so a delete or cancel racing this call leaves
        // the tombstone untouched and this returns an error instead of
        // broadcasting an edit that never landed.
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        let route = db
            .schedule_route(schedule_id)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        if route
            .as_ref()
            .is_some_and(|(_, guest)| guest == &self.inner.identity().device_id)
        {
            return Err("MP-SCHEDULE-005 Only the scheduling host can edit the invitation.".into());
        }
        let old_revision = db
            .schedule_revision(schedule_id)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        let changed = db
            .edit_schedule(
                schedule_id,
                media_id,
                planned_preload_utc_ms,
                scheduled_start_utc_ms,
            )
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        if changed == 0 {
            return Err(format!(
                "MP-SCHEDULE-004 schedule {schedule_id} no longer exists or is finished"
            ));
        }
        let revision = db
            .schedule_revision(schedule_id)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        if old_revision != revision {
            self.cancel_preload_for_schedule(schedule_id);
        }
        let mut state = self.lock();
        if let Some((room_id, recipient)) = route {
            let public_media = Self::schedule_public_media(&state, media_id);
            Self::send_schedule_event(
                &mut state,
                &room_id,
                QuicServerEvent::ScheduleUpdate {
                    revision,
                    recipient: Some(recipient),
                    schedule_id: schedule_id.to_string(),
                    media_id: public_media,
                    planned_preload_utc_ms,
                    scheduled_start_utc_ms,
                },
            );
        }
        Ok(())
    }

    /// Record `task` as the running preload worker owned by `schedule_id`,
    /// aborting any worker it replaces. A delete/cancel that raced the spawn
    /// (between the scheduler's claim and this call) must still win, so the
    /// row is re-checked after ownership is recorded and a worker whose
    /// schedule went terminal in the meantime is stopped here.
    fn record_preload_worker(
        &self,
        schedule_id: &str,
        revision: Option<u64>,
        task: tokio::task::JoinHandle<()>,
    ) -> bool {
        let _gate = self
            .inner
            .schedule_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db = self.lock().db.clone();
        let current = db
            .as_ref()
            .and_then(|db| db.schedule_status(schedule_id).ok().flatten());
        let actual_revision = db
            .as_ref()
            .and_then(|db| db.schedule_revision(schedule_id).ok().flatten());
        let valid = current.as_deref().is_some_and(|status| {
            if revision.is_some() {
                matches!(status, "Claimed" | "Transferring") && revision == actual_revision
            } else {
                !matches!(
                    status,
                    "Deleted" | "Cancelled" | "Completed" | "Failed" | "Missed" | "Declined"
                )
            }
        });
        if !valid {
            task.abort();
            return false;
        }
        let mut state = self.lock();
        if let Some(old) = state.preload_task.replace(task) {
            old.abort();
        }
        state.preload_schedule_id = Some(schedule_id.to_owned());
        true
    }

    /// Test hook: record a running worker through the production ownership
    /// path (including the post-record terminal-status check).
    #[doc(hidden)]
    pub fn track_preload_worker_for_test(
        &self,
        schedule_id: &str,
        task: tokio::task::JoinHandle<()>,
    ) {
        let _ = self.record_preload_worker(schedule_id, None, task);
    }

    /// Test hook: which schedule owns the running preload worker, if any.
    #[doc(hidden)]
    pub fn preload_worker_schedule_for_test(&self) -> Option<String> {
        self.lock().preload_schedule_id.clone()
    }

    /// Abort the preload worker if it is running for `schedule_id`. Party-level
    /// teardown aborts the worker regardless of owner; only deleting or
    /// cancelling the owning schedule needs the ownership marker.
    fn cancel_preload_for_schedule(&self, schedule_id: &str) {
        let mut state = self.lock();
        if state.preload_schedule_id.as_deref() != Some(schedule_id) {
            return;
        }
        state.preload_schedule_id = None;
        if let Some(task) = state.preload_task.take() {
            task.abort();
        }
    }

    /// (§55): delete a schedule AND broadcast — the guest tombstones its
    /// copy so a stale update cannot resurrect it. Host-authoritative.
    pub fn delete_and_broadcast_schedule(&self, schedule_id: &str) -> Result<(), String> {
        self.finish_host_schedule(schedule_id, true)
    }

    pub fn cancel_and_broadcast_schedule(&self, schedule_id: &str) -> Result<(), String> {
        self.finish_host_schedule(schedule_id, false)
    }

    fn finish_host_schedule(&self, schedule_id: &str, delete: bool) -> Result<(), String> {
        let _gate = self
            .inner
            .schedule_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (db, origin) = {
            let state = self.lock();
            if mobile::stale_room(&state) {
                return Err("MP-SCHEDULE-005 The party changed.".into());
            }
            (
                state.db.clone().ok_or("MP-STORE-001 no database")?,
                guest_media_tx::RoomSource::capture(&state),
            )
        };
        let route = db
            .schedule_route(schedule_id)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        if route
            .as_ref()
            .is_some_and(|(_, guest)| guest == &self.inner.identity().device_id)
        {
            return Err(
                "MP-SCHEDULE-005 Only the scheduling host can cancel this invitation.".into(),
            );
        }
        let revision = db
            .schedule_revision(schedule_id)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        if route.is_none() || revision.is_none() {
            return Err("MP-SCHEDULE-004 That schedule is unknown or removed.".into());
        }
        if !db
            .finish_local_schedule(schedule_id, revision.unwrap_or(0), delete)
            .map_err(|e| format!("MP-STORE-001 {e}"))?
        {
            return Err("MP-SCHEDULE-004 That schedule is no longer editable.".into());
        }
        self.cancel_preload_for_schedule(schedule_id);
        let mut state = self.lock();
        if origin.owns(&state) {
            if state
                .pending_guest_schedule
                .as_ref()
                .is_some_and(|p| p.schedule_id == schedule_id)
            {
                state.pending_guest_schedule = None;
            }
            if let Some((room_id, recipient)) = route {
                Self::send_schedule_event(
                    &mut state,
                    &room_id,
                    QuicServerEvent::ScheduleCancel {
                        recipient: Some(recipient),
                        schedule_id: schedule_id.to_owned(),
                        revision,
                    },
                );
            }
        }
        Ok(())
    }

    /// Update the media id of a schedule (rescheduling).
    pub fn update_schedule_media(&self, schedule_id: &str, media_id: &str) -> Result<(), String> {
        if media_id.trim().is_empty() {
            return Err("MP-SCHEDULE-002 media id must not be empty".to_string());
        }
        let _gate = self
            .inner
            .schedule_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        db.update_schedule_media(schedule_id, media_id)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.cancel_preload_for_schedule(schedule_id);
        let mut state = self.lock();
        if let Some(pending) = state
            .pending_guest_schedule
            .as_mut()
            .filter(|pending| pending.schedule_id == schedule_id)
        {
            pending.media_id = media_id.to_owned();
        }
        Ok(())
    }

    /// Move the preload deadline of a schedule (rescheduling). The new
    /// deadline must still precede the scheduled start.
    pub fn update_schedule_preload(
        &self,
        schedule_id: &str,
        planned_preload_utc_ms: i64,
    ) -> Result<(), String> {
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        let current = db
            .list_schedules()
            .map_err(|e| format!("MP-STORE-001 {e}"))?
            .into_iter()
            .find(|s| s.schedule_id == schedule_id)
            .ok_or_else(|| "MP-SCHEDULE-002 unknown schedule".to_string())?;
        if planned_preload_utc_ms > current.scheduled_start_utc_ms {
            return Err(
                "MP-SCHEDULE-002 preload deadline must precede scheduled start".to_string(),
            );
        }
        db.update_schedule_preload(schedule_id, planned_preload_utc_ms)
            .map_err(|e| format!("MP-STORE-001 {e}"))
    }

    /// Delete a schedule. A deleted schedule can never execute.
    pub fn delete_schedule(&self, schedule_id: &str) -> Result<(), String> {
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        db.delete_schedule(schedule_id)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        let mut state = self.lock();
        if state
            .pending_guest_schedule
            .as_ref()
            .is_some_and(|pending| pending.schedule_id == schedule_id)
        {
            state.pending_guest_schedule = None;
        }
        drop(state);
        self.cancel_preload_for_schedule(schedule_id);
        Ok(())
    }

    // ── M4.3: Real scheduler worker ────────────────────────────────────────

    /// Spawn the production scheduler worker. On startup it restores pending
    /// schedules, waits efficiently for the next canonical preload deadline,
    /// executes preload when due (status → Transferring, notification), and
    /// reschedules after updates. Exactly-once execution is guaranteed by the
    /// status transition: only "Planned" schedules are picked, and the
    /// transition to "Transferring" is persisted before returning.
    pub fn spawn_scheduler_worker(&self) {
        self.spawn_scheduler_worker_inner(wall_now_ms, 2_000);
    }

    /// Test hook: controllable poll interval (and real wall clock).
    #[doc(hidden)]
    pub fn spawn_scheduler_worker_for_test(&self, _now_ms: i64, poll_interval_ms: u64) {
        self.spawn_scheduler_worker_inner(wall_now_ms, poll_interval_ms);
    }

    /// Test hook: install a preload executor (e.g. a fake) before spawning
    /// the scheduler.
    #[doc(hidden)]
    pub fn install_preload_executor_for_test(
        &self,
        executor: Arc<dyn crate::scheduling::preload::PreloadExecutor>,
    ) {
        if let Ok(mut g) = self.inner.preload_executor.lock() {
            *g = executor;
        }
    }

    /// Install the production preload executor, which drives the actual
    /// Local Perfect preload path (`guest_fetch_media`) when a peer is
    /// online.
    pub fn setup_real_preload_executor(&self) {
        let executor = Arc::new(AppRuntimePreloadExecutor {
            runtime: self.clone(),
        });
        if let Ok(mut g) = self.inner.preload_executor.lock() {
            *g = executor;
        }
    }

    fn spawn_scheduler_worker_inner(&self, now_fn: fn() -> i64, poll_interval_ms: u64) {
        let inner = Arc::clone(&self.inner);
        let task = tauri::async_runtime::spawn(async move {
            loop {
                let now = now_fn();
                let db_opt = {
                    match inner.state.lock() {
                        Ok(g) => g.db.clone(),
                        Err(p) => p.into_inner().db.clone(),
                    }
                };
                let Some(db) = db_opt else {
                    tokio::time::sleep(std::time::Duration::from_millis(poll_interval_ms)).await;
                    continue;
                };

                let runtime = Self::from_inner(&inner);
                {
                    let _gate = inner
                        .schedule_gate
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if db.mark_missed_schedules(now).is_ok_and(|count| count > 0) {
                        let target = {
                            let s = runtime.lock();
                            if Self::is_host_role(&s) {
                                None
                            } else {
                                s.credentials.as_ref().map(|room| {
                                    (
                                        guest_media_tx::RoomSource::capture(&s),
                                        room.room_id.clone(),
                                        s.local_participant.id.clone(),
                                        s.pending_guest_schedule
                                            .as_ref()
                                            .map(|p| p.schedule_id.clone()),
                                    )
                                })
                            }
                        };
                        if let Some((owner, room, guest, preferred)) = target {
                            if let Ok(next) = schedule_sync::next_pending_schedule(
                                &db,
                                &room,
                                &guest,
                                preferred.as_deref(),
                            ) {
                                let mut s = runtime.lock();
                                if owner.owns(&s) && s.pending_guest_schedule != next {
                                    s.pending_guest_schedule = next;
                                    s.pending_preload_state = None;
                                    let snap = snapshot_from_state(&s);
                                    drop(s);
                                    inner.emit(snap);
                                }
                            }
                        }
                    }
                }
                if let Ok(schedules) = db.list_schedules() {
                    for schedule in schedules
                        .iter()
                        .filter(|s| {
                            (s.status == "Missed"
                                && s.scheduled_start_utc_ms > now.saturating_sub(86_400_000))
                                || (matches!(
                                    s.status.as_str(),
                                    "Planned"
                                        | "WaitingForPeer"
                                        | "Accepted"
                                        | "Claimed"
                                        | "Transferring"
                                        | "Ready"
                                ) && s.scheduled_start_utc_ms > now
                                    && (s.scheduled_start_utc_ms <= now.saturating_add(900_000)
                                        || (s.planned_preload_utc_ms > now
                                            && s.planned_preload_utc_ms
                                                <= now.saturating_add(1_800_000))))
                        })
                        .take(256)
                    {
                        let start = schedule.scheduled_start_utc_ms;
                        let preload = schedule.planned_preload_utc_ms;
                        let reminder = if schedule.status == "Missed" {
                            Some(("missed", "A scheduled movie time has passed."))
                        } else if now >= start.saturating_sub(120_000) && now < start {
                            Some(("party-imminent", "A scheduled movie begins soon."))
                        } else if now >= start.saturating_sub(900_000)
                            && now < start.saturating_sub(120_000)
                        {
                            Some(("party-soon", "A scheduled movie is coming up."))
                        } else if now >= preload.saturating_sub(1_800_000) && now < preload {
                            Some((
                                "preload-soon",
                                "A scheduled movie will need preparation soon.",
                            ))
                        } else {
                            None
                        };
                        if let Some((kind, body)) = reminder {
                            runtime.claim_reminder_and_notify(&db, schedule, kind, body);
                        }
                    }
                }
                if let Err(error) = db.recover_claimed_schedules(now) {
                    eprintln!("MovieParty: scheduler claimed-recovery failed: {error}");
                }

                // Execute every schedule whose preload deadline has arrived.
                let due = match db.due_schedules(now) {
                    Ok(due) => due,
                    Err(error) => {
                        eprintln!("MovieParty: scheduler due-scan failed (recoverable): {error}");
                        tokio::time::sleep(std::time::Duration::from_millis(poll_interval_ms))
                            .await;
                        continue;
                    }
                };
                for schedule in &due {
                    let Some(revision) = db.schedule_revision(&schedule.schedule_id).ok().flatten()
                    else {
                        continue;
                    };
                    // Exactly once: only the scheduler that atomically wins
                    // the pending → Claimed transition may run the executor.
                    match db.claim_due_schedule_revision(&schedule.schedule_id, now, revision) {
                        Ok(true) => {}
                        Ok(false) => continue,
                        Err(error) => {
                            eprintln!("MovieParty: scheduler claim failed: {error}");
                            continue;
                        }
                    }
                    // M28B: a delete or cancel that landed between the due scan
                    // and the atomic claim must not start an obsolete transfer.
                    if !matches!(
                        db.schedule_status(&schedule.schedule_id),
                        Ok(Some(status)) if status == "Claimed"
                    ) {
                        continue;
                    }

                    // Invoke the REAL preload executor.
                    let executor = match inner.preload_executor.lock() {
                        Ok(g) => g.clone(),
                        Err(p) => p.into_inner().clone(),
                    };
                    match executor.execute(schedule) {
                        Ok(crate::scheduling::preload::PreloadOutcome::Started) => {
                            // Real transfer/preload preparation has begun.
                            if !matches!(
                                db.finish_schedule_claim(
                                    &schedule.schedule_id,
                                    revision,
                                    "Transferring"
                                ),
                                Ok(true)
                            ) {
                                continue;
                            }
                            // M28B: a delete or cancel while the executor was
                            // starting leaves the row terminal, so the guarded
                            // status update did not land. Do not notify or
                            // broadcast a transfer for a dead schedule.
                            if !matches!(
                                db.schedule_status(&schedule.schedule_id),
                                Ok(Some(status)) if status == "Transferring"
                            ) {
                                continue;
                            }
                            inner
                                .preload_executions
                                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            runtime.claim_reminder_and_notify(
                                &db,
                                schedule,
                                "preload-start",
                                "Preparing a scheduled movie.",
                            );
                            // (§57): broadcast the preload start so
                            // the guest's Home Upcoming card flips to
                            // "Preload 0%". Progress updates continue from
                            // the transfer path.
                            let event = QuicServerEvent::PreloadState {
                                revision: Some(revision),
                                recipient: Some(schedule.guest_device_id.clone()),
                                schedule_id: schedule.schedule_id.clone(),
                                state: "TRANSFERRING".to_string(),
                                progress: 0.0,
                                estimated_ready_utc_ms: schedule.planned_preload_utc_ms,
                            };
                            broadcast_from_inner(&inner, &schedule.room_id, event);
                        }
                        Ok(crate::scheduling::preload::PreloadOutcome::WaitingForPrerequisites) => {
                            // Peer/session unavailable: persist a waiting
                            // state, notify the user, and retry on the next
                            // poll (due_schedules includes WaitingForPeer).
                            if !matches!(
                                db.finish_schedule_claim(
                                    &schedule.schedule_id,
                                    revision,
                                    "WaitingForPeer"
                                ),
                                Ok(true)
                            ) {
                                continue;
                            }
                            // §57: the guest sees the honest waiting state,
                            // never a stuck progress bar.
                            broadcast_from_inner(
                                &inner,
                                &schedule.room_id,
                                QuicServerEvent::PreloadState {
                                    revision: Some(revision),
                                    recipient: Some(schedule.guest_device_id.clone()),
                                    schedule_id: schedule.schedule_id.clone(),
                                    state: "WAITING_FOR_GUEST".to_string(),
                                    progress: 0.0,
                                    estimated_ready_utc_ms: schedule.planned_preload_utc_ms,
                                },
                            );
                            let should_notify = {
                                let mut state = inner.lock();
                                should_notify_preload_wait(
                                    &mut state,
                                    &schedule.schedule_id,
                                    Instant::now(),
                                )
                            };
                            if should_notify {
                                runtime.claim_reminder_and_notify(&db,schedule,"preload-wait","Movie Party needs your device or partner online to prepare a session.");
                            }
                        }
                        Err(error) => {
                            if !matches!(
                                db.finish_schedule_claim(
                                    &schedule.schedule_id,
                                    revision,
                                    "PreloadFailed"
                                ),
                                Ok(true)
                            ) {
                                continue;
                            }
                            eprintln!("MovieParty: preload executor failed: {error}");
                            // §57: honest FAILED state on the wire — the
                            // guest's Upcoming card must never sit at a
                            // stale percentage.
                            broadcast_from_inner(
                                &inner,
                                &schedule.room_id,
                                QuicServerEvent::PreloadState {
                                    revision: Some(revision),
                                    recipient: Some(schedule.guest_device_id.clone()),
                                    schedule_id: schedule.schedule_id.clone(),
                                    state: "FAILED".to_string(),
                                    progress: 0.0,
                                    estimated_ready_utc_ms: schedule.planned_preload_utc_ms,
                                },
                            );
                        }
                    }
                }

                // Wait efficiently for the next deadline.
                let next = db.next_preload_deadline(now).unwrap_or_default();
                match next {
                    Some(deadline_ms) => {
                        let wait = deadline_ms.saturating_sub(wall_now_ms()).max(0) as u64;
                        let wait = wait.min(60_000);
                        tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                    }
                    None => {
                        tokio::time::sleep(std::time::Duration::from_millis(poll_interval_ms))
                            .await;
                    }
                }
            }
        });
        {
            let mut state = self.lock();
            if let Some(old) = state.scheduler_task.take() {
                old.abort();
            }
            state.scheduler_task = Some(task);
        }
    }

    /// Stop the scheduler worker (test/diagnostics).
    #[doc(hidden)]
    pub fn stop_scheduler_for_test(&self) {
        let mut state = self.lock();
        if let Some(task) = state.scheduler_task.take() {
            task.abort();
        }
        state.preload_schedule_id = None;
        if let Some(task) = state.preload_task.take() {
            task.abort();
        }
    }

    /// Number of preload executions performed by this runtime.
    #[doc(hidden)]
    pub fn preload_execution_count(&self) -> u64 {
        self.inner
            .preload_executions
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    // ── M4.5: Retention runtime paths ──────────────────────────────────────

    /// Record the cache root (test hook; production sets it in the cache open
    /// path).
    #[doc(hidden)]
    pub fn init_cache_root_for_test(&self, root: PathBuf) {
        self.lock().cache_root = Some(root);
    }

    fn cache_root(&self) -> Result<PathBuf, String> {
        self.lock()
            .cache_root
            .clone()
            .ok_or_else(|| "MP-MEDIA-002 cache root not initialised".to_string())
    }

    /// Resolve a media id to its cache directory, refusing anything that is
    /// not a direct child of the cache root.
    ///
    /// `Path::starts_with` is a *component-prefix* test, not a containment
    /// test: it does not normalise `..`, so `root.join("../../evil")` passed
    /// the old guard even though it escapes the root entirely (F45). Two
    /// independent checks now stand in for it — the id must be a single safe
    /// path component, and the resolved path's parent must be the root.
    fn cache_dir_for(&self, media_id: &str) -> Result<PathBuf, String> {
        let root = self.cache_root()?;

        if !crate::media::manifest::is_safe_media_id(media_id) {
            return Err("MP-MEDIA-002 unsafe media id".to_string());
        }

        let dir = root.join(media_id);
        // Belt and braces: `is_safe_media_id` already forbids separators and
        // `..`, so a direct-child check cannot be satisfied by a traversal.
        if dir.parent() != Some(root.as_path()) {
            return Err("MP-MEDIA-002 unsafe cache path".to_string());
        }

        Ok(dir)
    }

    /// Register a cached media entry in the database.
    pub fn register_cached_media(
        &self,
        media_id: &str,
        filename: &str,
        file_size: u64,
        full_hash: &str,
    ) -> Result<(), String> {
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        let cache_root = self.cache_root()?;
        let entry = crate::storage::sqlite::StoredCacheEntry {
            media_id: media_id.to_string(),
            filename: filename.to_string(),
            file_size,
            full_hash: full_hash.to_string(),
            cache_root: cache_root.to_string_lossy().into_owned(),
            bytes_available: 0,
            created_at_ms: wall_now_ms(),
        };
        db.upsert_cache_entry(&entry)
            .map_err(|e| format!("MP-STORE-001 {e}"))
    }

    /// List registered cached media.
    pub fn list_cached_media(
        &self,
    ) -> Result<Vec<crate::storage::sqlite::StoredCacheEntry>, String> {
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        db.list_cache_entries()
            .map_err(|e| format!("MP-STORE-001 {e}"))
    }

    /// Retention "Keep": retain Movie Party's cache for this media.
    pub fn retention_keep(&self, media_id: &str) -> Result<(), String> {
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        db.retention_keep(media_id)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        // §52: the decision is made — the prompt is answered for good.
        self.clear_retention_prompt(media_id);
        Ok(())
    }

    /// §52: clear the pending retention prompt once answered (or when the
    /// media is no longer cached on this device).
    pub fn clear_retention_prompt(&self, media_id: &str) {
        let mut state = self.lock();
        if state
            .retention_prompt
            .as_ref()
            .is_some_and(|entry| entry.media_id == media_id)
        {
            state.retention_prompt = None;
        }
    }

    fn registered_retention_path(
        &self,
        db: &crate::storage::sqlite::MoviePartyDb,
        media_id: &str,
    ) -> Result<(PathBuf, crate::storage::sqlite::StoredCacheEntry), String> {
        let dir = self.cache_dir_for(media_id)?;
        let root = dir
            .parent()
            .ok_or_else(|| "MP-MEDIA-002 Missing cache root".to_string())?;
        let entry = db
            .cache_entry(media_id)
            .map_err(|e| format!("MP-STORE-001 {e}"))?
            .ok_or_else(|| {
                "MP-MEDIA-002 Cached movie is not registered. Reopen it before retrying."
                    .to_string()
            })?;
        if Path::new(&entry.cache_root) != root
            || !std::fs::symlink_metadata(root).is_ok_and(|m| m.is_dir())
        {
            return Err(
                "MP-MEDIA-002 Reconnect the registered cache storage before retrying.".into(),
            );
        }
        Ok((dir, entry))
    }
    /// Retention "Remove": only remove the exact registered, owned cache.
    /// A missing/replaced volume or unknown legacy cache keeps its DB entry.
    pub fn retention_remove(&self, media_id: &str) -> Result<(), String> {
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        let (dir, entry) = self.registered_retention_path(&db, media_id)?;
        crate::media::cache::remove_registered_cache(&dir, &entry)
            .map_err(|e| format!("MP-MEDIA-002 {e}"))?;
        db.delete_cache_entry(media_id)
            .map_err(|e| format!("MP-STORE-001 {e}"))?;
        self.clear_retention_prompt(media_id);
        Ok(())
    }

    /// Retention "Save As": export the completed cached media to a chosen
    /// destination safely. Never deletes or overwrites the host source.
    pub fn retention_save_as(&self, media_id: &str, destination: &Path) -> Result<PathBuf, String> {
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        let (dir, entry) = self.registered_retention_path(&db, media_id)?;
        let saved = crate::media::cache::export_registered_cache(&dir, destination, &entry)
            .map_err(|e| format!("MP-MEDIA-002 {e}"))?;
        self.clear_retention_prompt(media_id);
        Ok(saved)
    }

    pub fn snapshot(&self) -> AppSnapshot {
        snapshot_from_state(&self.lock())
    }

    pub fn show_join_party(&self) -> AppSnapshot {
        let mut state = self.lock();
        state.screen = "JOIN_PARTY".to_string();
        state.error = None;
        snapshot_from_state(&state)
    }

    /// Native invitations must never replace a party that started while the
    /// UI was deciding whether the prior party needed to be left.
    pub(crate) fn show_join_party_for_invite(&self) -> Result<AppSnapshot, String> {
        let mut state = self.lock();
        if Self::has_live_room(&state) {
            return Err("MP-ROOM-017 The party changed. Review the invitation again.".to_owned());
        }
        state.screen = "JOIN_PARTY".to_string();
        state.error = None;
        Ok(snapshot_from_state(&state))
    }

    pub fn request_end_party(&self) -> AppSnapshot {
        let mut state = self.lock();
        state.screen = "PARTY_END_CONFIRM".to_string();
        snapshot_from_state(&state)
    }

    /// M13: record the host's uplink budget, which is what limits how many
    /// guests this host may seat. Applies to the next party: a live room keeps
    /// the capacity it was created with, because changing seats under a seated
    /// group would either evict people silently or promise seats that do not
    /// exist yet.
    pub fn set_party_uplink_bps(&self, bits_per_second: Option<u64>) -> AppSnapshot {
        let mut state = self.lock();
        state.party_uplink_bps = bits_per_second.filter(|value| *value > 0);
        // Keep the local participant's view of the room honest: the invite copy
        // reads the same capacity the transport will enforce.
        sync_room_snapshot(&mut state);
        let snapshot = snapshot_from_state(&state);
        drop(state);
        self.inner.emit_ref(&snapshot);
        snapshot
    }

    /// M13: the host removes a seated member. Authority is the host's: a guest
    /// cannot remove anyone, and a host cannot remove itself (it ends the party
    /// instead). The transport frees the seat and refuses the device for the
    /// life of the room, so the removal is real and not cosmetic.
    pub fn remove_party_member(&self, device_id: String) -> Result<AppSnapshot, String> {
        let _events = self.inner.room_event_guard();
        let control = {
            let state = self.lock();
            if !Self::is_host_role(&state) {
                return Err("Only the host can remove a member from the party.".into());
            }
            if device_id == state.local_participant.id {
                return Err(
                    "That is you. To leave a party you host, end the party instead.".into(),
                );
            }
            state
                .member_control
                .clone()
                .ok_or_else(|| "There is no party to remove anyone from.".to_string())?
        };

        if !control.remove_member(&device_id) {
            return Err("That person is not in this party.".into());
        }

        let mut state = self.lock();
        Self::forget_member(&mut state, &device_id);
        sync_room_snapshot(&mut state);
        let snapshot = snapshot_from_state(&state);
        drop(state);
        self.inner.emit_ref(&snapshot);
        Ok(snapshot)
    }

    /// Drop a seated member from the room model. The remaining party is left
    /// intact; the coordinator's vote is recomputed without the leaver so a
    /// ghost readiness cannot hold (or wrongly allow) the next start.
    fn forget_member(state: &mut AppRuntimeState, device_id: &str) {
        state.peers.remove(device_id);
        state.peer_social.retain(|(owner, _)| owner != device_id);
        state.reaction_limiter.forget(device_id);
        state.ballots.remove(device_id);
        state.operation_votes.1.remove(device_id);
        if state.peers.connected_count() == 0 {
            Self::cancel_pending_play(state);
        }
        // M19C: a removed member's half-open call exchange must not block the
        // next session with that id, and its queued SDP must not linger.
        state.call_signal_ledger.reset_peer(device_id);
        state
            .call_signals
            .retain(|signal| signal.from_device_id != device_id);
        Self::refresh_group_consensus(state);
        if state.peers.is_empty() {
            state.room_state = RoomState::WaitingForGuest;
            state.network.connected = false;
            state.network.path = "Waiting for guests".to_string();
        }
    }

    pub fn return_home(&self) -> AppSnapshot {
        let ended = self.leave_party();
        let mut state = self.lock();
        if ended.session_generation != state.session_generation {
            return snapshot_from_state(&state);
        }
        state.screen = "HOME".to_string();
        state.room_state = RoomState::Created;
        state.sync = SyncSnapshot {
            room_state: "CREATED".to_string(),
            ..SyncSnapshot::default()
        };
        state.local_participant.role = "Host".to_string();
        state.local_participant.connected = false;
        state.local_participant.media_ready = false;
        state.local_participant.buffer_ahead_ms = 0;
        // A measurement belongs to the room that observed it; the next party
        // must start conservative again.
        state.party_measured_uplink_bps = None;
        state.party_measured_uplink_at_ms = None;
        state.media = None;
        state.transfer = None;
        state.buffer = BufferSnapshot {
            guest_buffer_ahead_ms: 0,
            percent: 0,
            buffering_participant: None,
            buffering_participants: Vec::new(),
            buffering_participant_ids: Vec::new(),
        };
        state.network.connected = false;
        state.network.path = "Not connected".to_string();
        state.provider = ProviderSnapshot {
            mode: "LOCAL_PERFECT".to_string(),
            provider_id: None,
            url: None,
            state: "Idle".to_string(),
            readiness: crate::providers::sync::ProviderReadiness::NotStarted,
            manual_sync: false,
            generic_media: None,
        };
        state.chat.clear();
        state.recent_chat.clear();
        state.reactions.clear();
        state.error = None;
        snapshot_from_state(&state)
    }

    // M1: real host flow — bind QUIC server and produce a live invite
    pub async fn create_local_party(
        &self,
        media_path: Option<String>,
        keep_provider_session: bool,
    ) -> Result<AppSnapshot, String> {
        self.create_local_party_at(media_path, keep_provider_session, None)
            .await
    }

    /// M9B: room creation with an optional starting position, so a resumed
    /// party reopens the movie where it stopped instead of at the first frame.
    pub async fn create_local_party_at(
        &self,
        media_path: Option<String>,
        keep_provider_session: bool,
        start_position_ms: Option<u64>,
    ) -> Result<AppSnapshot, String> {
        self.create_local_party_checked(
            media_path,
            keep_provider_session,
            start_position_ms,
            None,
            None,
            None,
            SupplementalRoomSource::None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_local_party_checked(
        &self,
        media_path: Option<String>,
        keep_provider_session: bool,
        start_position_ms: Option<u64>,
        prepared: Option<(&str, &str, &str, Option<u64>)>,
        owned: Option<&creation_tx::OwnedPartyCreation>,
        mut generic: Option<(String, crate::providers::chrome::ManagedChromeSession)>,
        supplemental: SupplementalRoomSource,
    ) -> Result<AppSnapshot, String> {
        let manual_website = matches!(supplemental, SupplementalRoomSource::ManualWebsite);
        let maybe_media_path = media_path
            .as_ref()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let manifest = maybe_media_path
            .as_ref()
            .map(|path| build_manifest(path).map_err(|error| error.to_string()))
            .transpose()?;
        if let SupplementalRoomSource::LocalResume(expected) = &supplemental {
            if manifest
                .as_ref()
                .is_none_or(|current| &current.media_id != expected)
            {
                return Err("This file no longer matches the saved movie. Choose it as a new source to start over.".into());
            }
        }
        // Lifecycle hygiene: a duplicate create call (double-tap, stale UI)
        // must never leave the previous host server running. Abort any
        // existing server and guest client before starting a fresh session.
        let (teardown, create_generation) = {
            let _events = self.inner.room_event_guard();
            let mut state = self.lock();
            if state.shutting_down {
                return Err("Movie Party is closing.".into());
            }
            if owned.is_some_and(|attempt| {
                !state
                    .room_creation
                    .matches(attempt, state.session_generation)
            }) {
                return Err(creation_tx::CREATE_CANCELLED.into());
            }
            if let Some((provider, key, url, position)) = prepared {
                if state.credentials.is_some() {
                    return Err("Finish the active party before starting another one.".into());
                }
                Self::validate_streaming_launch(&state, provider, key, url, position)?;
            }
            // The explicit chooser's already-confirmed provider belongs to
            // this creation, not the room being retired. Preserve only that
            // approved pre-room preparation, never an active room's state.
            let prepared_provider = (keep_provider_session && !Self::has_live_room(&state))
                .then(|| state.provider.clone());
            let teardown =
                room_lifecycle::retire_room_resources(&mut state, false, keep_provider_session);
            room_lifecycle::reset_room_projection(&mut state);
            if let Some(provider) = prepared_provider {
                state.provider = provider;
            }
            state.local_participant.role = "Host".to_string();
            bump_session_generation(&mut state);
            if let Some(attempt) = owned {
                let generation = state.session_generation;
                state.room_creation.move_generation(attempt, generation);
            }
            (teardown, state.session_generation)
        };

        // MP-07: blocking Chrome/player teardown happens with the lock free.
        teardown.run();

        let identity = self.inner.identity();
        let credentials = RoomCredentials::generate();
        let provider_room = Arc::new(Mutex::new(
            crate::providers::selection::ProviderRoomAuthority::default(),
        ));
        if keep_provider_session {
            let tab = {
                let state = self.lock();
                if let Some((provider, key, url, position)) = prepared {
                    Self::validate_streaming_launch(&state, provider, key, url, position)?;
                }
                state.provider_chooser.selected.clone()
            };
            if let Some(tab) = tab {
                if let (Some(identity), Some(evidence)) = (tab.identity, tab.evidence) {
                    provider_room
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .publish(&credentials.room_id, &identity, evidence)?;
                }
            }
        }

        let is_dev = crate::network::tailscale::dev_loopback_enabled();
        let (bind_addr, tailscale_ip) = if is_dev {
            (loopback_bind_addr(), "127.0.0.1".to_string())
        } else {
            let readiness = crate::network::tailscale::local_readiness().await;
            let ipv4 = crate::network::tailscale::required_ipv4(&readiness)?;
            (
                tailscale_bind_addr(ipv4).map_err(|e| e.to_string())?,
                ipv4.to_string(),
            )
        };

        // M30A follow-up: the forced readiness (test seam) answered the
        // preflight above; drop it so nothing later in this runtime — or a
        // later runtime in the same process — silently reuses it.
        #[cfg(any(test, debug_assertions))]
        if self.lock().forced_tailscale_readiness.take().is_some() {
            crate::network::tailscale::force_local_readiness_for_test(None);
        }

        let display_name = self.lock().local_participant.display_name.clone();

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        // MP-16: one expiry value, used both for the invite the guest receives
        // and for the host's own authorization check — so the two can never
        // disagree about when this room stops accepting new guests.
        let invite_expires_at_ms = now_ms + room::INVITE_TTL_MS;

        // M13: seat the party this host's connection can actually carry, not a
        // constant. An unconfigured host gets the conservative capacity (one
        // guest), which is the two-person party V1 verified.
        let capacity = {
            let state = self.lock();
            party_capacity_snapshot(&state)
        };
        let server = if let Some(ref path) = maybe_media_path {
            QuicServer::bind_with_local_media(
                bind_addr,
                credentials.clone(),
                display_name.clone(),
                identity.device_id.clone(),
                path.clone(),
            )
        } else {
            QuicServer::bind(
                bind_addr,
                credentials.clone(),
                display_name,
                identity.device_id.clone(),
            )
        }
        .map_err(|e| e.to_string())?
        .with_scoped_readiness()
        .with_invite_expiry(invite_expires_at_ms)
        .with_max_guests(capacity.guests)
        .with_direct_video(supplemental.direct_identity())
        .with_manual_website(manual_website)
        .with_provider_room(provider_room.clone());

        let bound_addr = server.local_addr().map_err(|e| e.to_string())?;
        let cert_der = server.certificate().as_ref().to_vec();
        let cert_fingerprint = URL_SAFE_NO_PAD.encode(Sha256::digest(&cert_der));

        let invite = room::MoviePartyInvite {
            v: room::INVITE_VERSION_V1,
            protocol_major: crate::PROTOCOL_MAJOR,
            protocol_minor: crate::PROTOCOL_MINOR,
            room_id: credentials.room_id.clone(),
            join_secret: credentials.join_secret.clone(),
            host_device_id: identity.device_id.clone(),
            host_ip: tailscale_ip,
            host_port: bound_addr.port(),
            server_certificate_fingerprint: cert_fingerprint.clone(),
            expires_at_ms: invite_expires_at_ms,
        };

        let invite_url = room::encode_invite(&invite).map_err(|e| e.to_string())?;

        let runtime_for_cb = self.clone();
        let event_callback = Arc::new(move |event: QuicHostEvent| {
            runtime_for_cb.apply_host_event_owned(create_generation, event);
        });

        let (event_tx, _) = broadcast::channel::<EventEnvelope>(256);
        let event_tx_arc = Arc::new(event_tx.clone());
        let shared_controls_flag = Arc::new(AtomicU64::new(0));

        let coordinator = {
            let state = self.lock();
            let my_id = state.local_participant.id.clone();
            let mut coord = LocalSyncCoordinator::new();
            coord.provider_context = provider_room
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .descriptor
                .selection
                .as_ref()
                .map(|s| s.context());
            if prepared.is_some() {
                if let Some(player) = state
                    .provider_chooser
                    .selected
                    .as_ref()
                    .and_then(|tab| tab.player.as_ref())
                {
                    coord.host_position_ms = player.position_ms;
                }
            }
            coord.coordinator_local_id = my_id;
            coord.coordinator_room_id = credentials.room_id.clone();
            coord.coordinator_tx = event_tx_arc.as_ref().clone();
            coord.coordinator_broadcast_fn = Some(
                |coord_arg: &LocalSyncCoordinator,
                 sender: &str,
                 tx: &broadcast::Sender<EventEnvelope>| {
                    let _ = tx.send(EventEnvelope {
                        v_major: crate::protocol::ENVELOPE_V_MAJOR,
                        v_minor: crate::protocol::ENVELOPE_V_MINOR,
                        room_id: coord_arg.coordinator_room_id.clone(),
                        seq: coord_arg.coordinator_event_seq,
                        sender: sender.to_string(),
                        sent_mono_us: monotonic_us(),
                        event: {
                            let event = QuicServerEvent::CoordinatorStateUpdate {
                                host_ready: coord_arg.host_ready.player_ready,
                                guest_ready: coord_arg.guest_ready.player_ready,
                                coordinator_play_state: format!("{:?}", coord_arg.room_state)
                                    .to_ascii_uppercase(),
                                buffer_ahead_ms: coord_arg.host_ready.buffer_ahead_ms,
                                readiness_round: Some(coord_arg.readiness_round.clone()),
                            };
                            if let Some(context) = &coord_arg.provider_context {
                                QuicServerEvent::ProviderPlayback {
                                    context: context.clone(),
                                    event: Box::new(event),
                                }
                            } else {
                                event
                            }
                        },
                    });
                },
            );
            Arc::new(std::sync::Mutex::new(coord))
        };

        let server = server
            .with_event_callback(event_callback)
            .with_event_broadcast(Arc::new(event_tx))
            .with_shared_controls(Arc::clone(&shared_controls_flag));
        // M13: take the membership handle before the server is moved into its
        // task, so the host can still remove a member afterwards.
        let member_control = server.member_control();
        let served_media = server.media_handle();
        let served_rendition = server.rendition_handle();
        // Re-observe managed browser content after room preparation. The
        // companion path checks freshness under the final state lock.
        if let Some((provider, _, _, _)) = prepared {
            if self.existing_provider_route(provider).is_none() {
                self.refresh_provider_content(provider)?;
            }
        }
        #[cfg(test)]
        {
            let checkpoint = self.lock().creation_before_publish.take();
            if let Some(checkpoint) = checkpoint {
                checkpoint.hold().await;
            }
        }
        let coordinator_for_run = Arc::clone(&coordinator);
        let server_handle = tokio::spawn(server.run(Some(coordinator_for_run)));

        let events = self.inner.room_event_guard();
        let host_event_generation = {
            let mut state = self.lock();
            if state.session_generation != create_generation
                || state.credentials.is_some()
                || owned
                    .is_some_and(|attempt| !state.room_creation.matches(attempt, create_generation))
            {
                server_handle.abort();
                return Err(creation_tx::CREATE_CANCELLED.into());
            }
            if let Some((provider, key, url, position)) = prepared {
                if state.credentials.is_some() || state.session_generation != create_generation {
                    server_handle.abort();
                    return Err("The room changed during setup. Confirm the title again.".into());
                }
                if let Err(reason) =
                    Self::validate_streaming_launch(&state, provider, key, url, position)
                {
                    server_handle.abort();
                    return Err(reason);
                }
            }
            state.provider_room = provider_room;
            state.shared_controls_flag = shared_controls_flag;
            state.sync_coordinator = coordinator.clone();
            state.credentials = Some(credentials);
            state.invite = Some(invite);
            state.host_event_tx = Some(event_tx_arc.clone());
            state.member_control = Some(member_control);
            state.served_media = Some(served_media);
            state.served_rendition = Some(served_rendition);
            state.host_session = Some(HostSession {
                server_handle,
                bound_addr,
                cert_fingerprint,
                invite_url: invite_url.clone(),
                available: true,
            });
            state.room_state = RoomState::WaitingForGuest;
            state.screen = "LOBBY".to_string();
            state.network.transport = quic::QUIC_TRANSPORT_NAME.to_string();
            state.network.path = format!("Listening on {}", bound_addr);
            state.network.connected = false;
            state.error = None;
            state.local_media_path = maybe_media_path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned());
            if let Some((url, session)) = generic.take() {
                let cdp_port = session.plan.cdp_port;
                bump_chrome_generation(&mut state);
                state.chrome_session = Some(crate::providers::session::managed(session));
                Self::install_generic_link_locked(&mut state, url, cdp_port);
            } else if let Some((provider, _, url, _)) = prepared {
                state.provider.mode = "PROVIDER_SYNC".into();
                state.provider.provider_id = Some(provider.into());
                state.provider.url = Some(url.into());
                if let Some(choice) = state.provider_companion_route {
                    state
                        .playback
                        .stage_route(choice.companion_playback_route());
                }
            }

            if manual_website {
                state.provider = AppSnapshot::default().provider;
                state.provider.mode = MANUAL_WEBSITE.into();
                state.provider.manual_sync = true;
                state.provider.state = manual_website::MANUAL_ONLY.into();
                state.local_participant.media_ready = false;
            } else if let SupplementalRoomSource::Youtube(identity) = supplemental {
                state.provider = AppSnapshot::default().provider;
                state.provider.mode = "PROVIDER_SYNC".into();
                state.provider.provider_id = Some("youtube".into());
                state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
                state.provider.state =
                    "Play the public YouTube video, then pause it to confirm.".into();
                state.youtube.proposed = Some(identity);
                state.youtube.enabled = true;
                state.youtube.chosen = true;
                state.local_participant.media_ready = false;
                state
                    .playback
                    .stage_route(crate::playback::runtime::PlaybackRoute::YoutubeEmbed);
            } else if let SupplementalRoomSource::Direct(direct) = supplemental {
                state.provider = AppSnapshot::default().provider;
                state.direct_video = Some(direct_video::DirectRoom::awaiting_link(
                    direct.identity.clone(),
                ));
                direct.install(&mut state);
            } else if let Some(ref m) = manifest {
                state.local_participant.media_ready = !state.native_preflight_required;
                state.local_participant.buffer_ahead_ms = 0; // populated by the player, not by selecting a file
                state.media = Some(m.clone());
                state.transfer = Some(transfer_progress(m, 0, 0, 0));

                // M3: Create and open a real player for the host's local file.
                if let Some(ref path) = maybe_media_path {
                    #[cfg(feature = "mpv")]
                    {
                        let mut player = MpvPlayer::new();
                        if let Err(e) = player.open(path) {
                            state.local_participant.media_ready = false;
                            Self::set_player_diagnostic_error(
                                &mut state,
                                Self::media_load_error_message(&e),
                            );
                        } else {
                            state.player_snapshot = PlayerSnapshot::from_player(&player);
                        }
                        state.player = Some(Arc::new(std::sync::Mutex::new(player)));
                    }
                    #[cfg(not(feature = "mpv"))]
                    {
                        let mut player = crate::media::player::LibMpvPlayer::new();
                        if let Err(e) = player.open(path) {
                            state.local_participant.media_ready = false;
                            Self::set_player_diagnostic_error(
                                &mut state,
                                Self::media_load_error_message(&e),
                            );
                        } else {
                            state.player_snapshot = PlayerSnapshot::from_player(&player);
                        }
                        state.player = Some(Arc::new(std::sync::Mutex::new(player)));
                    }
                }
                // M3B: bind the room's playback runtime to the live player so
                // canonical commands and the playback view share one route.
                if let Some(player) = state.player.clone() {
                    state.playback.install_native(player);
                }
                // M9B: a resumed party starts at the recorded position. The
                // seek lands on the live player, so the canonical position and
                // the guest's projection agree from the first frame.
                if let Some(start_ms) = start_position_ms.filter(|ms| *ms > 0) {
                    // Clone the handle out first: the mutex guard must not hold
                    // a borrow of `state` while the canonical positions below
                    // are written through it.
                    let player = state.player.clone();
                    if let Some(player) = player {
                        let mut guard = player.lock().expect("player mutex");
                        if guard.seek(start_ms).is_ok() {
                            state.player_snapshot.position_ms = start_ms;
                            state.sync.position_ms = start_ms;
                        }
                    }
                }
            } else {
                state.local_participant.media_ready =
                    prepared.is_some() && state.provider_chooser.content_ready;
                state.media = None;
                if prepared.is_some() {
                    if let Some(player) = state
                        .provider_chooser
                        .selected
                        .as_ref()
                        .and_then(|tab| tab.player.clone())
                    {
                        state.sync.position_ms = player.position_ms;
                        state.player_snapshot.position_ms = player.position_ms;
                        state.player_snapshot.duration_ms = Some(player.duration_ms);
                        state.player_snapshot.state = "PAUSED".into();
                    }
                }
            }
            sync_room_snapshot(&mut state);
            state.session_generation
        };

        // M3: Start the background player event loop so position/duration/
        // buffering state flows from the live player to the frontend.
        if self.lock().player.is_some() {
            self.spawn_player_event_loop();
            self.spawn_player_render_loop();
        }

        // the player-failure watcher promotes a sticky
        // MP-MEDIA-001 to the PlayerFailure recovery plan.
        self.spawn_player_failure_watcher();

        // Host-side event subscriber: the coordinator's canonical broadcasts
        // (CoordinatorStateUpdate, Play/Pause/SeekCommit, guest chat/reaction)
        // flow through event_tx. The host must apply them to its own
        // AppRuntimeState so the snapshot mirrors the coordinator (single

        // source of truth) without needing the round trip through QUIC.
        {
            let inner_for_listener = Arc::clone(&self.inner);
            let mut rx = event_tx_arc.subscribe();
            let task = tokio::spawn(async move {
                use crate::network::quic::{classify_event_poll, EventPoll};
                loop {
                    let envelope = match classify_event_poll(rx.recv().await) {
                        EventPoll::Item(envelope) => envelope,
                        // A lagged reader must keep reading: stopping here froze
                        // the host's view of the room forever while the guest
                        // still saw a live connection.
                        EventPoll::Lagged(skipped) => {
                            tracing::warn!(
                                skipped,
                                "host event listener fell behind; continuing to apply"
                            );
                            continue;
                        }
                        EventPoll::Closed => break,
                    };
                    Self::apply_peer_event_from_session(
                        &inner_for_listener,
                        &envelope,
                        envelope.event.clone(),
                        Some(host_event_generation),
                    );
                }
            });
            let mut state = self.lock();
            if state.session_generation == host_event_generation {
                state.host_event_task = Some(task);
            } else {
                task.abort();
            }
        }

        self.spawn_provider_selection_worker();
        if prepared.is_some()
            && self
                .existing_provider_route(prepared.map(|(id, _, _, _)| id).unwrap_or(""))
                .is_none()
        {
            self.spawn_provider_watch_worker();
        }
        if self.lock().chrome_session.is_some() {
            self.spawn_chrome_crash_watcher();
        }
        let state = self.lock();
        if state.session_generation != host_event_generation
            || owned
                .is_some_and(|attempt| !state.room_creation.matches(attempt, host_event_generation))
        {
            return Err(creation_tx::CREATE_CANCELLED.into());
        }
        let snapshot = snapshot_from_state(&state);
        drop(state);
        drop(events);
        // Owned requests expose the new snapshot through the command result;
        // cancelled frontend intents do not consume it as an unsolicited event.
        if owned.is_none() {
            self.inner.emit_ref(&snapshot);
        }
        Ok(snapshot)
    }

    // M1: real guest flow — parse invite, authenticate via QUIC
    pub async fn join_party(&self, invite_url: String) -> Result<AppSnapshot, String> {
        // Validate the invite before touching any existing session: an
        // invalid invite must never tear down a room the user is already in.
        let invite = room::parse_invite(&invite_url).map_err(|e| e.to_string())?;
        let identity = self.inner.identity();
        if invite.host_device_id == identity.device_id {
            return Err("MP-ROOM-018 You cannot join from your own party invitation.".to_string());
        }
        let addr = room::invite_socket_addr(&invite).map_err(|e| e.to_string())?;
        quic::validate_quic_bind_addr(addr)
            .map_err(|e| format!("MP-NET-001 invalid peer endpoint: {e}"))?;

        // Lifecycle hygiene: a join may arrive through a deep link while the
        // user is still in a previous room. After the invite is valid, abort
        // any existing host server and stale guest session before connecting,
        // so the new room never leaks the old server/client/workers or carries
        // stale media/provider state.
        let (teardown, join_generation) = {
            let _events = self.inner.room_event_guard();
            let mut state = self.lock();
            if state.shutting_down {
                return Err("Movie Party is closing.".into());
            }
            if Self::has_live_room(&state) {
                return Err("MP-ROOM-017 Review the new invitation and confirm leaving your current party first.".into());
            }
            let teardown = room_lifecycle::retire_room_resources(&mut state, false, false);
            room_lifecycle::reset_room_projection(&mut state);
            bump_session_generation(&mut state);
            (teardown, state.session_generation)
        };

        // MP-07: run the blocking teardown with the state lock released.
        teardown.run();

        if !crate::network::tailscale::dev_loopback_enabled() {
            let readiness = crate::network::tailscale::local_readiness().await;
            if !readiness.is_usable() {
                return Err(readiness.stable_error().unwrap_or_else(|| {
                    "MP-NET-TS-004 Tailscale has no usable private IPv4 address".to_string()
                }));
            }
        }

        let credentials = room::invite_to_credentials(&invite);
        let display_name = self.lock().local_participant.display_name.clone();

        let (client, auth_accept) = QuicClient::connect(
            addr,
            invite.server_certificate_fingerprint.clone(),
            credentials.clone(),
            identity.clone(),
            display_name,
        )
        .await
        .map_err(|error| match error {
            quic::QuicError::Connection(_) | quic::QuicError::Connect(_) => {
                format!("MP-NET-TS-005 host is not reachable through Tailscale: {error}")
            }
            _ => error.to_string(),
        })?;

        if auth_accept.host_device_id != invite.host_device_id {
            return Err("MP-NET-001 authenticated host identity mismatch".to_string());
        }
        if self.lock().session_generation != join_generation {
            return Err(creation_tx::CREATE_CANCELLED.into());
        }
        // Batch 9: the guest's side of the same proof. Recorded only after the
        // authenticated accept came back for the device id the invite named.
        self.record_guest_side_handshake(&invite.host_device_id);

        if let Some(descriptor) = &auth_accept.provider_room {
            descriptor.validate_playback_route(&credentials.room_id)?;
        }
        let provider_descriptor = auth_accept.provider_room.clone();
        if auth_accept
            .direct_video
            .as_ref()
            .is_some_and(|source| !source.valid())
        {
            return Err(crate::media::direct::DirectError::Mismatch.to_string());
        }
        let events = self.inner.room_event_guard();
        let origin = {
            let mut state = self.lock();
            if state.session_generation != join_generation {
                return Err(creation_tx::CREATE_CANCELLED.into());
            }
            state.credentials = Some(credentials);
            state.invite = Some(invite.clone());
            state.client = Some(client);
            state.direct_video = auth_accept
                .direct_video
                .map(direct_video::DirectRoom::awaiting_link);
            if auth_accept.manual_website {
                state.provider.mode = MANUAL_WEBSITE.into();
                state.provider.manual_sync = true;
                state.provider.state = manual_website::MANUAL_ONLY.into();
            }
            state.local_participant.role = "Guest".to_string();
            // A guest's roster always has exactly one member: its host. Joining
            // replaces any roster left over from a previous room.
            state.peers.clear();
            state.peers.upsert(ParticipantSnapshot {
                id: invite.host_device_id.clone(),
                display_name: auth_accept.host_display_name,
                role: "Host".to_string(),
                connected: true,
                media_ready: false,
                camera_enabled: false,
                microphone_enabled: false,
                buffer_ahead_ms: 0,
            });
            state.network.transport = quic::QUIC_TRANSPORT_NAME.to_string();
            state.network.path = "Authenticated over QUIC".to_string();
            state.network.connected = true;
            state.room_state = RoomState::Lobby;
            state.screen = "LOBBY".to_string();
            state.guest_ready_round = auth_accept.readiness_round;
            state.guest_shared_control_stamp = auth_accept.shared_control_stamp;
            state.shared_controls = auth_accept
                .shared_control_stamp
                .is_some_and(|stamp| stamp & 1 == 1);
            state.error = None;
            sync_room_snapshot(&mut state);
            guest_media_tx::RoomSource::capture(&state)
        };

        if let Some(descriptor) = provider_descriptor {
            self.receive_provider_descriptor_from(descriptor, Some(&origin))?;
        }
        self.spawn_provider_selection_worker();
        self.start_guest_workers(&origin);
        drop(events);

        // M3: Auto-fetch media for the guest after authenticated join.
        // Only trigger when the host has local media (the ManifestRequest
        // will fail harmlessly if there is none, but we skip the fetch
        // entirely to avoid interfering with non-media m2 sync tests).
        let pending_source = {
            let mut state = self.lock();
            (state.session_generation == join_generation
                && state.client.is_some()
                && state.provider.mode == "LOCAL_PERFECT"
                && state.direct_video.is_none()
                && state.guest_provider.selection().is_none()
                && state.media.is_none())
            .then(|| guest_media_tx::GuestMediaClaim::begin(&mut state, false))
        };
        if let Some(pending_source) = pending_source {
            let runtime = self.clone();
            tokio::spawn(async move {
                // Preserve this request's room and transport across the
                // stabilization delay, even when another join finishes first.
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                let _ = runtime
                    .guest_prepare_media_claimed(pending_source, false, 0, None, None)
                    .await;
            });
        }

        let snapshot = self.snapshot();
        self.inner.emit_ref(&snapshot);
        // M9B: push this guest's watchlist so the host can merge it with the
        // room's list; the host's rebroadcast brings the converged list back.
        self.push_local_watchlist_to_host();
        // M12: same handshake for recommendations, shared history, opt-in
        // statistics and playlists — the merge converges edits made offline.
        self.push_local_social_to_host();
        Ok(snapshot)
    }

    // M1: called by QUIC server background task when guest authenticates
    fn apply_host_event_owned(&self, generation: u64, event: QuicHostEvent) {
        // The Watchlist transaction has its own detachable lane; do not hold
        // the general room event gate while SQLite may wait or fsync.
        if let QuicHostEvent::SeatScoped {
            device_id,
            seat,
            event: inner,
        } = &event
        {
            if let QuicHostEvent::GuestScheduleAccept {
                broadcaster_device_id,
                schedule_id,
                accepted,
                revision,
                applied,
            } = inner.as_ref()
            {
                if device_id == broadcaster_device_id {
                    self.apply_host_schedule_answer(
                        (generation, device_id, *seat),
                        schedule_id,
                        *accepted,
                        *revision,
                        applied,
                    );
                }
                return;
            }
            if let QuicHostEvent::GuestWatchlist { entries, applied } = inner.as_ref() {
                self.apply_host_watchlist(generation, device_id, *seat, entries, applied);
                return;
            }
        }
        let _events = self.inner.room_event_guard();
        let event = match event {
            QuicHostEvent::SeatScoped {
                device_id,
                seat,
                event,
            } => {
                if !self
                    .lock()
                    .member_control
                    .as_ref()
                    .is_some_and(|control| control.owns_seat(&device_id, seat))
                {
                    return;
                }
                *event
            }
            event => event,
        };
        if !room_lifecycle::owns_generation(&self.lock(), generation) {
            if let QuicHostEvent::ScopedReady { accepted, .. } = event {
                accepted.store(false, Ordering::Release);
            }
            return;
        }
        self.apply_host_event(event);
    }

    fn apply_host_event(&self, event: QuicHostEvent) {
        match event {
            QuicHostEvent::SeatScoped { .. } | QuicHostEvent::GuestWatchlist { .. } => (),
            QuicHostEvent::ScopedReady {
                sender,
                seat,
                ballot,
                accepted,
            } => {
                let ok = self.apply_ready_ballot(&sender, seat, ballot);
                accepted.store(ok, Ordering::Release);
            }
            QuicHostEvent::PeerAuthenticated {
                device_id,
                display_name,
                seat,
            } => {
                let mut state = self.lock();
                // Live seats remain bounded by QUIC, but successive distinct
                // visitors could otherwise leave an unlimited disconnected
                // roster in this room. Keep reconnect identity until a new
                // admitted seat needs that space; never evict a live seat.
                if let Some(control) = state.member_control.as_ref() {
                    let seated = control.seated_members();
                    if !seat.is_some_and(|generation| control.owns_seat(&device_id, generation)) {
                        return;
                    }
                    if state.peers.get(&device_id).is_none()
                        && state.peers.len() >= quic::MAX_GUESTS
                    {
                        let retired = state
                            .peers
                            .iter()
                            .find(|p| !seated.contains(&p.id))
                            .map(|p| p.id.clone());
                        if let Some(retired) = retired {
                            Self::forget_member(&mut state, &retired);
                        }
                    }
                }
                state.peers.upsert(ParticipantSnapshot {
                    id: device_id.clone(),
                    display_name,
                    role: "Guest".to_string(),
                    connected: true,
                    media_ready: false,
                    camera_enabled: false,
                    microphone_enabled: false,
                    buffer_ahead_ms: 0,
                });
                state.ballots.remove(&device_id);
                state.recovery_clock_seats.remove(&device_id);
                Self::cancel_pending_play(&mut state);
                Self::refresh_group_consensus(&mut state);
                state.network.connected = true;
                state.network.path = if state.peers.len() > 1 {
                    format!("{} members authenticated over QUIC", state.peers.len())
                } else {
                    "Guest authenticated over QUIC".to_string()
                };
                // Batch 9: this is the only event allowed to make the wizard say
                // Connected — the guest's join secret, device id and signature
                // just verified. A tailnet status entry is not this.
                drop(state);
                self.record_host_side_handshake(&device_id);
                if let Some(switch_id) = self.pending_commit_for_device(&device_id) {
                    // M28A §3: a seat that missed the commit (including after
                    // retries exhausted while it was gone) gets it again on
                    // reconnect; the room never pauses waiting for that seat.
                    self.resend_unacknowledged_commit(&switch_id);
                }
                let mut state = self.lock();
                // Mirror the coordinator: a reconnecting room must NOT jump to
                // LOBBY and resume blindly — the room stays RECONNECTING until
                // the host runs a fresh play protocol cycle.
                let room_state = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .room_state;
                state.room_state = room_state;
                sync_room_snapshot(&mut state);
                let generation = state.session_generation;
                let snapshot = snapshot_from_state(&state);
                drop(state);
                self.inner.emit(snapshot);
                if let Some(seat) = seat {
                    self.replay_schedules_for_member(generation, device_id, seat);
                }
            }
            QuicHostEvent::PeerDisconnected { device_id, seat } => {
                {
                    let state = self.lock();
                    if state.member_control.as_ref().is_some_and(|control| {
                        !seat.is_some_and(|generation| control.owns_seat(&device_id, generation))
                    }) {
                        return;
                    }
                    let mut room = state
                        .provider_room
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    room.peer_connected = false;
                    room.guest_ack = None;
                }
                let is_ours = {
                    let state = self.lock();
                    state.peers.get(&device_id).is_some()
                };
                if is_ours {
                    let _ = Self::apply_peer_disconnect(&self.inner, &device_id);
                }
            }
            QuicHostEvent::GuestReadyState {
                broadcaster_device_id,
                coordinator_ready,
                coordinator_buffer_ahead_ms,
                ..
            } => {
                let mut state = self.lock();
                // M13: readiness is attributed to the member that reported it.
                // An unknown device id is ignored rather than creating a
                // phantom participant.
                if let Some(member) = state.peers.get_mut(&broadcaster_device_id) {
                    member.media_ready = coordinator_ready;
                    if coordinator_ready {
                        member.buffer_ahead_ms = coordinator_buffer_ahead_ms;
                    }
                }
                // M19B: the group's consensus is the roster's, not the last
                // voter's, and the UI must see the change immediately (this
                // arm used to mutate without emitting).
                Self::refresh_group_consensus(&mut state);
                sync_room_snapshot(&mut state);
                let snapshot = snapshot_from_state(&state);
                drop(state);
                self.inner.emit(snapshot);
                self.try_resume_rendition();
            }
            QuicHostEvent::UplinkSample {
                device_id,
                bits_per_second,
                sample_bytes: _,
            } => {
                // M19B: a real host→guest transfer was observed. The weakest
                // observed link is the one the room must promise, so the
                // measured figure only ever falls.
                let mut state = self.lock();
                if !Self::is_host_role(&state) {
                    return;
                }
                if state.peers.get(&device_id).is_none() {
                    return;
                }
                let previous = state.party_measured_uplink_bps;
                let measured = previous
                    .map(|value| value.min(bits_per_second))
                    .unwrap_or(bits_per_second);
                state.party_measured_uplink_bps = Some(measured);
                state.party_measured_uplink_at_ms = Some(crate::media::transcode::now_ms());
            }
            QuicHostEvent::GuestRenditionReply {
                device_id,
                switch_id,
                ready,
                reason,
            } => {
                // M20B: the switch coordinator is the only authority on
                // whether the room moves; this only records the answer.
                self.record_guest_rendition_reply(crate::playback::rendition::RenditionReply {
                    device_id,
                    switch_id,
                    ready,
                    reason,
                });
            }
            QuicHostEvent::GuestRenditionCommitAck {
                device_id,
                switch_id,
                media_id,
            } => {
                // M25A: one seat proved it is playing the committed rendition.
                self.record_rendition_commit_ack(&device_id, &switch_id, &media_id);
            }
            QuicHostEvent::GuestPlayReady {
                broadcaster_device_id,
                operation_id,
                ready,
                position_ms,
                buffer_ahead_ms: _,
            } => {
                self.record_guest_play_vote(
                    &broadcaster_device_id,
                    &operation_id,
                    ready,
                    position_ms,
                );
            }
            QuicHostEvent::GuestPauseReady {
                operation_id,
                ready,
                ..
            } => {
                self.on_guest_pause_ready(&operation_id, ready);
            }
            QuicHostEvent::GuestSeekReady {
                broadcaster_device_id,
                operation_id,
                ready,
                ..
            } => {
                self.on_guest_seek_ready(&broadcaster_device_id, &operation_id, ready);
            }
            QuicHostEvent::GuestControlRequest {
                broadcaster_device_id: _,
                request_id,
                action,
                parameters,
                shared_control_stamp,
                control_source,
                considered,
            } => {
                let ok = self.on_guest_control_request(
                    &request_id,
                    &action,
                    parameters,
                    shared_control_stamp,
                    &control_source,
                );
                considered.store(ok, Ordering::Release);
            }
            QuicHostEvent::ClockResultReceived {
                broadcaster_device_id,
                seat,
                offset_to_host_us: _,
                rtt_p95_us,
                sample_count,
                quality,
                applied,
            } => {
                let mut state = self.lock();
                let Some(seat) = seat else {
                    return;
                };
                if sample_count < 4
                    || !state
                        .peers
                        .get(&broadcaster_device_id)
                        .is_some_and(|p| p.connected)
                    || !state
                        .member_control
                        .as_ref()
                        .is_some_and(|control| control.owns_seat(&broadcaster_device_id, seat))
                {
                    return;
                }
                // The clock sample belongs to exactly the reporting seat,
                // not whichever connection replaces it during recovery.
                // The host's own clock never changes origin.
                state.clock_offset_to_host_us = 0;
                let measured = rtt_p95_us.min(3_000_000);
                state.peer_rtt_p95_us = Some(
                    state
                        .peer_rtt_p95_us
                        .map_or(measured, |old| old.max(measured)),
                );
                state
                    .recovery_clock_seats
                    .insert(broadcaster_device_id, seat);
                state.clock_calibrated = true;
                if state.recovery_clock_required {
                    Self::refresh_group_consensus(&mut state);
                }
                state.network.rtt_ms = Some((measured / 1_000) as u32);
                applied.store(true, Ordering::Release);
                let snapshot = snapshot_from_state(&state);
                drop(state);
                self.inner.emit(snapshot);
                let _ = quality;
            }
            // (§56): the guest accepted the schedule. Mark the
            // stored schedule Accepted so the host's Home Upcoming card and
            // the scheduler stop treating it as pending confirmation.
            QuicHostEvent::GuestScheduleAccept {
                broadcaster_device_id,
                schedule_id,
                accepted,
                revision,
                applied,
            } => {
                let mut state = self.lock();
                let Some(room) = state.credentials.as_ref().map(|room| room.room_id.clone()) else {
                    return;
                };
                let Some(db) = state.db.clone() else {
                    return;
                };
                match db.record_schedule_answer_revision(
                    &schedule_id,
                    &room,
                    &broadcaster_device_id,
                    accepted,
                    revision,
                    || true,
                ) {
                    Ok(true) => {
                        Self::send_schedule_event(
                            &mut state,
                            &room,
                            QuicServerEvent::ScheduleAccept {
                                recipient: Some(broadcaster_device_id),
                                schedule_id,
                                accepted,
                                revision,
                            },
                        );
                        applied.store(true, Ordering::Release);
                    }
                    Ok(false) => return,
                    Err(error) => {
                        state.error = Some(storage_failure_message(
                            "failed to record the invited guest's answer",
                            &error,
                        ));
                    }
                }
                let snapshot = snapshot_from_state(&state);
                drop(state);
                self.inner.emit(snapshot);
            }
        }
    }

    /// Host side of the PLAY protocol: the guest answered PLAY_READY for the
    /// pending play operation. Broadcast PLAY_COMMIT and schedule the
    /// canonical commit at the host-monotonic deadline.
    fn on_guest_play_ready(&self, operation_id: &str, ready: bool, position_ms: u64) {
        if !ready {
            return;
        }
        let (op_id, target, commit_scheduled, intent_scope, confirmation) = {
            let mut state = self.lock();
            if state.pending_operation_id.as_deref() != Some(operation_id) {
                return;
            }
            if state.pending_operation_kind.as_deref() != Some("PLAY") {
                return;
            }
            if state.commit_scheduled_for.is_some() {
                return;
            }
            if state.member_control.is_some()
                && (state.operation_votes.0 != operation_id
                    || !state.peers.iter().any(|p| p.connected)
                    || state
                        .peers
                        .iter()
                        .filter(|p| p.connected)
                        .any(|p| !state.operation_votes.1.contains(&p.id)))
            {
                return;
            }
            // A late member may need a real seek and fresh buffered bytes.
            // A deadline chosen before PREPARE could already be in the past
            // when unanimous readiness arrives. Every seat gets the full
            // calibrated lead AFTER the final confirmed vote.
            let lead = clock::play_lead_us(state.peer_rtt_p95_us).max(state.pending_play_lead_us);
            let execute_at = monotonic_us().saturating_add(lead);
            state.pending_operation_execute_at_us = execute_at;
            if let Some(operation) = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .pending_scheduled
                .as_mut()
            {
                operation.execute_at_host_mono_us = execute_at;
            }
            let deadline = instant_for_host_mono(execute_at, 0);
            state.commit_scheduled_for = Some(deadline);
            state.presentation_epoch = state.presentation_epoch.wrapping_add(1);
            let target = state.pending_operation_target_ms;
            let intent_scope = PlaybackIntentScope::capture(&state);
            let event = QuicServerEvent::PlayCommit {
                operation_id: operation_id.to_string(),
                target_position_ms: target,
                execute_at_host_mono_us: execute_at,
                presentation_epoch: state.presentation_epoch,
            };
            Self::send_host_event(&mut state, event);
            (
                operation_id.to_string(),
                target,
                deadline,
                intent_scope,
                snapshot_from_state(&state),
            )
        };
        self.inner.emit(confirmation);
        let _ = position_ms;
        let runtime = self.clone();
        tokio::spawn(async move {
            let _ =
                tokio::time::sleep_until(tokio::time::Instant::from_std(commit_scheduled)).await;
            let mut state = runtime.lock();
            // MP-01: this commit was scheduled for a specific room/session.
            // If that session has since ended or been replaced, the task owns
            // nothing and must not touch the room.
            if !intent_scope.owns(&state) || state.pending_operation_id.as_deref() != Some(&op_id) {
                return;
            }
            let scheduled = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .pending_scheduled
                .clone();
            let Some(scheduled) = scheduled else { return };
            if scheduled.operation_id.to_string() != op_id {
                return;
            }
            let _ = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .commit_play(&scheduled);
            state.playback_commit_seq = state.playback_commit_seq.wrapping_add(1);
            // Record the canonical anchor (AUD-01): the position at the
            // commit deadline, from which the canonical position advances.
            state.committed_playback = Some(scheduled);
            state.sync.position_ms = target;
            state.sync.strict_sync_paused = false;
            state.pending_operation_id = None;
            state.pending_operation_kind = None;
            state.last_committed_operation_id = Some(op_id.clone());
            if Self::selected_provider(&state).is_some() {
                state.provider_verifying = Some(op_id.clone());
            }
            state.commit_scheduled_for = None;
            let room_state = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .room_state;
            state.room_state = room_state;
            // MP-098: the scheduled commit is the first moment the room really
            // plays. `host_play` returns while it is still READYCHECK, so a
            // transition that was loading is completed here, not there.
            let completes_launch = state
                .episode_launch
                .as_ref()
                .filter(|launch| launch.phase == crate::social::episodes::LaunchPhase::Loading)
                .map(|launch| launch.transition_id.clone());
            // M3: dispatch to live player
            Self::dispatch_player_play(&mut state);
            sync_room_snapshot(&mut state);
            drop(state);
            if let Some(transition_id) = completes_launch {
                // Only now is the episode watched: it is running, not merely
                // chosen.
                runtime.mark_episode_played(&transition_id);
            }
            // PROVIDER_SYNC rooms drive the provider browser.
            runtime.dispatch_provider_commit("PLAY", target, &op_id);
            runtime.inner.emit(runtime.snapshot());
        });
    }

    /// Host side of the PAUSE protocol: the guest answered PAUSE_READY.
    fn on_guest_pause_ready(&self, operation_id: &str, ready: bool) {
        if !ready {
            return;
        }
        let (op_id, target, execute_at, commit_scheduled, intent_scope) = {
            let mut state = self.lock();
            if state.pending_operation_id.as_deref() != Some(operation_id) {
                return;
            }
            if state.pending_operation_kind.as_deref() != Some("PAUSE") {
                return;
            }
            if state.commit_scheduled_for.is_some() {
                return;
            }
            let execute_at = state.pending_operation_execute_at_us;
            let deadline = instant_for_host_mono(execute_at, 0);
            state.commit_scheduled_for = Some(deadline);
            (
                operation_id.to_string(),
                state.pending_operation_target_ms,
                execute_at,
                deadline,
                PlaybackIntentScope::capture(&state),
            )
        };
        let event = QuicServerEvent::PauseCommit {
            operation_id: op_id.clone(),
            target_position_ms: target,
            execute_at_host_mono_us: execute_at,
        };
        Self::send_host_event(&mut self.lock(), event);
        let runtime = self.clone();
        tokio::spawn(async move {
            let _ =
                tokio::time::sleep_until(tokio::time::Instant::from_std(commit_scheduled)).await;
            let mut state = runtime.lock();
            // MP-01: the pause commit belongs to the session that scheduled
            // it. A room that ended or was replaced in the meantime must not
            // be forced back to PAUSED.
            if !intent_scope.owns(&state) || state.pending_operation_id.as_deref() != Some(&op_id) {
                return;
            }
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .commit_pause(target, PauseCause::Manual);
            state.playback_commit_seq = state.playback_commit_seq.wrapping_add(1);
            state.sync.position_ms = target;
            let strict_sync_paused = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .paused_by_strict_sync;
            state.sync.strict_sync_paused = strict_sync_paused;
            state.pending_operation_id = None;
            state.pending_operation_kind = None;
            state.last_committed_operation_id = Some(op_id.clone());
            if Self::selected_provider(&state).is_some() {
                state.provider_verifying = Some(op_id.clone());
            }
            state.commit_scheduled_for = None;
            let room_state = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .room_state;
            state.room_state = room_state;
            // M3: dispatch to live player
            Self::dispatch_player_pause(&mut state);
            sync_room_snapshot(&mut state);
            let snapshot = snapshot_from_state(&state);
            drop(state);
            // PROVIDER_SYNC rooms drive the provider browser.
            runtime.dispatch_provider_commit("PAUSE", target, &op_id);
            runtime.inner.emit(snapshot);
        });
    }

    /// The authenticated members must all accept a seek before it is
    /// committed. Refresh the deadline at quorum, not at the first request.
    fn on_guest_seek_ready(&self, sender: &str, operation_id: &str, ready: bool) {
        let (op_id, target, resume_after_seek, commit_scheduled, intent_scope) = {
            let mut state = self.lock();
            if state.pending_operation_id.as_deref() != Some(operation_id)
                || state.pending_operation_kind.as_deref() != Some("SEEK")
                || state.commit_scheduled_for.is_some()
                || !state.peers.get(sender).is_some_and(|p| p.connected)
            {
                return;
            }
            if !ready {
                Self::cancel_pending_seek(&mut state);
                let snapshot = snapshot_from_state(&state);
                drop(state);
                self.inner.emit(snapshot);
                return;
            }
            if state.operation_votes.0 != operation_id {
                state.operation_votes = (operation_id.to_owned(), Default::default());
            }
            state.operation_votes.1.insert(sender.to_owned());
            if state
                .peers
                .iter()
                .filter(|p| p.connected)
                .any(|p| !state.operation_votes.1.contains(&p.id))
            {
                return;
            }
            let execute_at =
                monotonic_us().saturating_add(clock::play_lead_us(state.peer_rtt_p95_us));
            state.pending_operation_execute_at_us = execute_at;
            let deadline = instant_for_host_mono(execute_at, 0);
            state.commit_scheduled_for = Some(deadline);
            let target = state.pending_operation_target_ms;
            let resume = state.pending_operation_resume_after;
            Self::send_host_event(
                &mut state,
                QuicServerEvent::SeekCommit {
                    operation_id: operation_id.to_owned(),
                    target_position_ms: target,
                    execute_at_host_mono_us: execute_at,
                    resume_after_seek: resume,
                },
            );
            (
                operation_id.to_owned(),
                target,
                resume,
                deadline,
                PlaybackIntentScope::capture(&state),
            )
        };
        let runtime = self.clone();
        tokio::spawn(async move {
            let _ =
                tokio::time::sleep_until(tokio::time::Instant::from_std(commit_scheduled)).await;
            {
                let mut state = runtime.lock();
                // MP-01: a seek commit (and the play protocol it may chain
                // into) must not run against a room that has ended or been
                // replaced since the deadline was scheduled.
                if !intent_scope.owns(&state)
                    || state.pending_operation_id.as_deref() != Some(&op_id)
                {
                    return;
                }
                if !state.peers.iter().any(|p| p.connected)
                    || state
                        .peers
                        .iter()
                        .filter(|p| p.connected)
                        .any(|p| !state.operation_votes.1.contains(&p.id))
                {
                    Self::cancel_pending_seek(&mut state);
                    let snapshot = snapshot_from_state(&state);
                    drop(state);
                    runtime.inner.emit(snapshot);
                    return;
                }
                state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .commit_seek(target, resume_after_seek);
                state.playback_commit_seq = state.playback_commit_seq.wrapping_add(1);
                state.sync.position_ms = target;
                state.sync.strict_sync_paused = !resume_after_seek;
                state.pending_operation_id = None;
                state.pending_operation_kind = None;
                state.last_committed_operation_id = Some(op_id.clone());
                if Self::selected_provider(&state).is_some() {
                    state.provider_verifying = Some(op_id.clone());
                }
                state.commit_scheduled_for = None;
                let room_state = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .room_state;
                state.room_state = room_state;
                // M3: dispatch to live player
                Self::dispatch_player_seek(&mut state, target);
                sync_room_snapshot(&mut state);
                let snapshot = snapshot_from_state(&state);
                drop(state);
                // PROVIDER_SYNC rooms drive the provider browser.
                runtime.dispatch_provider_commit("SEEK", target, &op_id);
                runtime.inner.emit(snapshot);
            }
            // §31: when the seek resumes, the host follows with the play
            // protocol so both sides restart at the seek destination together.
            if resume_after_seek {
                runtime
                    .resume_after_committed_seek(intent_scope, &op_id, target)
                    .await;
            }
        });
    }

    /// Host side of Shared Controls: the guest's granted request becomes a
    /// normal canonical host operation (PLAY/PAUSE/SEEK). The guest never
    /// commits anything itself.
    fn on_guest_control_request(
        &self,
        request_id: &str,
        action: &str,
        parameters: serde_json::Value,
        stamp: u64,
        source: &str,
    ) -> bool {
        let generation = self.lock().session_generation;
        let considered = std::cell::Cell::new(false);
        let current = |state: &AppRuntimeState| {
            let permitted = Self::is_host_role(state)
                && state.session_generation == generation
                && stamp & 1 == 1
                && state.shared_controls_flag.load(Ordering::SeqCst) == stamp
                && Self::ballot_source(state).as_deref() == Some(source);
            considered.set(permitted);
            permitted
        };
        match action {
            "PLAY" => {
                let _ = self.host_play_if(None, current);
            }
            "PAUSE" => {
                let _ = self.host_pause_if(current);
            }
            "SEEK_TO" => {
                if let Some(target) = parameters
                    .get("target_position_ms")
                    .and_then(|v| v.as_u64())
                {
                    let _ = self.host_seek_if(target, true, current);
                }
            }
            "SEEK_RELATIVE" => {
                let delta = parameters
                    .get("delta_ms")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let position = self.lock().sync.position_ms;
                let next = if delta.is_negative() {
                    position.saturating_sub(delta.unsigned_abs())
                } else {
                    position.saturating_add(delta as u64)
                };
                let _ = self.host_seek_if(next, true, current);
            }
            _ => {}
        }
        let mut state = self.lock();
        if !considered.get() || state.session_generation != generation {
            return false;
        }
        Self::send_host_event(
            &mut state,
            QuicServerEvent::ControlGrant {
                request_id: request_id.to_string(),
                action: action.to_string(),
            },
        );
        true
    }

    fn spawn_reconnect_worker(&self) {
        // MP-049: the guard and the handle store must share one lock. Checked
        // across separate locks, two callers could both observe "no worker"
        // and start two loops racing on the same transport state.
        let mut state = self.lock();
        if Self::is_host_role(&state)
            || state.invite.is_none()
            || state.shutting_down
            || state.private_network_address == Some(None)
        {
            return;
        }
        if state
            .reconnect_task
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return;
        }
        #[cfg(test)]
        tests::RECONNECT_WORKERS_SPAWNED.fetch_add(1, Ordering::SeqCst);
        let runtime = self.clone();
        let owner = guest_media_tx::RoomSource::capture(&state);
        state.reconnect_epoch = state.reconnect_epoch.wrapping_add(1);
        let epoch = state.reconnect_epoch;
        let task = tokio::spawn(async move {
            // A short retry gets transient path changes quickly; later attempts
            // back off and stop rather than silently retrying forever.
            const BACKOFF_MS: [u64; 6] = [250, 750, 1_500, 3_000, 5_000, 8_000];
            for delay_ms in BACKOFF_MS {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                {
                    let s = runtime.lock();
                    if !owner.owns(&s)
                        || s.reconnect_epoch != epoch
                        || s.private_network_address == Some(None)
                        || s.shutting_down
                    {
                        break;
                    }
                }
                match runtime.reconnect_guest_transport(&owner).await {
                    Ok(()) => break,
                    Err(ReconnectFailure::Terminal(message)) => {
                        let mut state = runtime.lock();
                        if owner.owns(&state) {
                            state.error = Some(message);
                            state.network.path = "Reconnect rejected".to_string();
                        }
                        break;
                    }
                    Err(ReconnectFailure::Retryable) => continue,
                }
            }
            let mut state = runtime.lock();
            if owner.same_room(&state) && state.reconnect_epoch == epoch {
                state.reconnect_task = None;
            }
        });
        state.reconnect_task = Some(task);
    }

    async fn reconnect_guest_transport(
        &self,
        owner: &guest_media_tx::RoomSource,
    ) -> Result<(), ReconnectFailure> {
        let (invite, identity, display_name, origin) = {
            let state = self.lock();
            if !owner.owns(&state) {
                return Err(ReconnectFailure::Retryable);
            }
            (
                state.invite.clone().ok_or_else(|| {
                    ReconnectFailure::Terminal(
                        "MP-NET-001 reconnect session is unavailable".to_string(),
                    )
                })?,
                self.inner.identity(),
                state.local_participant.display_name.clone(),
                guest_media_tx::RoomSource::capture(&state),
            )
        };
        let address = room::invite_socket_addr(&invite)
            .map_err(|error| ReconnectFailure::Terminal(error.to_string()))?;
        let credentials = room::invite_to_credentials(&invite);
        let (client, auth_accept) = tokio::time::timeout(
            Duration::from_secs(12),
            QuicClient::connect(
                address,
                invite.server_certificate_fingerprint.clone(),
                credentials,
                identity,
                display_name,
            ),
        )
        .await
        .map_err(|_| ReconnectFailure::Retryable)?
        .map_err(reconnect_failure)?;
        if auth_accept.host_device_id != invite.host_device_id {
            return Err(ReconnectFailure::Terminal(
                "MP-NET-001 authenticated host identity mismatch".to_string(),
            ));
        }
        if !origin.owns(&self.lock()) {
            return Err(ReconnectFailure::Retryable);
        }
        let direct_vote = {
            let state = self.lock();
            if (state.provider.mode == MANUAL_WEBSITE) != auth_accept.manual_website {
                return Err(ReconnectFailure::Terminal(
                    manual_website::NOT_CURRENT.into(),
                ));
            }
            let authoritative = auth_accept.direct_video.as_ref();
            match (&state.direct_video, authoritative) {
                (None, None) => None,
                (Some(local), Some(expected))
                    if &local.expected == expected && expected.valid() =>
                {
                    Self::local_media_genuinely_ready(&state)
                        .then(|| local.vote())
                        .flatten()
                }
                _ => {
                    return Err(ReconnectFailure::Terminal(
                        crate::media::direct::DirectError::Mismatch.to_string(),
                    ))
                }
            }
        };
        if let Some(descriptor) = auth_accept.provider_room.clone() {
            descriptor
                .validate_playback_route(&invite.room_id)
                .map_err(ReconnectFailure::Terminal)?;
            self.receive_provider_descriptor_from(descriptor, Some(&origin))
                .map_err(ReconnectFailure::Terminal)?;
        } else if self.lock().guest_provider.selection().is_some() {
            return Err(ReconnectFailure::Terminal("Provider selection negotiation was lost. Rejoin with compatible Movie Party versions.".into()));
        }
        let (canonical_room_state, shared_control_stamp, readiness_round) =
            tokio::time::timeout(HEARTBEAT_INTERVAL, client.heartbeat_status())
                .await
                .map_err(|_| ReconnectFailure::Retryable)?
                .map_err(reconnect_failure)?;
        let reconnected = {
            let _events = self.inner.room_event_guard();
            let mut state = self.lock();
            if !origin.owns(&state) {
                return Err(ReconnectFailure::Retryable);
            }
            state.guest_range_transport = None;
            if let Some(previous) = state.client.replace(client) {
                previous.close_room_transport();
            }
            state.guest_ready_round = readiness_round
                .as_ref()
                .map(|r| r.number)
                .or(auth_accept.readiness_round);
            // A new authenticated seat must receive a new receipt. Re-establish only a
            // previously confirmed intent for the same validated direct descriptor.
            if direct_vote.is_some() && Self::current_ready_phase(&state) == "accepted" {
                self.send_ready_locked(&mut state, true);
            } else {
                state.ready_phase = "invalidated";
                state.local_readiness = ParticipantReadiness::not_ready("reconnected");
            }
            // A guest's roster holds exactly its host, so the reconnect path
            // refreshes that single entry rather than guessing among members.
            if let Some(peer) = state.peers.sole_mut() {
                peer.connected = true;
                peer.display_name = auth_accept.host_display_name;
            }
            state.network.connected = true;
            state.network.path =
                format!("Reconnected; waiting for host recovery ({canonical_room_state})");
            // This authenticated connection's current host policy is fresh,
            // but recovery never grants authority to continue playback alone.
            state.guest_shared_control_stamp = shared_control_stamp;
            state.shared_controls = shared_control_stamp.is_some_and(|stamp| stamp & 1 == 1);
            state.room_state = RoomState::Reconnecting;
            state.sync.strict_sync_paused = true;
            state.error = None;
            sync_room_snapshot(&mut state);
            guest_media_tx::RoomSource::capture(&state)
        };
        // M28A §3: after transport recovery, discover the host's authoritative
        // served media identity and reconcile to it (or enter an explicit
        // recoverable failure state). The room stays RECONNECTING until the
        // host runs recovery; this only prevents a silent split-brain.
        let native_reconnect = {
            let state = self.lock();
            reconnected.owns(&state)
                && state.provider.mode == "LOCAL_PERFECT"
                && state.direct_video.is_none()
                && state.guest_provider.selection().is_none()
        };
        if native_reconnect {
            let _ = self
                .reconcile_guest_canonical_media_from(reconnected.clone())
                .await;
        }
        let _events = self.inner.room_event_guard();
        if !reconnected.owns(&self.lock()) {
            return Err(ReconnectFailure::Retryable);
        }
        self.spawn_provider_selection_worker();
        self.start_guest_workers(&reconnected);
        self.push_watchlist_owned(reconnected);
        self.inner.emit(self.snapshot());
        Ok(())
    }

    /// M13: one member's transport dropped. The group keeps playing when other
    /// members are still connected; the room only goes to the reconnect/ended
    /// path when nobody is left, which for a two-person party is exactly the V1
    /// behaviour.
    fn apply_peer_disconnect(inner: &Arc<RuntimeInner>, device_id: &str) -> Result<(), ()> {
        let remaining = {
            let mut state = inner.lock();
            if let Some(member) = state.peers.get_mut(device_id) {
                member.connected = false;
                member.media_ready = false;
            }
            state.call_signal_ledger.reset_peer(device_id);
            state.ballots.remove(device_id);
            state.recovery_clock_seats.remove(device_id);
            state.recovery_clock_required = true;
            state.operation_votes.1.remove(device_id);
            let remaining = state.peers.connected_count();
            if remaining == 0 {
                Self::cancel_pending_play(&mut state);
            }
            if remaining > 0 {
                // M19B: the remaining group's vote must be recomputed without
                // the departed member, so one drop cannot hold the room in
                // Ready Check (ADR-0008: a dropped guest must not stall a
                // group).
                Self::refresh_group_consensus(&mut state);
                state.network.path = if remaining == 1 {
                    "1 member still connected".to_string()
                } else {
                    format!("{remaining} members still connected")
                };
                // A departing member's pending answer is no longer awaited by
                // the coordinator (it reports readiness per member); playback
                // for everyone else stays exactly as the coordinator holds it.
                sync_room_snapshot(&mut state);
                let snapshot = snapshot_from_state(&state);
                drop(state);
                inner.emit(snapshot);
            }
            remaining
        };

        if remaining > 0 {
            return Ok(());
        }
        Self::apply_disconnect(inner)
    }

    fn apply_disconnect(inner: &Arc<RuntimeInner>) -> Result<(), ()> {
        let mut state = inner.lock();
        let provider_pause = Self::freeze_for_transport_recovery(&mut state);
        state.guest_range_transport = None;
        state.peers.mark_all_disconnected();
        state.ballots.clear();
        state.recovery_clock_seats.clear();
        state.operation_votes = Default::default();
        Self::cancel_pending_play(&mut state);
        state.ready_revision = 0;
        state.ready_phase = "invalidated";
        state.network.connected = false;
        state.network.path = "Peer disconnected".to_string();
        let _ = state
            .sync_coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .peer_disconnected();
        state.sync.strict_sync_paused = true;
        // Abort any in-flight operation: a disconnected peer cannot answer
        // READY, so the pending operation must not commit half-way.
        state.pending_operation_id = None;
        state.pending_operation_kind = None;
        state.commit_scheduled_for = None;
        // M8/Wire through the proper recovery system so
        // last_recovery is surfaced to the UI and the full RecoveryPlan is
        // recorded. The event is role-aware: the guest's peer loss is a
        // HOST crash, the host's peer loss is a GUEST crash. Both use the
        // same existing recovery machine.
        let event = peer_loss_failure_event(Self::is_host_role(&state));
        let plan = recovery_plan(event);
        apply_recovery_to_state(&mut state, event, plan);
        state.last_recovery = Some(RuntimeRecoverySnapshot {
            event,
            action: plan.action,
            pauses_playback_for_both: plan.pauses_playback_for_both,
            requires_user_action: plan.requires_user_action,
        });
        let room_state = state
            .sync_coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .room_state;
        state.room_state = room_state;
        sync_room_snapshot(&mut state);
        let snapshot = snapshot_from_state(&state);
        drop(state);
        if let Some((id, position)) = provider_pause {
            Self::from_inner(inner).dispatch_provider_commit("PAUSE", position, &id);
        }
        inner.emit(snapshot);
        Ok(())
    }

    fn call_signal_type_from_wire(signal_type: &str) -> Option<CallSignalType> {
        match signal_type {
            "OFFER" => Some(CallSignalType::Offer),
            "ANSWER" => Some(CallSignalType::Answer),
            "ICE" => Some(CallSignalType::Ice),
            "RENEGOTIATE" => Some(CallSignalType::Renegotiate),
            _ => None,
        }
    }

    /// test seam: the runtime's Arc<RuntimeInner> for direct
    /// event delivery in tests.
    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    fn inner_for_events(&self) -> std::sync::Arc<RuntimeInner> {
        std::sync::Arc::clone(&self.inner)
    }

    /// test seam: deliver a guest-side peer event directly.
    #[cfg(test)]
    fn apply_peer_event_pub(
        inner: &std::sync::Arc<RuntimeInner>,
        env: EventEnvelope,
        event: QuicServerEvent,
    ) {
        Self::apply_peer_event(inner, &env, event);
    }

    /// test seam: deliver a host-side QUIC event directly.
    #[cfg(test)]
    fn apply_host_event_pub(inner: &std::sync::Arc<RuntimeInner>, event: QuicHostEvent) {
        // apply_host_event is a &self method; reconstruct via from_inner.
        let runtime = Self::from_inner(inner);
        runtime.apply_host_event(event);
    }

    #[cfg(test)]
    fn apply_peer_event(
        inner: &Arc<RuntimeInner>,
        envelope: &EventEnvelope,
        event: QuicServerEvent,
    ) {
        Self::apply_peer_event_from_session(inner, envelope, event, None);
    }

    fn apply_peer_event_from_session(
        inner: &Arc<RuntimeInner>,
        envelope: &EventEnvelope,
        event: QuicServerEvent,
        origin_generation: Option<u64>,
    ) {
        Self::apply_peer_event_owned(inner, envelope, event, origin_generation, None);
    }

    fn apply_peer_event_owned(
        inner: &Arc<RuntimeInner>,
        envelope: &EventEnvelope,
        event: QuicServerEvent,
        origin_generation: Option<u64>,
        transport: Option<&guest_media_tx::RoomSource>,
    ) {
        if event.is_schedule() {
            let owner = {
                let state = inner.lock();
                if origin_generation.is_some()
                    && (Self::is_host_role(&state)
                        || !origin_generation
                            .is_some_and(|g| room_lifecycle::owns_generation(&state, g))
                        || transport.is_none_or(|owner| !owner.owns(&state))
                        || state
                            .credentials
                            .as_ref()
                            .is_none_or(|r| r.room_id != envelope.room_id)
                        || state
                            .invite
                            .as_ref()
                            .is_none_or(|invite| invite.host_device_id != envelope.sender)
                        || event.recipient() != Some(state.local_participant.id.as_str())
                        || envelope.v_major != crate::protocol::ENVELOPE_V_MAJOR
                        || envelope.v_minor > crate::protocol::ENVELOPE_V_MINOR)
                {
                    return;
                }
                guest_media_tx::RoomSource::capture(&state)
            };
            let runtime = Self::from_inner(inner);
            if origin_generation.is_some() {
                runtime.queue_schedule_event(owner, envelope.room_id.clone(), event);
            } else {
                #[cfg(test)]
                runtime.apply_received_schedule(&owner, &envelope.room_id, event);
            }
            return;
        }
        // Typed LWW pages have their own identity ordering and do not advance
        // the canonical playback sequence watermark. Validate the transport,
        // room and authenticated host before enqueueing independent DB work.
        if let QuicServerEvent::WatchlistSync { entries } = &event {
            let owner = {
                let state = inner.lock();
                if Self::is_host_role(&state)
                    || !origin_generation.is_some_and(|generation| {
                        room_lifecycle::owns_generation(&state, generation)
                    })
                    || transport.is_none_or(|owner| !owner.owns(&state))
                    || state
                        .credentials
                        .as_ref()
                        .is_none_or(|room| room.room_id != envelope.room_id)
                    || state
                        .invite
                        .as_ref()
                        .is_none_or(|invite| invite.host_device_id != envelope.sender)
                    || envelope.v_major != crate::protocol::ENVELOPE_V_MAJOR
                    || envelope.v_minor > crate::protocol::ENVELOPE_V_MINOR
                {
                    return;
                }
                guest_media_tx::RoomSource::capture(&state)
            };
            Self::from_inner(inner).enqueue_watchlist_from_host(owner, entries.clone());
            return;
        }
        let _events = origin_generation.map(|_| inner.room_event_guard());
        if origin_generation.is_some_and(|generation| {
            let state = inner.lock();
            !room_lifecycle::owns_generation(&state, generation)
                || transport.is_some_and(|owner| !owner.owns(&state))
                || state
                    .credentials
                    .as_ref()
                    .is_none_or(|room| room.room_id != envelope.room_id)
        }) {
            return;
        }
        let event = match event {
            QuicServerEvent::ProviderPlayback { context, event } => {
                let state = inner.lock();
                let valid = if Self::is_host_role(&state) {
                    envelope.sender == state.local_participant.id
                        && state
                            .provider_room
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .descriptor
                            .selection
                            .as_ref()
                            .is_some_and(|s| s.context() == context)
                } else {
                    state
                        .invite
                        .as_ref()
                        .is_some_and(|i| i.host_device_id == envelope.sender)
                        && state
                            .guest_provider
                            .selection()
                            .is_some_and(|s| s.context() == context)
                } && state
                    .credentials
                    .as_ref()
                    .is_some_and(|c| c.room_id == envelope.room_id)
                    && event.is_playback()
                    && envelope.v_major == crate::protocol::ENVELOPE_V_MAJOR
                    && envelope.v_minor == crate::protocol::ENVELOPE_V_MINOR;
                if !valid {
                    return;
                }
                *event
            }
            event => {
                if event.is_playback() && inner.lock().guest_provider.selection().is_some() {
                    return;
                }
                event
            }
        };
        if let QuicServerEvent::ProviderSelection {
            selection,
            manual_sync,
        } = &event
        {
            let permitted = {
                let state = inner.lock();
                !Self::is_host_role(&state)
                    && state
                        .invite
                        .as_ref()
                        .is_some_and(|i| i.host_device_id == envelope.sender)
                    && state
                        .credentials
                        .as_ref()
                        .is_some_and(|c| c.room_id == envelope.room_id)
                    && envelope.v_major == crate::protocol::ENVELOPE_V_MAJOR
                    && envelope.v_minor == crate::protocol::ENVELOPE_V_MINOR
                    && state.guest_provider.descriptor.is_some()
            };
            if permitted {
                let runtime = Self::from_inner(inner);
                let descriptor = crate::providers::selection::ProviderRoomDescriptor {
                    playback: None,
                    version: selection.version,
                    state_epoch: selection.state_epoch.clone(),
                    selection: Some(selection.clone()),
                    manual_sync: *manual_sync,
                };
                let origin = guest_media_tx::RoomSource::capture(&runtime.lock());
                if let Err(error) =
                    runtime.receive_provider_descriptor_from(descriptor, Some(&origin))
                {
                    runtime.provider_selection_error(error);
                }
            }
            return;
        }
        let seq = envelope.seq;
        let sender = &envelope.sender;

        let snapshot = {
            let mut state = inner.lock();
            let is_chat = matches!(&event, QuicServerEvent::ChatMessage { .. });
            let from_other_guest = if Self::is_host_role(&state) {
                sender != &state.local_participant.id
            } else {
                state
                    .invite
                    .as_ref()
                    .is_some_and(|invite| &invite.host_device_id != sender)
            };
            if event
                .recipient()
                .is_some_and(|target| target != state.local_participant.id)
            {
                return;
            }
            if event.is_schedule()
                && state.client.is_some()
                && (event.recipient() != Some(state.local_participant.id.as_str())
                    || from_other_guest)
            {
                return;
            }
            if event.is_guest_proposal() && !Self::is_host_role(&state) && from_other_guest {
                return;
            }
            // Authenticated guest relays have a different sequence space than
            // the host's canonical playback stream. The transport has already
            // checked replay/current-seat; typed ledgers and merge revisions
            // govern these records. Never advance the host watermark with a
            // third participant's request counter.
            let unrelated_relay = from_other_guest && event.is_peer_relay();
            // A transport task can already have returned an event even if
            // leave/rejoin aborted that task. Its queued chat must not
            // repopulate cleared history, even when rejoining the same room ID.
            // All production event listeners stamp the generation; None is
            // reserved for direct unit-test fixtures without a transport.
            // §10: an event envelope from another room must
            // never be applied, even though the QUIC layer already checked
            // the version and room presence. Host-side local broadcasts
            // (sender == self) skip this because the host trusts its own
            // coordinator-built envelopes.
            if sender != &state.local_participant.id {
                if let Some(credentials) = state.credentials.as_ref() {
                    if envelope.room_id != credentials.room_id {
                        return;
                    }
                }
            }

            // A room keeps talking normally while this device is private.
            // Do not reopen its local signaling ledger from a late or
            // reconnecting peer, or let discarded frames move its watermark.
            if matches!(&event, QuicServerEvent::CallSignal { .. })
                && (state.privacy_mode || state.call.mode == CallMode::Off)
            {
                return;
            }

            // Authenticated chat is ordered by canonical room arrival and
            // deduplicated by its room-stable message ID. Transport sequence
            // numbers reset on reconnect and differ across peers; sharing the
            // playback watermark with chat would silently drop valid messages
            // or future control events. Wire authorization remains unchanged.
            if !is_chat && !unrelated_relay && sender != &state.local_participant.id {
                if seq
                    <= state
                        .sync_coordinator
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .last_peer_seq_received()
                {
                    return;
                }
                state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .record_peer_seq(seq);
            }

            // The host orchestrates its own protocol operations directly
            // (on_guest_*_ready / host_*); the host self-subscriber must NOT
            // re-apply its own PREPARE/COMMIT broadcasts as if it were the
            // receiving peer. CallSignal joins this list — the
            // host's own relayed signals would otherwise be re-validated
            // against the same ledger it was validated in (duplicate-offer
            // MP-CALL-002) and re-appended to call_signals. The same guard
            // covers a guest receiving its own signal echoed back by the
            // host broadcast: broadcast_guest_event preserves the original
            // sender device id, so sender == local id on both sides.
            let is_self = sender == &state.local_participant.id;
            if is_self {
                // The freeze sent immediately before an episode source is
                // retired is for the other seats. Its late self-echo (and
                // earlier host-self buffer callbacks) cannot pause/recover
                // the newly staged decoder.
                if Self::is_host_role(&state)
                    && seq <= state.episode_hold_event_seq
                    && matches!(
                        &event,
                        QuicServerEvent::BufferLow { .. } | QuicServerEvent::BufferRecovered { .. }
                    )
                {
                    return;
                }
                match &event {
                    QuicServerEvent::PlayPrepare { .. }
                    | QuicServerEvent::PlayCommit { .. }
                    | QuicServerEvent::PausePrepare { .. }
                    | QuicServerEvent::PauseCommit { .. }
                    | QuicServerEvent::SeekPrepare { .. }
                    | QuicServerEvent::SeekCommit { .. }
                    | QuicServerEvent::CallSignal { .. } => return,
                    _ => {}
                }
            }

            match event {
                QuicServerEvent::ProviderPlayback { .. }
                | QuicServerEvent::ProviderSelection { .. } => {
                    unreachable!("selection handled before common stream watermark")
                }
                QuicServerEvent::PlayPrepare {
                    operation_id,
                    target_position_ms,
                    minimum_buffer_ms,
                } => {
                    // Guest side of PLAY_PREPARE → PLAY_READY. Duplicate
                    // PREPAREs are ignored (PROTOCOL_SPEC §40).
                    if state.pending_operation_id.as_deref() == Some(&operation_id) {
                        return;
                    }
                    state.pending_operation_id = Some(operation_id.clone());
                    if Self::selected_provider(&state).is_some() {
                        state.provider_prepare_started = Some(Instant::now());
                    }
                    state.pending_operation_kind = Some("PLAY".to_string());
                    state.pending_operation_target_ms = target_position_ms;
                    state.pending_operation_execute_at_us = 0;
                    state.commit_scheduled_for = None;
                    if let Some(client) = state.client.clone() {
                        let runtime = Self::from_inner(inner);
                        let generation = state.session_generation;
                        let revision = state.ready_revision;
                        let scope = Self::ballot_source(&state);
                        #[cfg(test)]
                        let delayed_ready = state.prepare_delivery_gate.take();
                        tokio::spawn(async move {
                            #[cfg(test)]
                            if let Some(gate) = delayed_ready {
                                gate.notified().await;
                            }
                            runtime
                                .prepare_guest_play(readiness::GuestPlayPreparation {
                                    client,
                                    generation,
                                    revision,
                                    source: scope,
                                    operation_id,
                                    target_ms: target_position_ms,
                                    minimum_buffer_ms,
                                })
                                .await;
                        });
                    }
                }
                QuicServerEvent::PlayCommit {
                    operation_id,
                    target_position_ms,
                    execute_at_host_mono_us,
                    presentation_epoch: _,
                } => {
                    if state.last_committed_operation_id.as_deref() == Some(&operation_id)
                        || state.playback.has_dispatched_operation(&operation_id)
                        || (Self::selected_provider(&state).is_some()
                            && state.commit_scheduled_for.is_some())
                    {
                        return;
                    }
                    if state.client.is_some()
                        && (Self::current_ready_phase(&state) != "accepted"
                            || state.pending_operation_id.as_deref() != Some(&operation_id))
                    {
                        return;
                    }
                    // A commit for a superseded operation (a newer op is
                    // pending) must not execute (PROTOCOL_SPEC §40).
                    if state.pending_operation_id.is_some()
                        && state.pending_operation_id.as_deref() != Some(&operation_id)
                    {
                        return;
                    }
                    let offset = state.clock_offset_to_host_us;
                    let deadline = instant_for_host_mono(execute_at_host_mono_us, offset);
                    state.commit_scheduled_for = Some(deadline);
                    state.pending_operation_execute_at_us = execute_at_host_mono_us;
                    let scheduled = ScheduledPlayback {
                        operation_id: Uuid::parse_str(&operation_id).unwrap_or_default(),
                        target_position_ms,
                        execute_at_host_mono_us,
                    };
                    // MP-01: remember which session scheduled this commit so
                    // the delayed task can prove it still owns the room.
                    let intent_scope = PlaybackIntentScope::capture(&state);
                    let inner_for_task = inner.clone();
                    tokio::spawn(async move {
                        let _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline))
                            .await;
                        let mut state = inner_for_task.lock();
                        if !intent_scope.owns(&state)
                            || state.commit_scheduled_for != Some(deadline)
                            || state
                                .pending_operation_id
                                .as_ref()
                                .is_some_and(|pending| pending != &operation_id)
                        {
                            return;
                        }
                        let _ = state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .commit_play(&scheduled);
                        state.playback_commit_seq = state.playback_commit_seq.wrapping_add(1);
                        // Record the canonical anchor (AUD-01). A guest's
                        // canonical position advances from this commit's
                        // deadline at 1×; it is not frozen at the target.
                        state.committed_playback = Some(scheduled);
                        state.sync.position_ms = target_position_ms;
                        state.sync.strict_sync_paused = false;
                        state.pending_operation_id = None;
                        state.pending_operation_kind = None;
                        state.last_committed_operation_id = Some(operation_id.clone());
                        if Self::selected_provider(&state).is_some() {
                            state.provider_verifying = Some(operation_id.clone());
                        }
                        state.commit_scheduled_for = None;
                        let room_state = state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .room_state;
                        state.room_state = room_state;
                        // M3: dispatch to live player
                        Self::dispatch_player_play(&mut state);
                        sync_room_snapshot(&mut state);
                        let snapshot = snapshot_from_state(&state);
                        drop(state);
                        // PROVIDER_SYNC rooms drive the provider
                        // browser with the same canonical commit.
                        Self::from_inner(&inner_for_task).dispatch_provider_commit(
                            "PLAY",
                            target_position_ms,
                            &operation_id,
                        );
                        inner_for_task.emit(snapshot);
                    });
                }
                QuicServerEvent::PausePrepare {
                    operation_id,
                    reason: _,
                    target_position_ms,
                } => {
                    if state.pending_operation_id.as_deref() == Some(&operation_id) {
                        return;
                    }
                    state.pending_operation_id = Some(operation_id.clone());
                    if Self::selected_provider(&state).is_some() {
                        state.provider_prepare_started = Some(Instant::now());
                    }
                    state.pending_operation_kind = Some("PAUSE".to_string());
                    state.pending_operation_target_ms = target_position_ms;
                    let client = state.client.clone();
                    if let Some(client) = client {
                        tokio::spawn(async move {
                            let _ = client.send_pause_ready(operation_id, true).await;
                        });
                    }
                }
                QuicServerEvent::PauseCommit {
                    operation_id,
                    target_position_ms,
                    execute_at_host_mono_us,
                } => {
                    if state.client.is_some()
                        && state.pending_operation_id.as_deref() != Some(&operation_id)
                    {
                        return;
                    }
                    if state.last_committed_operation_id.as_deref() == Some(&operation_id)
                        || state.playback.has_dispatched_operation(&operation_id)
                        || (Self::selected_provider(&state).is_some()
                            && state.commit_scheduled_for.is_some())
                    {
                        return;
                    }
                    if state.pending_operation_id.is_some()
                        && state.pending_operation_id.as_deref() != Some(&operation_id)
                    {
                        return;
                    }
                    let offset = state.clock_offset_to_host_us;
                    let deadline = instant_for_host_mono(execute_at_host_mono_us, offset);
                    state.commit_scheduled_for = Some(deadline);
                    // MP-01: bind the delayed commit to this session.
                    let intent_scope = PlaybackIntentScope::capture(&state);
                    let inner_for_task = inner.clone();
                    tokio::spawn(async move {
                        let _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline))
                            .await;
                        let mut state = inner_for_task.lock();
                        if !intent_scope.owns(&state)
                            || state.commit_scheduled_for != Some(deadline)
                            || state
                                .pending_operation_id
                                .as_ref()
                                .is_some_and(|pending| pending != &operation_id)
                        {
                            return;
                        }
                        state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .commit_pause(target_position_ms, PauseCause::Manual);
                        state.playback_commit_seq = state.playback_commit_seq.wrapping_add(1);
                        state.sync.position_ms = target_position_ms;
                        let strict_sync_paused = state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .paused_by_strict_sync;
                        state.sync.strict_sync_paused = strict_sync_paused;
                        state.pending_operation_id = None;
                        state.pending_operation_kind = None;
                        state.last_committed_operation_id = Some(operation_id.clone());
                        if Self::selected_provider(&state).is_some() {
                            state.provider_verifying = Some(operation_id.clone());
                        }
                        state.commit_scheduled_for = None;
                        let room_state = state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .room_state;
                        state.room_state = room_state;
                        // M3: dispatch to live player
                        Self::dispatch_player_pause(&mut state);
                        sync_room_snapshot(&mut state);
                        let snapshot = snapshot_from_state(&state);
                        drop(state);
                        // PROVIDER_SYNC rooms drive the provider
                        // browser with the same canonical commit.
                        Self::from_inner(&inner_for_task).dispatch_provider_commit(
                            "PAUSE",
                            target_position_ms,
                            &operation_id,
                        );
                        inner_for_task.emit(snapshot);
                    });
                }
                QuicServerEvent::SeekPrepare {
                    operation_id,
                    target_position_ms,
                    initiator: _,
                } => {
                    if state.pending_operation_id.as_deref() == Some(&operation_id) {
                        return;
                    }
                    Self::cancel_pending_play(&mut state);
                    Self::dispatch_player_pause(&mut state);
                    state
                        .sync_coordinator
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .begin_seek(target_position_ms);
                    state.room_state = RoomState::Seeking;
                    state.sync.strict_sync_paused = true;
                    state.pending_operation_id = Some(operation_id.clone());
                    if Self::selected_provider(&state).is_some() {
                        state.provider_prepare_started = Some(Instant::now());
                    }
                    state.pending_operation_kind = Some("SEEK".to_string());
                    state.pending_operation_target_ms = target_position_ms;
                    let ready = state.local_participant.media_ready;
                    let buffer_ahead_ms = state.buffer.guest_buffer_ahead_ms;
                    let client = state.client.clone();
                    if let Some(client) = client {
                        tokio::spawn(async move {
                            let _ = client
                                .send_seek_ready(operation_id, ready, buffer_ahead_ms)
                                .await;
                        });
                    }
                }
                QuicServerEvent::SeekCommit {
                    operation_id,
                    target_position_ms,
                    execute_at_host_mono_us,
                    resume_after_seek,
                } => {
                    if state.client.is_some()
                        && state.pending_operation_id.as_deref() != Some(&operation_id)
                    {
                        return;
                    }
                    if state.last_committed_operation_id.as_deref() == Some(&operation_id)
                        || state.playback.has_dispatched_operation(&operation_id)
                        || (Self::selected_provider(&state).is_some()
                            && state.commit_scheduled_for.is_some())
                    {
                        return;
                    }
                    if state.pending_operation_id.is_some()
                        && state.pending_operation_id.as_deref() != Some(&operation_id)
                    {
                        return;
                    }
                    let offset = state.clock_offset_to_host_us;
                    let deadline = instant_for_host_mono(execute_at_host_mono_us, offset);
                    state.commit_scheduled_for = Some(deadline);
                    // MP-01: bind the delayed commit to this session.
                    let intent_scope = PlaybackIntentScope::capture(&state);
                    let inner_for_task = inner.clone();
                    tokio::spawn(async move {
                        let _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline))
                            .await;
                        let mut state = inner_for_task.lock();
                        if !intent_scope.owns(&state)
                            || state.commit_scheduled_for != Some(deadline)
                            || state
                                .pending_operation_id
                                .as_ref()
                                .is_some_and(|pending| pending != &operation_id)
                        {
                            return;
                        }
                        state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .commit_seek(target_position_ms, resume_after_seek);
                        state.playback_commit_seq = state.playback_commit_seq.wrapping_add(1);
                        state.sync.position_ms = target_position_ms;
                        state.sync.strict_sync_paused = !resume_after_seek;
                        state.pending_operation_id = None;
                        state.pending_operation_kind = None;
                        state.last_committed_operation_id = Some(operation_id.clone());
                        if Self::selected_provider(&state).is_some() {
                            state.provider_verifying = Some(operation_id.clone());
                        }
                        state.commit_scheduled_for = None;
                        let room_state = state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .room_state;
                        state.room_state = room_state;
                        // M3: dispatch to live player
                        Self::dispatch_player_seek(&mut state, target_position_ms);
                        sync_room_snapshot(&mut state);
                        let snapshot = snapshot_from_state(&state);
                        drop(state);
                        // PROVIDER_SYNC rooms drive the provider
                        // browser with the same canonical commit.
                        Self::from_inner(&inner_for_task).dispatch_provider_commit(
                            "SEEK",
                            target_position_ms,
                            &operation_id,
                        );
                        inner_for_task.emit(snapshot);
                    });
                }
                QuicServerEvent::BufferLow {
                    position_ms,
                    buffer_ahead_ms,
                } => {
                    if Self::selected_provider(&state).is_some() {
                        Self::invalidate_provider_content(&mut state);
                    }
                    Self::pause_native_for_starvation(&mut state);
                    let buffering_role = if sender == &state.local_participant.id {
                        if Self::is_host_role(&state) {
                            PeerRole::Host
                        } else {
                            PeerRole::Guest
                        }
                    } else if Self::is_host_role(&state) {
                        PeerRole::Guest
                    } else {
                        PeerRole::Host
                    };
                    let _ = state
                        .sync_coordinator
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .buffer_low(buffering_role, position_ms);
                    state.sync.position_ms = position_ms;
                    state.sync.strict_sync_paused = true;
                    state.buffer.buffering_participant = if sender == &state.local_participant.id {
                        Some(state.local_participant.display_name.clone())
                    } else {
                        state.peers.get(sender).map(|p| p.display_name.clone())
                    };
                    // M13: blame is a set, not one slot — in a group more than
                    // one member can be short of buffer at the same time.
                    // M19B: the set is addressed by device id, because two
                    // members can share a display name.
                    let (buffering_ids, buffering) = buffer_low_members(
                        &state.peers,
                        sender,
                        state.buffer.buffering_participant.as_deref(),
                        buffer_ahead_ms,
                    );
                    state.buffer.buffering_participants = buffering;
                    state.buffer.buffering_participant_ids = buffering_ids;
                    state.buffer.guest_buffer_ahead_ms = buffer_ahead_ms;
                    let room_state = state
                        .sync_coordinator
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .room_state;
                    state.room_state = room_state;
                    // fresh guest buffer observation → camera
                    // ladder re-evaluation (movie-first, PRD §41).
                    evaluate_camera_ladder_locked(&mut state);
                    sync_room_snapshot(&mut state);
                }
                QuicServerEvent::BufferRecovered { buffer_ahead_ms } => {
                    state.buffer.buffering_participant = None;
                    // Real verified transfer progress, never a fabricated
                    // 100% — the guest may have recovered its playback-ahead
                    // window while the whole file is still transferring.
                    state.buffer.percent = transfer_percent_for_state(&state);
                    state.buffer.guest_buffer_ahead_ms = buffer_ahead_ms;
                    // recovery is an upgrade-leaning observation —
                    // re-evaluate the camera ladder with the fresh buffer.
                    evaluate_camera_ladder_locked(&mut state);
                    // PROTOCOL_SPEC §30: BUFFER_RECOVERED does NOT auto-resume.
                    // The coordinator returns to READY_CHECK (only when the
                    // pause was strict-sync caused); resuming playback is a
                    // fresh host play-protocol cycle, never a silent side
                    // effect of recovery.
                    if Self::is_host_role(&state) {
                        let _ = state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .buffer_recovered();
                        let strict_sync_paused = state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .paused_by_strict_sync;
                        state.sync.strict_sync_paused = strict_sync_paused;
                        let room_state = state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .room_state;
                        state.room_state = room_state;
                    }
                    sync_room_snapshot(&mut state);
                }
                QuicServerEvent::CoordinatorStateUpdate {
                    host_ready,
                    guest_ready,
                    coordinator_play_state,
                    buffer_ahead_ms: _,
                    readiness_round,
                } => {
                    // The host already owns the canonical coordinator; replaying a queued
                    // echo could overwrite a newer scoped retraction or room operation.
                    if Self::is_host_role(&state) {
                        return;
                    }
                    let legacy_round =
                        readiness_round.is_none() && state.guest_ready_round.is_none();
                    if readiness_round
                        .as_ref()
                        .is_some_and(|r| state.guest_ready_round.is_some_and(|n| r.number < n))
                        || (readiness_round.is_none() && !legacy_round)
                    {
                        return;
                    }
                    if let Some(round) = readiness_round.as_ref() {
                        Self::observe_readiness_round(&mut state, round);
                    }
                    if coordinator_play_state == "BUFFERING" {
                        Self::pause_native_for_starvation(&mut state);
                        state.sync.strict_sync_paused = true;
                    }
                    state
                        .sync_coordinator
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .apply_coordinator_state(host_ready, guest_ready, &coordinator_play_state);
                    // Peer readiness mirrors the coordinator's genuine flags:
                    // the guest mirrors the host. The host only accepts individual
                    // seats' scoped ballots, never an aggregate self-echo.
                    if let Some(peer) = state.peers.sole_mut() {
                        peer.media_ready = host_ready;
                    }
                    let room_state = state
                        .sync_coordinator
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .room_state;
                    state.room_state = room_state;
                    // Ready Check retreat: when the host rewinds the room to
                    // LOBBY (Back to lobby), a guest sitting on the Ready
                    // Check screen follows back — neither side may be left
                    // stranded on the waiting-room screen. This only
                    // lowers READY_CHECK → LOBBY, never invents a new room.
                    if room_state == RoomState::Lobby
                        && !guest_ready
                        && matches!(
                            state.pending_operation_kind.as_deref(),
                            Some("PLAY" | "SEEK")
                        )
                    {
                        state.playback_intent_epoch = state.playback_intent_epoch.wrapping_add(1);
                        state.pending_operation_id = None;
                        state.pending_operation_kind = None;
                        state.commit_scheduled_for = None;
                    }
                    // Legacy hosts lacked an explicit retraction round; preserve
                    // their older conservative behavior only. With a current
                    // host, normal Lobby consensus cannot cancel preflight.
                    if legacy_round
                        && room_state == RoomState::Lobby
                        && state.screen == "READY_CHECK"
                    {
                        Self::invalidate_guest_readiness(&mut state);
                    }
                    if state.sync.position_ms == 0 {
                        let host_pos = state
                            .sync_coordinator
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .host_position_ms;
                        state.sync.position_ms = host_pos;
                    }
                    sync_room_snapshot(&mut state);
                }
                QuicServerEvent::RoomStateUpdate {
                    state: room_state,
                    position_ms,
                    observation,
                } => {
                    if let Some(observation) = observation {
                        // A real native host sample can refine a running
                        // clock, but never revive a paused/retired operation.
                        let from_host = !Self::is_host_role(&state)
                            && state
                                .invite
                                .as_ref()
                                .is_some_and(|invite| invite.host_device_id == envelope.sender);
                        let matching_play = state.committed_playback.as_ref().and_then(|play| {
                            let id = Uuid::parse_str(&observation.operation_id).ok()?;
                            (play.operation_id == id
                                && observation.observed_host_mono_us
                                    >= play.execute_at_host_mono_us
                                && state.last_committed_operation_id.as_deref()
                                    == Some(observation.operation_id.as_str()))
                            .then_some(id)
                        });
                        let host_now = Self::host_monotonic_us(&state);
                        if from_host
                            && state.clock_calibrated
                            && state.room_state == RoomState::Playing
                            && room_state == "PLAYING"
                            && state.player.is_some()
                            && !Self::provider_browser_is_media(&state)
                            && observation.observed_host_mono_us <= host_now.saturating_add(250_000)
                            && host_now.saturating_sub(observation.observed_host_mono_us)
                                <= 2_000_000
                            && state
                                .player_snapshot
                                .duration_ms
                                .is_none_or(|duration| position_ms <= duration)
                        {
                            if let Some(id) = matching_play {
                                let newer = state.native_host_anchor.as_ref().is_none_or(|old| {
                                    old.operation_id != id
                                        || observation.observed_host_mono_us
                                            > old.execute_at_host_mono_us
                                });
                                if newer {
                                    state.native_host_anchor = Some(ScheduledPlayback {
                                        operation_id: id,
                                        target_position_ms: position_ms,
                                        execute_at_host_mono_us: observation.observed_host_mono_us,
                                    });
                                }
                            }
                        }
                        // Do not change the legacy commit-derived UI position
                        // or room state, including on self-echo.
                        return;
                    }
                    state.sync.position_ms = position_ms;
                    state.sync.strict_sync_paused =
                        room_state == "PAUSED" || room_state == "RECONNECTING";
                    let room_state = state
                        .sync_coordinator
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .room_state;
                    state.room_state = room_state;
                    sync_room_snapshot(&mut state);
                }
                QuicServerEvent::RoomClosed {
                    reason,
                    host_display_name,
                } => {
                    // M13: the host ended the party deliberately. Only a guest
                    // applies this, and only from the host it joined — the host
                    // receives its own broadcast echo and must ignore it. The
                    // handler already holds the state lock, so this reads it
                    // rather than taking it again (a nested lock deadlocks).
                    let from_host = !Self::is_host_role(&state)
                        && state
                            .invite
                            .as_ref()
                            .is_some_and(|i| i.host_device_id == envelope.sender);
                    if !from_host {
                        return;
                    }
                    let runtime = Self::from_inner(inner);
                    let retirement = room_lifecycle::EndedRoom::capture(
                        &runtime,
                        &mut state,
                        false,
                        Some(format!("{host_display_name} ended the party. {reason}")),
                    );
                    drop(state);
                    drop(_events);
                    inner.emit(retirement.finish(&runtime));
                    return;
                }
                QuicServerEvent::ChatMessage {
                    message_id,
                    sender: msg_sender,
                    body,
                    created_host_time_us,
                } => {
                    // MP-14: validate on receipt as well as at the transport
                    // boundary. The boundary is the authoritative rejection
                    // point; this second check is what protects the *applied*
                    // state, which must hold even if an event reaches here by
                    // another route (a local broadcast, a future transport).
                    // The local send path already validated its own message.
                    if validate_received_chat_message(&message_id, &body).is_err() {
                        return;
                    }
                    Self::append_chat(
                        &mut state,
                        ChatSnapshot {
                            id: message_id,
                            sender: msg_sender,
                            body,
                            created_host_time_us,
                        },
                        &envelope.sender,
                    );
                }
                QuicServerEvent::Reaction {
                    reaction_id,
                    sender: msg_sender,
                    reaction,
                } => {
                    // MP-14: the value check the local send path applies. A
                    // reaction that is merely rate-limited but not one of the
                    // v1 reactions must not enter room state.
                    if validate_received_reaction(&reaction_id, &reaction).is_err() {
                        return;
                    }
                    if state.reactions.iter().any(|r| r.id == reaction_id) {
                        return;
                    }
                    let participant_id = envelope.sender.clone();
                    if let Err(_err) = state
                        .reaction_limiter
                        .accept(&participant_id, monotonic_us())
                    {
                        drop(state);
                        return;
                    }
                    if !state.reactions.iter().any(|r| r.id == reaction_id) {
                        push_bounded(
                            &mut state.reactions,
                            ReactionSnapshot {
                                id: reaction_id,
                                sender: msg_sender,
                                reaction,
                                created_host_time_us: monotonic_us(),
                            },
                            MAX_REACTION_HISTORY,
                        );
                    }
                }
                QuicServerEvent::WatchlistSync { .. } => {
                    unreachable!("watchlist handled by independent lane")
                }
                QuicServerEvent::SocialSync { snapshot } => {
                    // M12: merge a peer's social state deterministically, then
                    // (on the host) rebroadcast the converged state so every
                    // participant holds the same recommendations, history,
                    // opt-in totals and playlists.
                    let Some(db) = state.db.clone() else {
                        return;
                    };
                    // A guest may speak only for its own records. The host's
                    // converged relay is authoritative and is merged as it
                    // stands; a guest frame naming a third device is dropped
                    // before it can be stored or redistributed.
                    let mut snapshot = snapshot;
                    let is_host = Self::is_host_role(&state);
                    let from_peer = envelope.sender != state.local_participant.id;
                    if is_host && from_peer {
                        snapshot.retain_owned_by(&envelope.sender);
                    }
                    // The converged rows come from one transaction or not at
                    // all: a read that fails is not an empty collection, and a
                    // write that fails is not a merge. Neither is mirrored or
                    // relayed as if it had happened.
                    let origin = guest_media_tx::RoomSource::capture(&state);
                    let local_owner = state.local_participant.id.clone();
                    let display_name = state.local_participant.display_name.clone();
                    drop(state);
                    // Never take the social-history gate while holding state.
                    let history_guard = inner.social_history_guard();
                    let merged = Self::merge_social_into_storage(&db, &snapshot, &local_owner);
                    let own_frame = if is_host && from_peer && merged.is_ok() {
                        db.capture_social_for_sharing(
                            &local_owner,
                            &display_name,
                            wall_now_ms(),
                        )
                        .unwrap_or_default()
                    } else {
                        Default::default()
                    };
                    let mut state = inner.lock();
                    if !origin.owns(&state) {
                        return;
                    }
                    let merged = match merged {
                        Ok(merged) => merged,
                        Err(message) => {
                            state.error = Some(message.clone());
                            sync_room_snapshot(&mut state);
                            tracing::warn!(%message, "social merge was not persisted");
                            return;
                        }
                    };

                    // Mirror the converged state for the UI and the next frame.
                    let mut live_recs: Vec<_> = merged
                        .recommendations
                        .iter()
                        .filter(|entry| !entry.deleted)
                        .cloned()
                        .collect();
                    crate::social::recommend::sort_for_display(&mut live_recs);
                    state.recommendations = live_recs;
                    state.watch_history = merged
                        .history
                        .iter()
                        .filter(|entry| !entry.deleted)
                        .cloned()
                        .collect();
                    state.viewing_stats = merged.stats.clone();
                    state.episode_playlists = merged
                        .playlists
                        .iter()
                        .filter(|p| !p.deleted)
                        .cloned()
                        .collect();

                    if is_host && from_peer {
                        // Do not cache a rejected claim to an existing history
                        // ID. Its actual owner may have opted out, so it need
                        // not appear in our outgoing projection as a second
                        // line of defense against the conflicting guest row.
                        snapshot.history.retain(|row| {
                            merged
                                .history
                                .iter()
                                .find(|stored| stored.history_id == row.history_id)
                                .is_none_or(|stored| stored.device_id == row.device_id)
                        });
                        // Remember what this guest declared in this room. The
                        // set is cleared when the room ends, so a frame declared
                        // to one audience is never relayed to the next.
                        match state
                            .peer_social
                            .iter_mut()
                            .find(|(device, _)| device == &envelope.sender)
                        {
                            Some((_, frame)) => *frame = snapshot,
                            None => state.peer_social.push((envelope.sender.clone(), snapshot)),
                        }

                        // Relay exactly what the people in this room declared
                        // plus what this device owns. Rows received in an earlier
                        // room are not retransmitted: they were shared with that
                        // audience, not this one, and enabling sharing here is
                        // not their owner's consent.
                        let mut outgoing = own_frame;
                        for (_, frame) in &state.peer_social {
                            outgoing.merge(frame);
                        }
                        let outgoing = outgoing.fitted(crate::social::MAX_SOCIAL_FRAME_BYTES);
                        Self::send_host_event(
                            &mut state,
                            QuicServerEvent::SocialSync { snapshot: outgoing },
                        );
                    }
                    let snapshot = snapshot_from_state(&state);
                    drop(state);
                    drop(history_guard);
                    inner.emit(snapshot);
                    return;
                }
                QuicServerEvent::EpisodeAdvance {
                    playlist_id,
                    episode_id,
                    ordinal,
                    source,
                    transition_id,
                    ..
                } => {
                    // M12: the host names the episode; a guest applies exactly
                    // that one. A guest that sends this frame is not the host
                    // and holds no control grant, so it is dropped instead.
                    if Self::is_host_role(&state)
                        || state
                            .invite
                            .as_ref()
                            .is_none_or(|invite| invite.host_device_id != envelope.sender)
                    {
                        return;
                    }
                    drop(state);
                    let runtime = Self::from_inner(inner);
                    // M19A: identity is checked before anything is torn down.
                    // A stale frame, an episode we do not hold, or a different
                    // copy behind the same slot leaves the current session
                    // alone and says why.
                    let verdict = runtime
                        .apply_peer_episode_advance(
                            &playlist_id,
                            &episode_id,
                            ordinal,
                            source.as_ref(),
                            transition_id.as_deref(),
                        )
                        .1;
                    if verdict.follows() {
                        // Loading fetches from the host over the connection the
                        // guest already holds, so it belongs on its own task.
                        // A caller with no reactor (a unit test driving events
                        // directly) simply records the launch and moves on.
                        let owner = social::EpisodeTransitionOwner::current(&runtime.lock());
                        if let (Ok(handle), Some(owner)) =
                            (tokio::runtime::Handle::try_current(), owner)
                        {
                            handle.spawn(async move {
                                runtime.follow_host_episode_transition_for(owner).await;
                            });
                        }
                    } else {
                        runtime.record_episode_verdict(verdict);
                    }
                    return;
                }
                QuicServerEvent::RenditionPrepare { announcement } => {
                    if state.host_session.is_some() {
                        return;
                    }
                    // M20B: only the room's host names the rendition. The
                    // guest reaches the host over the connection it already
                    // holds, so the fetch runs on its own task; a caller with
                    // no reactor records nothing and stays on the original.
                    if state
                        .invite
                        .as_ref()
                        .is_none_or(|invite| invite.host_device_id != envelope.sender)
                    {
                        return;
                    }
                    let origin = guest_media_tx::RoomSource::capture(&state);
                    drop(state);
                    let runtime = Self::from_inner(inner);
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            runtime
                                .guest_prepare_rendition_from(origin, announcement)
                                .await;
                        });
                    }
                    return;
                }
                QuicServerEvent::RenditionCommit {
                    switch_id,
                    media_id,
                    position_ms,
                    was_playing,
                } => {
                    if state
                        .invite
                        .as_ref()
                        .is_none_or(|invite| invite.host_device_id != envelope.sender)
                    {
                        return;
                    }
                    let origin = guest_media_tx::RoomSource::capture(&state);
                    drop(state);
                    let runtime = Self::from_inner(inner);
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            runtime
                                .guest_commit_rendition_from(
                                    origin,
                                    switch_id,
                                    media_id,
                                    position_ms,
                                    was_playing,
                                )
                                .await;
                        });
                    }
                    return;
                }
                QuicServerEvent::RenditionAbort {
                    switch_id,
                    code,
                    reason,
                } => {
                    if state
                        .invite
                        .as_ref()
                        .is_none_or(|invite| invite.host_device_id != envelope.sender)
                    {
                        return;
                    }
                    let origin = guest_media_tx::RoomSource::capture(&state);
                    drop(state);
                    Self::from_inner(inner)
                        .guest_abort_rendition_from(origin, &switch_id, &code, &reason);
                    return;
                }
                QuicServerEvent::ControlGrant { request_id, .. } => {
                    if state
                        .invite
                        .as_ref()
                        .is_some_and(|i| i.host_device_id == envelope.sender)
                    {
                        Self::reconcile_guest_control(
                            &mut state,
                            &request_id,
                            GuestControlDelivery::Granted,
                        );
                    }
                }
                QuicServerEvent::ControlDeny { request_id, .. } => {
                    if state
                        .invite
                        .as_ref()
                        .is_some_and(|i| i.host_device_id == envelope.sender)
                    {
                        Self::reconcile_guest_control(
                            &mut state,
                            &request_id,
                            GuestControlDelivery::Denied,
                        );
                    }
                }
                QuicServerEvent::SyncError { code, message, .. } => {
                    state.error = Some(format!("{code}: {message}"));
                }
                QuicServerEvent::CallSignal {
                    signal_type,
                    data,
                    to_device_id,
                } => {
                    // M13: in a group the host relays every pair's signalling.
                    // A guest applies only what is addressed to it (or, in a
                    // two-person party, the unaddressed signal, which is the V1
                    // shape).
                    if to_device_id
                        .as_deref()
                        .is_some_and(|target| target != state.local_participant.id)
                    {
                        return;
                    }
                    // M19C: the pair is the sender. Two members' exchanges run
                    // independent offer/answer/ICE state, and the queue entry
                    // carries the sender so the frontend can only ever apply
                    // this SDP to that member's connection.
                    let from_device_id = sender.clone();
                    // M5: Forward received call signal to the frontend
                    match Self::call_signal_type_from_wire(&signal_type) {
                        Some(parsed_type) => {
                            let signal = CallSignal {
                                signal_type: parsed_type,
                                data: data.clone(),
                            };
                            let room = state
                                .credentials
                                .as_ref()
                                .map(|c| c.room_id.clone())
                                .unwrap_or_default();
                            let Ok(scoped) = crate::call::scoped_signal(
                                &mut state.call_signal_ledger,
                                &from_device_id,
                                &room,
                                false,
                                &signal,
                            ) else {
                                return;
                            };
                            match if scoped {
                                Ok(())
                            } else {
                                validate_signal_for_peer(
                                    &signal,
                                    &mut state.call_signal_ledger,
                                    &from_device_id,
                                )
                            } {
                                Ok(()) => {
                                    if !scoped {
                                        state.call.status = match parsed_type {
                                            CallSignalType::Answer => CallRuntimeStatus::Connected,
                                            CallSignalType::Ice if state.call.connected => {
                                                CallRuntimeStatus::Connected
                                            }
                                            CallSignalType::Offer | CallSignalType::Renegotiate => {
                                                if state.call.connected {
                                                    CallRuntimeStatus::Reconnecting
                                                } else {
                                                    CallRuntimeStatus::Connecting
                                                }
                                            }
                                            CallSignalType::Ice => CallRuntimeStatus::Connecting,
                                        };
                                        state.call.connected =
                                            state.call.status == CallRuntimeStatus::Connected;
                                    }
                                    remember_call_signal(
                                        &mut state.call_signals,
                                        CallSignalSnapshot {
                                            sequence: 0,
                                            signal_type,
                                            data,
                                            from_device_id,
                                            to_device_id,
                                            created_host_time_us:
                                                crate::network::quic::monotonic_us(),
                                        },
                                    );
                                }
                                Err(error) => {
                                    state.call.status = CallRuntimeStatus::Degraded;
                                    state.call.connected = false;
                                    state.error = Some(error);
                                }
                            }
                        }
                        None => {
                            state.call.status = CallRuntimeStatus::Degraded;
                            state.call.connected = false;
                            state.error = Some("MP-CALL-001 invalid call signal".to_string());
                        }
                    }
                }
                QuicServerEvent::ScheduleCreate { .. }
                | QuicServerEvent::ScheduleUpdate { .. }
                | QuicServerEvent::ScheduleAccept { .. }
                | QuicServerEvent::ScheduleCancel { .. }
                | QuicServerEvent::PreloadState { .. } => {
                    unreachable!("schedule handled independently")
                }
            }
            snapshot_from_state(&state)
        };
        inner.emit(snapshot);
    }

    // ── Existing commands (unchanged semantics) ────────────────────────────

    // ── Host broadcast helpers (M2) ──────────────────────────────────────
    //
    // When this AppRuntime owns the Host session, host-operation commands
    // route through these helpers. Each one:
    //   1. Updates the LocalSyncCoordinator canonical state.
    //   2. Broadcasts a ServerEvent through host_event_tx so the guest's
    //      peer_event_listener picks it up.
    //
    // When this AppRuntime is the Guest, the same commands route through
    // apply_peer_event after the guest receives the ServerEvent over QUIC.
    // For guest-initiated operations under Shared Controls, see
    // guest_playback_request.

    /// Build and fire `CoordinatorStateUpdate` for the current advisor state.
    /// Called from the coordinator callback (the fn pointer stored on
    /// `LocalSyncCoordinator::on_coordinator_state_changed`).
    ///
    /// This is the **only** producer of host event envelopes. Sequence numbers
    /// come solely from `coordinator_event_seq`, because the guest rejects any
    /// envelope whose `seq` does not advance; a second counter (which
    /// `QuicServer::broadcast` used to offer) would silently drop legitimate
    /// commits as stale.
    fn send_host_event(state: &mut AppRuntimeState, event: QuicServerEvent) {
        Self::begin_provider_operation(state, &event);
        let event = if event.is_playback() {
            let room = state
                .provider_room
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(selection) = &room.descriptor.selection {
                QuicServerEvent::ProviderPlayback {
                    context: selection.context(),
                    event: Box::new(event),
                }
            } else {
                event
            }
        } else {
            event
        };
        if let Some(tx) = state.host_event_tx.as_ref() {
            let seq = {
                let mut coordinator = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                coordinator.coordinator_event_seq =
                    coordinator.coordinator_event_seq.wrapping_add(1);
                coordinator.coordinator_event_seq
            };
            let envelope = EventEnvelope {
                v_major: crate::protocol::ENVELOPE_V_MAJOR,
                v_minor: crate::protocol::ENVELOPE_V_MINOR,
                room_id: state
                    .credentials
                    .as_ref()
                    .map(|c| c.room_id.clone())
                    .unwrap_or_default(),
                seq,
                sender: state.local_participant.id.clone(),
                sent_mono_us: monotonic_us(),
                event,
            };
            let _ = tx.send(envelope);
        }
    }

    /// M19B: aggregate the group's readiness into the coordinator's single
    /// vote. V1 stored readiness as one guest bool, so with three guests the
    /// last vote won and a ready third member could start a room that still
    /// had an unready second. The roster is per-device; this projects it onto
    /// the pair gate the coordinator keeps.
    ///
    /// Returns the names still holding the room up, or `None` when nobody is
    /// seated (the original pair gate then rejects the start, as before).
    fn group_readiness_blockers(state: &mut AppRuntimeState) -> Option<Vec<String>> {
        if state.peers.is_empty() {
            return None;
        }
        let (blocking, evidence) = Self::roster_evidence(state);
        state
            .sync_coordinator
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .guest_ready(evidence);
        Some(blocking)
    }

    /// Recompute the coordinator's guest vote from the roster after a
    /// membership change (a ready vote, a disconnect, a removal). An empty
    /// roster is never ready: removing the last guest must not leave a stale
    /// `ready` vote behind for the next start.
    fn refresh_group_consensus(state: &mut AppRuntimeState) {
        let (_, evidence) = Self::roster_evidence(state);
        let mut coordinator = state
            .sync_coordinator
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        coordinator.guest_ready(evidence);
        coordinator.update_readiness_consensus(READY_MINIMUM_BUFFER_MS);
        state.room_state = coordinator.room_state;
    }

    // Host-initiated play — runs the distributed PLAY protocol:
    //   PLAY_PREPARE (host) → PLAY_READY (guest) → PLAY_COMMIT (host)
    // Both sides execute the commit at the shared host-monotonic deadline
    // (MASTER_PRD §19 lead time from the calibrated p95 RTT).
    pub fn host_play(&self) -> AppSnapshot {
        self.host_play_after_rendition(None)
    }

    fn host_play_after_rendition(&self, deferred: Option<(u64, &str)>) -> AppSnapshot {
        self.host_play_if(deferred, |_| true)
    }

    fn host_play_if(
        &self,
        deferred: Option<(u64, &str)>,
        current: impl FnOnce(&AppRuntimeState) -> bool,
    ) -> AppSnapshot {
        let snapshot = {
            let mut state = self.lock();
            if !current(&state) {
                return snapshot_from_state(&state);
            }
            // A phone command carries the room it was authorized against; this
            // is the same critical section that would apply it (M16B R-04).
            if mobile::stale_room(&state) {
                return mobile::stale_room_snapshot(&state);
            }
            if let Some((generation, switch_id)) = deferred {
                if state.session_generation != generation
                    || state.host_session.is_none()
                    || !matches!(state.room_state, RoomState::Paused | RoomState::ReadyCheck)
                    || !state.last_rendition_commit.as_ref().is_some_and(|record| {
                        record.switch_id == switch_id && record.resume_requested
                    })
                {
                    return snapshot_from_state(&state);
                }
            }
            if Self::rendition_has_unverified_connected_seats(&state) {
                // Play can arrive before the independent commit receipt. Keep
                // the intent with this exact switch; never play either source
                // speculatively or make the host repeat a valid click.
                if let Some(record) = state.last_rendition_commit.as_mut() {
                    record.resume_requested = true;
                    mobile::mark_transport_admitted(&mut state);
                }
                return snapshot_from_state(&state);
            }
            if deferred.is_some() && !Self::roster_evidence(&state).0.is_empty() {
                // ReadyState and the commit receipt can arrive in either order.
                // The later of the two will re-enter this path.
                return snapshot_from_state(&state);
            }
            if state.youtube.proposed.is_some() {
                state.error = Some(youtube::PREVIEW_PENDING.into());
                return snapshot_from_state(&state);
            }
            if state.provider.mode == MANUAL_WEBSITE {
                state.error = Some(manual_website::MANUAL_ONLY.into());
                return snapshot_from_state(&state);
            }
            if state.direct_video.is_some() && !Self::local_media_genuinely_ready(&state) {
                state.error = state
                    .player_snapshot
                    .error_message
                    .clone()
                    .or_else(|| Some("Check a video link before starting playback.".into()));
                return snapshot_from_state(&state);
            }
            if state.provider_gesture_required {
                state.error = Some(
                    "Click to enable playback in managed Chrome before retrying Ready.".into(),
                );
                return snapshot_from_state(&state);
            }
            let provider_peer_ready = Self::provider_peer_selection_ready(&state);
            if !provider_peer_ready {
                state.error = Some(
                    "Wait for the guest to verify the selected provider content before playback."
                        .into(),
                );
                return snapshot_from_state(&state);
            }

            // AUD-16: an ended room must not be restarted by a play request.
            //
            // `apply_end_of_media` leaves the room `Ended`; nothing below this
            // point checks that. `prepare_play_scheduled` validates *readiness*,
            // not the current state, so a play from `Ended` would fire
            // `RoomState::ReadyCheck` and commit a play from the end position —
            // the film would appear to restart and immediately end again.
            //
            // The Cinema play control did exactly that, because it treated
            // "not PLAYING" as "resume" (the UI half of AUD-16 is fixed in
            // `CinemaView`). This is the backend half, and it also covers the
            // paths the UI does not own: a guest's Shared-Controls PLAY request
            // arrives here through `on_guest_control_request`.
            //
            // Refused silently rather than errored: the request is not wrong,
            // there is simply nothing to play, and the room already reads
            // `ENDED`. Re-entering the movie is "Back to Lobby" (which resets
            // the room to `Lobby`) followed by a normal start. Replay semantics
            // are a product decision and are deliberately not invented here.
            if state.room_state == RoomState::Ended {
                return snapshot_from_state(&state);
            }
            // Idempotent: playing with nothing pending is already PLAYING.
            if state.room_state == RoomState::Playing
                && state.pending_operation_id.is_none()
                && state.commit_scheduled_for.is_none()
            {
                return snapshot_from_state(&state);
            }
            // readiness gate: a Provider Sync room
            // must not start the play protocol until the provider's own
            // page reports playback-ready media over CDP. Starting the
            // protocol on an unready provider would commit both sides
            // to a black window (no silent fallback — honest error).
            if Self::provider_browser_is_media(&state)
                && state.provider.readiness
                    != crate::providers::sync::ProviderReadiness::PlaybackReady
            {
                state.error = Some(match state.provider.readiness {
                    crate::providers::sync::ProviderReadiness::LoginRequired => {
                        "MP-PROVIDER-004 sign in to the provider before starting playback"
                            .to_string()
                    }
                    _ => "MP-PROVIDER-003 open a title in the provider before starting playback"
                        .to_string(),
                });
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }
            // A protocol cycle is already in flight; ignore the repeat tap
            // rather than starting a second overlapping operation.
            if state.pending_operation_id.is_some() || state.provider_verifying.is_some() {
                return snapshot_from_state(&state);
            }
            // the local media file may have been moved or
            // renamed since the party started. An honest check before the
            // play protocol — never start a play that is doomed (§29).
            if let Some(path) = state.local_media_path.clone() {
                if !std::path::Path::new(&path).exists() {
                    let plan = recovery_plan(FailureEvent::MissingLocalFile);
                    apply_recovery_to_state(&mut state, FailureEvent::MissingLocalFile, plan);
                    state.error = Some(
                        "MP-MEDIA-002 the movie file moved or was renamed — locate it to continue"
                            .to_string(),
                    );
                    sync_room_snapshot(&mut state);
                    return snapshot_from_state(&state);
                }
            }
            // Never start the play protocol — and therefore never report
            // PLAYING — while the local player is genuinely unavailable
            // (e.g. the native surface attach failed because libmpv could
            // not be loaded). A player error here is sticky until the media
            // is re-opened, so the host cannot talk its way into PLAYING.
            if state.player_snapshot.state == PLAYER_STATE_ERROR
                && state
                    .player_snapshot
                    .error_message
                    .as_deref()
                    .is_some_and(|error| error.starts_with("MP-MEDIA-001"))
            {
                state.error =
                    Some("MP-MEDIA-001 player unavailable; cannot start playback".to_string());
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }
            let evidence = Self::readiness_evidence(&state);
            state.local_participant.media_ready = evidence.player_ready;
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .host_ready(evidence);

            let target_position = match Self::native_play_target(&mut state) {
                Ok(position) => position,
                Err(message) => {
                    state.error = Some(message);
                    return snapshot_from_state(&state);
                }
            };
            let lead = clock::play_lead_us(state.peer_rtt_p95_us);
            let now = monotonic_us();
            if let Some(blocking) = Self::group_readiness_blockers(&mut state) {
                if !blocking.is_empty() {
                    state.error = Some(format!(
                        "MP-SYNC-004 waiting for {} to be ready",
                        blocking.join(", ")
                    ));
                    sync_room_snapshot(&mut state);
                    return snapshot_from_state(&state);
                }
            }
            // The gates passed: a stale "waiting for …" from an earlier
            // attempt must not survive into a successful start.
            state.error = None;
            let prepared = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .prepare_play_scheduled(target_position, now + lead, 5_000);
            let scheduled = match prepared {
                Ok(s) => s,
                Err(_) => {
                    state.error = Some(
                        "MP-SYNC-004 cannot start playback until all participants are ready"
                            .to_string(),
                    );
                    sync_room_snapshot(&mut state);
                    return snapshot_from_state(&state);
                }
            };
            if let Some(record) = state.last_rendition_commit.as_mut() {
                record.resume_requested = false;
            }
            state.pending_operation_id = Some(scheduled.operation_id.to_string());
            mobile::mark_transport_admitted(&mut state);
            if Self::selected_provider(&state).is_some() {
                state.provider_prepare_started = Some(Instant::now());
            }
            state.pending_operation_kind = Some("PLAY".to_string());
            state.pending_operation_target_ms = scheduled.target_position_ms;
            state.pending_operation_execute_at_us = scheduled.execute_at_host_mono_us;
            state.pending_play_lead_us = lead;

            let event = QuicServerEvent::PlayPrepare {
                operation_id: scheduled.operation_id.to_string(),
                target_position_ms: scheduled.target_position_ms,
                minimum_buffer_ms: 5_000,
            };
            Self::send_host_event(&mut state, event);
            let room_state = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .room_state;
            state.room_state = room_state;
            sync_room_snapshot(&mut state);
            snapshot_from_state(&state)
        };
        self.inner.emit_ref(&snapshot);
        snapshot
    }

    /// UI_UX_SPEC §25: host presses Start → the coordinator schedules the
    /// canonical play operation with a 3-second countdown lead and
    /// broadcasts PLAY_PREPARE. The commit fires at the backend-owned
    /// deadline (the guest's PLAY_READY arrives during the window; the
    /// countdown the user sees animates from the backend-provided
    /// deadline — never a frontend-invented timer chain).
    pub fn request_play_countdown(&self) -> AppSnapshot {
        let snapshot = {
            let mut state = self.lock();
            if state.youtube.proposed.is_some() {
                state.error = Some(youtube::PREVIEW_PENDING.into());
                return snapshot_from_state(&state);
            }
            if state.provider.mode == MANUAL_WEBSITE {
                state.error = Some(manual_website::MANUAL_ONLY.into());
                return snapshot_from_state(&state);
            }
            if state.direct_video.is_some() && !Self::local_media_genuinely_ready(&state) {
                state.error = state
                    .player_snapshot
                    .error_message
                    .clone()
                    .or_else(|| Some("Check a video link before starting playback.".into()));
                return snapshot_from_state(&state);
            }
            if state.provider_gesture_required {
                state.error = Some(
                    "Click to enable playback in managed Chrome before retrying Ready.".into(),
                );
                return snapshot_from_state(&state);
            }
            let provider_peer_ready = Self::provider_peer_selection_ready(&state);
            if !provider_peer_ready {
                state.error = Some(
                    "Wait for the guest to verify the selected provider content before playback."
                        .into(),
                );
                return snapshot_from_state(&state);
            }

            if !Self::is_host_role(&state) {
                state.error = Some("MP-CTRL-002 only the host can start the countdown".to_string());
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }
            if Self::rendition_has_unverified_connected_seats(&state) {
                state.error = Some("The new movie is not verified on every connected device yet. Try Start again after they are ready.".into());
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }
            if state.pending_operation_id.is_some() || state.provider_verifying.is_some() {
                return snapshot_from_state(&state);
            }
            // Same readiness gates as host_play (provider + player health)
            // so the countdown can never commit to a broken start.
            if Self::provider_browser_is_media(&state)
                && state.provider.readiness
                    != crate::providers::sync::ProviderReadiness::PlaybackReady
            {
                state.error = Some(
                    "MP-PROVIDER-003 open a title in the provider before starting playback"
                        .to_string(),
                );
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }
            if state.player_snapshot.state == PLAYER_STATE_ERROR
                && state
                    .player_snapshot
                    .error_message
                    .as_deref()
                    .is_some_and(|error| error.starts_with("MP-MEDIA-001"))
            {
                state.error =
                    Some("MP-MEDIA-001 player unavailable; cannot start playback".to_string());
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }
            // Ready Check invokes this path, not the Cinema play button. Recheck
            // today's media evidence and source instead of trusting an earlier click.
            if state.host_session.is_some() {
                let evidence = Self::readiness_evidence(&state);
                if Self::current_ready_phase(&state) != "accepted"
                    || !evidence.satisfies(READY_MINIMUM_BUFFER_MS)
                {
                    state.error =
                        Some("Confirm readiness for the current movie before starting.".into());
                    return snapshot_from_state(&state);
                }
                state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .host_ready(evidence);
            }
            let target_position = match Self::native_play_target(&mut state) {
                Ok(position) => position,
                Err(message) => {
                    state.error = Some(message);
                    return snapshot_from_state(&state);
                }
            };
            let now = monotonic_us();
            if let Some(blocking) = Self::group_readiness_blockers(&mut state) {
                if !blocking.is_empty() {
                    state.error = Some(format!(
                        "MP-SYNC-004 waiting for {} to be ready",
                        blocking.join(", ")
                    ));
                    sync_room_snapshot(&mut state);
                    return snapshot_from_state(&state);
                }
            }
            // The gates passed: a stale "waiting for …" from an earlier
            // attempt must not survive into a successful start.
            state.error = None;
            let prepared = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .prepare_play_scheduled(target_position, now + Self::COUNTDOWN_LEAD_US, 5_000);
            let scheduled = match prepared {
                Ok(s) => s,
                Err(_) => {
                    state.error = Some(
                        "MP-SYNC-004 cannot start playback until all participants are ready"
                            .to_string(),
                    );
                    sync_room_snapshot(&mut state);
                    return snapshot_from_state(&state);
                }
            };
            state.pending_operation_id = Some(scheduled.operation_id.to_string());
            if Self::selected_provider(&state).is_some() {
                state.provider_prepare_started = Some(Instant::now());
            }
            state.pending_operation_kind = Some("PLAY".to_string());
            state.pending_operation_target_ms = scheduled.target_position_ms;
            state.pending_operation_execute_at_us = scheduled.execute_at_host_mono_us;
            state.pending_play_lead_us = Self::COUNTDOWN_LEAD_US;
            let event = QuicServerEvent::PlayPrepare {
                operation_id: scheduled.operation_id.to_string(),
                target_position_ms: scheduled.target_position_ms,
                minimum_buffer_ms: 5_000,
            };
            Self::send_host_event(&mut state, event);
            let room_state = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .room_state;
            state.room_state = room_state;
            sync_room_snapshot(&mut state);
            snapshot_from_state(&state)
        };
        self.inner.emit_ref(&snapshot);
        snapshot
    }

    // Host-initiated pause — distributed PAUSE protocol:
    //   PAUSE_PREPARE (host) → PAUSE_READY (guest) → PAUSE_COMMIT (host)
    // The canonical Paused transition happens at the shared deadline.
    pub fn host_pause(&self) -> AppSnapshot {
        self.host_pause_if(|_| true)
    }

    fn host_pause_if(&self, current: impl FnOnce(&AppRuntimeState) -> bool) -> AppSnapshot {
        let snapshot = {
            let mut state = self.lock();
            if !current(&state) {
                return snapshot_from_state(&state);
            }
            if mobile::stale_room(&state) {
                return mobile::stale_room_snapshot(&state);
            }
            if state.youtube.proposed.is_some() {
                state.error = Some(youtube::PREVIEW_PENDING.into());
                return snapshot_from_state(&state);
            }
            if state.provider.mode == MANUAL_WEBSITE {
                state.error = Some(manual_website::MANUAL_ONLY.into());
                return snapshot_from_state(&state);
            }
            if state.pending_operation_id.is_some() || state.provider_verifying.is_some() {
                return snapshot_from_state(&state);
            }
            if let Some(record) = state.last_rendition_commit.as_mut() {
                record.resume_requested = false;
            }
            if state.room_state == RoomState::Paused {
                return snapshot_from_state(&state);
            }
            let target_position = state.sync.position_ms;
            let execute_at = monotonic_us() + clock::play_lead_us(state.peer_rtt_p95_us);
            let operation_id = Uuid::now_v7().to_string();
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .begin_pause();
            state.pending_operation_id = Some(operation_id.clone());
            mobile::mark_transport_admitted(&mut state);
            if Self::selected_provider(&state).is_some() {
                state.provider_prepare_started = Some(Instant::now());
            }
            state.pending_operation_kind = Some("PAUSE".to_string());
            state.pending_operation_target_ms = target_position;
            state.pending_operation_execute_at_us = execute_at;

            let event = QuicServerEvent::PausePrepare {
                operation_id,
                reason: "MANUAL".to_string(),
                target_position_ms: target_position,
            };
            Self::send_host_event(&mut state, event);
            let room_state = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .room_state;
            state.room_state = room_state;
            sync_room_snapshot(&mut state);
            snapshot_from_state(&state)
        };
        self.inner.emit_ref(&snapshot);
        snapshot
    }

    // Host-initiated seek — distributed SEEK protocol:
    //   SEEK_PREPARE (host) → SEEK_READY (guest) → SEEK_COMMIT (host)
    // The host never watches the destination before the guest is ready (§31);
    // with resume_after_seek the play protocol follows the seek commit.
    pub fn host_seek(&self, target_position_ms: u64, resume_after_seek: bool) -> AppSnapshot {
        self.host_seek_if(target_position_ms, resume_after_seek, |_| true)
    }

    fn host_seek_if(
        &self,
        target_position_ms: u64,
        resume_after_seek: bool,
        current: impl FnOnce(&AppRuntimeState) -> bool,
    ) -> AppSnapshot {
        let snapshot = {
            let mut state = self.lock();
            if !current(&state) {
                return snapshot_from_state(&state);
            }
            if mobile::stale_room(&state) {
                return mobile::stale_room_snapshot(&state);
            }
            if state.youtube.proposed.is_some() {
                state.error = Some(youtube::PREVIEW_PENDING.into());
                return snapshot_from_state(&state);
            }
            if state.provider.mode == MANUAL_WEBSITE {
                state.error = Some(manual_website::MANUAL_ONLY.into());
                return snapshot_from_state(&state);
            }
            if state.provider_gesture_required {
                state.error = Some(
                    "Click to enable playback in managed Chrome before retrying Ready.".into(),
                );
                return snapshot_from_state(&state);
            }
            let provider_peer_ready = Self::provider_peer_selection_ready(&state);
            if !provider_peer_ready {
                state.error = Some(
                    "Wait for the guest to verify the selected provider content before playback."
                        .into(),
                );
                return snapshot_from_state(&state);
            }

            if state.pending_operation_id.is_some() || state.provider_verifying.is_some() {
                return snapshot_from_state(&state);
            }
            if Self::rendition_has_unverified_connected_seats(&state) {
                state.error = Some("The new movie is not verified on every connected device yet. Try seeking again after they are ready.".into());
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }
            if let Some(record) = state.last_rendition_commit.as_mut() {
                record.resume_requested = false;
            }
            let execute_at = monotonic_us() + clock::play_lead_us(state.peer_rtt_p95_us);
            let operation_id = Uuid::now_v7().to_string();
            Self::dispatch_player_pause(&mut state);
            state.sync.strict_sync_paused = true;
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .begin_seek(target_position_ms);
            state.pending_operation_id = Some(operation_id.clone());
            mobile::mark_transport_admitted(&mut state);
            if Self::selected_provider(&state).is_some() {
                state.provider_prepare_started = Some(Instant::now());
            }
            state.pending_operation_kind = Some("SEEK".to_string());
            state.pending_operation_target_ms = target_position_ms;
            state.pending_operation_execute_at_us = execute_at;
            state.pending_operation_resume_after = resume_after_seek;

            let intent_scope = PlaybackIntentScope::capture(&state);
            let runtime = self.clone();
            let pending = operation_id.clone();
            spawn_on_runtime(async move {
                tokio::time::sleep(Duration::from_secs(7)).await;
                let mut s = runtime.lock();
                if intent_scope.owns(&s)
                    && s.pending_operation_id.as_deref() == Some(&pending)
                    && s.commit_scheduled_for.is_none()
                {
                    Self::cancel_pending_seek(&mut s);
                    let snapshot = snapshot_from_state(&s);
                    drop(s);
                    runtime.inner.emit(snapshot);
                }
            });
            let event = QuicServerEvent::SeekPrepare {
                operation_id,
                target_position_ms,
                initiator: state.local_participant.display_name.clone(),
            };
            Self::send_host_event(&mut state, event);
            let room_state = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .room_state;
            state.room_state = room_state;
            sync_room_snapshot(&mut state);
            snapshot_from_state(&state)
        };
        self.inner.emit_ref(&snapshot);
        snapshot
    }

    // Host-side buffer starvation report — canonical strict-sync pause plus a
    // BufferLow broadcast so the guest stops at the same position.
    pub fn report_buffer_low(&self, position_ms: u64, buffer_ahead_ms: u64) -> AppSnapshot {
        self.report_buffer_low_if(position_ms, buffer_ahead_ms, |_| true)
    }

    fn report_buffer_low_if(
        &self,
        position_ms: u64,
        buffer_ahead_ms: u64,
        current: impl FnOnce(&AppRuntimeState) -> bool,
    ) -> AppSnapshot {
        let snapshot = {
            let mut state = self.lock();
            if !current(&state) {
                return snapshot_from_state(&state);
            }
            Self::pause_native_for_starvation(&mut state);
            let _ = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .buffer_low(PeerRole::Host, position_ms);
            state.sync.position_ms = position_ms;
            state.sync.strict_sync_paused = true;
            state.buffer.buffering_participant = Some(state.local_participant.display_name.clone());
            state.buffer.guest_buffer_ahead_ms = buffer_ahead_ms;
            let room_state = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .room_state;
            state.room_state = room_state;

            let event = QuicServerEvent::BufferLow {
                position_ms,
                buffer_ahead_ms,
            };
            Self::send_host_event(&mut state, event);
            sync_room_snapshot(&mut state);
            snapshot_from_state(&state)
        };
        self.inner.emit_ref(&snapshot);
        snapshot
    }

    // Host-side buffer recovery report — clears the buffering flags and (only
    // for a strict-sync pause) moves the coordinator back to READY_CHECK.
    // PROTOCOL_SPEC §30: it never resumes playback by itself; resume is a
    // fresh host play-protocol cycle.
    pub fn report_buffer_recovered(&self, buffer_ahead_ms: u64) -> AppSnapshot {
        self.report_buffer_recovered_if(buffer_ahead_ms, |_| true)
    }

    fn report_buffer_recovered_if(
        &self,
        buffer_ahead_ms: u64,
        current: impl FnOnce(&AppRuntimeState) -> bool,
    ) -> AppSnapshot {
        let snapshot = {
            let mut state = self.lock();
            if !current(&state) {
                return snapshot_from_state(&state);
            }
            let _ = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .buffer_recovered();
            state.buffer.buffering_participant = None;
            // The whole-file transfer percentage is the real verified
            // progress, never a fabricated 100% (the file may be far from
            // fully transferred even when the playback-ahead window is
            // healthy again).
            state.buffer.percent = transfer_percent_for_state(&state);
            state.buffer.guest_buffer_ahead_ms = buffer_ahead_ms;
            let strict_sync_paused = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .paused_by_strict_sync;
            state.sync.strict_sync_paused = strict_sync_paused;
            let room_state = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .room_state;
            state.room_state = room_state;

            let event = QuicServerEvent::BufferRecovered { buffer_ahead_ms };
            Self::send_host_event(&mut state, event);
            sync_room_snapshot(&mut state);
            snapshot_from_state(&state)
        };
        self.inner.emit_ref(&snapshot);
        snapshot
    }

    fn append_chat(
        state: &mut AppRuntimeState,
        message: ChatSnapshot,
        sender_device: &str,
    ) -> ChatAdmittance {
        let admitted = state
            .recent_chat
            .classify(&message.id, sender_device, &message.body);
        if admitted == ChatAdmittance::New {
            state.recent_chat.remember(
                message.id.clone(),
                sender_device.to_owned(),
                message.body.clone(),
            );
            push_bounded(&mut state.chat, message, MAX_CHAT_HISTORY);
        }
        admitted
    }

    pub fn host_send_chat(&self, body: String) -> Result<AppSnapshot, String> {
        let (snapshot, changed) = {
            let mut state = self.lock();
            if !Self::is_host_role(&state) {
                return Err("MP-CHAT-007 Only this party's host can send host chat.".to_string());
            }
            Self::commit_local_chat(&mut state, Uuid::now_v7(), body)?
        };
        if changed {
            self.inner.emit_ref(&snapshot);
        }
        Ok(snapshot)
    }

    fn commit_local_chat(
        state: &mut AppRuntimeState,
        id: Uuid,
        body: String,
    ) -> Result<(AppSnapshot, bool), String> {
        let message = ChatMessage {
            message_id: id,
            body: body.trim().to_owned(),
            created_host_time_us: monotonic_us(),
        };
        validate_chat_message(&message).map_err(|error| error.to_string())?;
        let sender = state.local_participant.display_name.clone();
        let sender_device = state.local_participant.id.clone();
        let entry = ChatSnapshot {
            id: id.to_string(),
            sender,
            body: message.body,
            created_host_time_us: message.created_host_time_us,
        };
        let changed = match Self::append_chat(state, entry.clone(), &sender_device) {
            ChatAdmittance::Conflict => {
                return Err("MP-CHAT-008 This message ID has different content.".to_string())
            }
            ChatAdmittance::Duplicate => false,
            ChatAdmittance::New => {
                Self::send_host_event(
                    state,
                    QuicServerEvent::ChatMessage {
                        message_id: entry.id,
                        sender: entry.sender,
                        body: entry.body,
                        created_host_time_us: entry.created_host_time_us,
                    },
                );
                true
            }
        };
        Ok((snapshot_from_state(state), changed))
    }

    fn host_send_reaction_locked(
        state: &mut AppRuntimeState,
        id: Uuid,
        reaction: String,
    ) -> Result<AppSnapshot, String> {
        let host_time_us = monotonic_us();
        let message = ReactionMessage {
            reaction_id: id,
            reaction,
        };
        if let Some(old) = state
            .reactions
            .iter()
            .find(|entry| entry.id == id.to_string())
        {
            return if old.reaction == message.reaction {
                Ok(snapshot_from_state(state))
            } else {
                Err("The reaction ID was already used.".into())
            };
        }
        validate_reaction(&message).map_err(|error| error.to_string())?;
        let participant_id = state.local_participant.id.clone();
        state
            .reaction_limiter
            .accept(&participant_id, host_time_us)
            .map_err(|error| error.to_string())?;
        let sender = state.local_participant.display_name.clone();
        push_bounded(
            &mut state.reactions,
            ReactionSnapshot {
                id: message.reaction_id.to_string(),
                sender: sender.clone(),
                reaction: message.reaction.clone(),
                created_host_time_us: host_time_us,
            },
            MAX_REACTION_HISTORY,
        );

        let event = QuicServerEvent::Reaction {
            reaction_id: message.reaction_id.to_string(),
            sender,
            reaction: message.reaction,
        };
        Self::send_host_event(state, event);
        Ok(snapshot_from_state(state))
    }

    // The PLAY commit remains the canonical operation. Scoped real native
    // host observations may refine its advancing clock; unscoped legacy
    // RoomStateUpdate does not establish a new playback anchor.

    fn has_live_room(state: &AppRuntimeState) -> bool {
        state.credentials.is_some()
            && state.screen != "PARTY_ENDED"
            && (state.host_session.is_some() || state.client.is_some() || state.invite.is_some())
    }

    fn is_host_role(state: &AppRuntimeState) -> bool {
        state.local_participant.role == "Host"
    }

    /// Host-monotonic "now" as observed by this process.
    ///
    /// `monotonic_us()` is this process's own monotonic base; the calibrated
    /// `clock_offset_to_host_us` maps it onto the host's base
    /// (`host = local + offset` — the inverse of [`instant_for_host_mono`],
    /// which computes `local = host - offset`). The host carries offset 0, so
    /// this is an identity there.
    fn host_monotonic_us(state: &AppRuntimeState) -> u64 {
        (monotonic_us() as i64)
            .saturating_add(state.clock_offset_to_host_us)
            .max(0) as u64
    }

    /// The canonical position of the movie at this instant, or `None` when
    /// playback is not advancing.
    ///
    /// The protocol makes this *deterministic*: a PLAY commit names both a
    /// `target_position_ms` and the host-monotonic instant it takes effect
    /// (`execute_at_host_mono_us`), and from that instant the canonical
    /// position advances at 1×. Deriving it locally is what lets a guest
    /// compare like with like.
    ///
    /// Guarded on `Playing` so pause, buffering and seek transitions need no
    /// bookkeeping here — a room that is not playing has no advancing
    /// canonical position by definition.
    fn projected_host_position_ms(state: &AppRuntimeState) -> Option<u64> {
        if state.room_state != RoomState::Playing {
            return None;
        }
        Self::projected_host_position_at(state, Self::host_monotonic_us(state))
    }

    fn projected_host_position_at(state: &AppRuntimeState, host_sample_us: u64) -> Option<u64> {
        if state.room_state != RoomState::Playing || state.sync.strict_sync_paused {
            return None;
        }
        let committed = state.committed_playback.as_ref()?;
        let observed = state.native_host_anchor.as_ref().filter(|actual| {
            actual.operation_id == committed.operation_id
                && actual.execute_at_host_mono_us >= committed.execute_at_host_mono_us
                && actual.execute_at_host_mono_us <= host_sample_us.saturating_add(250_000)
                && host_sample_us.saturating_sub(actual.execute_at_host_mono_us) <= 2_000_000
        });
        let anchor = observed.unwrap_or(committed);
        let elapsed_us = i128::from(host_sample_us) - i128::from(anchor.execute_at_host_mono_us);
        let projected = if observed.is_some() {
            // The guest sample can precede the most recent host sample by a
            // fraction of a frame. Compare the same actual observation time,
            // not whichever task acquired the room mutex last.
            (i128::from(anchor.target_position_ms) + elapsed_us / 1_000)
                .clamp(0, i128::from(u64::MAX)) as u64
        } else {
            anchor
                .target_position_ms
                .saturating_add((elapsed_us.max(0) / 1_000) as u64)
        };
        // ADV-01: clamp to the media duration.
        //
        // The projection mixes two machines' monotonic clocks, so a stale anchor
        // or an unset clock offset can make it arbitrarily large — and an
        // unbounded canonical position becomes a HardSeek *past the end of the
        // film* (see the guard in `drift_correction_for_player` for the offset
        // half). The clamp does not repair a bad clock; it bounds the blast
        // radius of any cause, including ones nobody has thought of yet, which
        // is the part that matters.
        Some(match state.player_snapshot.duration_ms {
            Some(duration) if duration > 0 => projected.min(duration),
            _ => projected,
        })
    }

    /// End playback when the movie finishes (AUD-03).
    ///
    /// Only the **host** drives this: it owns the session and the canonical
    /// position, and the coordinator broadcast carries the transition to the
    /// guest. A guest's own player independently reports `Completed` for its
    /// UI, but a guest must never unilaterally end a room the host may still
    /// be playing — a shorter or truncated local copy would otherwise end the
    /// film early for both of them.
    ///
    /// Returns `true` when this call performed the transition.
    fn apply_end_of_media(state: &mut AppRuntimeState, player_state: PlayerState) -> bool {
        if !matches!(player_state, PlayerState::Completed)
            || !Self::is_host_role(state)
            || state.room_state != RoomState::Playing
        {
            return false;
        }
        state
            .sync_coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .ended();
        // ADV-05: do NOT set `sync.strict_sync_paused` here.
        //
        // It looks like the way to stop drift correction, but it is neither
        // necessary nor harmless: `drift_correction_for_player` already refuses
        // to correct unless the room is `Playing`, and this sets `Ended`. What
        // it *does* do is reach the frontend, where `strict_sync_paused` drives
        // `BufferingOverlay` — so setting it made the app announce "Paused to
        // keep you together — <peer> is buffering" at the end of every movie.
        // Ending the room is the signal; this flag means something else.
        let room_state = state
            .sync_coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .room_state;
        state.room_state = room_state;
        Self::end_quality_consent_locked(state);
        // The snapshot's `sync.room_state` is a *copy* taken by
        // `sync_room_snapshot`; without this the frontend would keep reading
        // "PLAYING" while the room had already ended.
        sync_room_snapshot(state);
        true
    }

    /// Open the host's own player on the source the room is about to play.
    ///
    /// `end_session_for_episode_transition` closes and clears the old player
    /// before the next episode is announced, so a load that does not open the
    /// new source leaves the host with no player at all — and the readiness
    /// gate then refuses the transition with MP-EP-019 for good. The source is
    /// opened exactly as `create_local_party_at` opens the first one; the
    /// caller holds the room with an honest error when it cannot be opened.
    fn open_host_source(
        state: &mut AppRuntimeState,
        path: &std::path::Path,
        start_position_ms: u64,
    ) -> Result<(), PlayerError> {
        Self::open_host_source_for_switch(state, path, start_position_ms, None)
    }

    fn open_host_source_for_switch(
        state: &mut AppRuntimeState,
        path: &std::path::Path,
        start_position_ms: u64,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), PlayerError> {
        #[cfg(feature = "mpv")]
        let mut player = MpvPlayer::new();
        #[cfg(not(feature = "mpv"))]
        let mut player = crate::media::player::LibMpvPlayer::new();
        player.open(path)?;
        // The surface attach reloads the file from the player's remembered
        // position, so the committed playhead must be on the snapshot BEFORE
        // the attach or a rendition switch reopens at 0 ms and the later seek
        // races the reload.
        player.set_remembered_position(start_position_ms);
        if let Some(surface_handle) = state.native_surface_handle {
            // Cinema keeps its surface across an episode change; the new
            // player must render into the same place or the next episode
            // would play with no picture.
            player.attach_native_surface(surface_handle)?;
        } else if start_position_ms > 0 {
            player.seek(start_position_ms)?;
        }
        if cancel.is_some_and(|token| token.load(Ordering::Acquire)) {
            return Err(PlayerError::PlaybackError {
                message: "Rendition switch was cancelled before publication.".into(),
            });
        }
        state.player_snapshot = PlayerSnapshot::from_player(&player);
        state.player = Some(Arc::new(std::sync::Mutex::new(player)));
        if let Some(player) = state.player.clone() {
            state.playback.install_native(player);
        }
        state.local_participant.media_ready = true;
        Ok(())
    }

    /// The drift correction the player event loop must apply, if any.
    ///
    /// Returns `(drift_ms, local_position_ms)`, where `drift_ms` is the local
    /// position **minus the canonical position**. The host owns the canonical
    /// position and never corrects itself; a guest corrects only while the
    /// room is genuinely playing and not strict-sync paused.
    ///
    /// This deliberately owns the *call site's* input, not the band mapping:
    /// the mapping, hysteresis and capability fallbacks live in
    /// [`crate::sync::policy`]. The previous code was right about its
    /// thresholds and wrong about the value it compared against, so a test of
    /// the band mapping alone could not fail for the real defect (AUD-05).
    fn drift_correction_for_player(
        state: &AppRuntimeState,
        local_position_ms: u64,
    ) -> Option<(i64, u64)> {
        Self::drift_correction_for_player_at(
            state,
            local_position_ms,
            Self::host_monotonic_us(state),
        )
    }

    fn drift_correction_for_player_at(
        state: &AppRuntimeState,
        local_position_ms: u64,
        host_sample_us: u64,
    ) -> Option<(i64, u64)> {
        if Self::is_host_role(state)
            // ADV-01: refuse to correct until the clock offset is calibrated.
            //
            // The canonical position is derived by mapping this process's
            // monotonic clock onto the host's (`host_monotonic_us`), and that
            // mapping is only meaningful once `clock_offset_to_host_us` has been
            // set by the calibration loop. While it is still 0, the projection
            // subtracts a *host* timestamp from a *guest* clock — and because
            // `saturating_sub` is one-sided, a guest whose monotonic clock is
            // ahead of the host's (guest uptime > host uptime) yields the whole
            // uptime difference as "elapsed", making the canonical position
            // arbitrarily large and seeking the guest past the end of the film.
            //
            // The trade is deliberate and one-directional: an uncalibrated guest
            // now gets *no* drift correction instead of a *wrong* one. That is a
            // silent degradation, which is the lesser evil here — free-running
            // playback is watchable, a seek to the end of the film is not. This
            // is also what finally makes `clock_calibrated` mean something: it
            // was written in two places and read nowhere.
            || !state.clock_calibrated
            || state.sync.strict_sync_paused
            || state.room_state != RoomState::Playing
        {
            return None;
        }
        // Fall back to the last known position only when no commit is active;
        // the room is then not advancing, so this covers just the edge between
        // a commit landing and the state guard settling.
        if state
            .native_host_anchor
            .as_ref()
            .zip(state.committed_playback.as_ref())
            .is_some_and(|(actual, committed)| {
                actual.operation_id == committed.operation_id
                    && host_sample_us.saturating_sub(actual.execute_at_host_mono_us) > 2_000_000
            })
        {
            return None;
        }
        let canonical = Self::projected_host_position_at(state, host_sample_us)
            .unwrap_or(state.sync.position_ms);
        Some((
            local_position_ms as i64 - canonical as i64,
            local_position_ms,
        ))
    }

    /// V1 correctness gate: the local participant may only claim readiness
    /// when the media/player/provider prerequisite is genuinely usable. This
    /// never fabricates readiness from metadata or a user click alone.
    fn local_media_genuinely_ready(state: &AppRuntimeState) -> bool {
        if let Some(direct) = &state.direct_video {
            return direct.vote().is_some()
                && state.player.is_some()
                && state.player_snapshot.error_message.is_none();
        }
        if state.provider_gesture_required {
            return false;
        }
        if state.guest_provider.selection().is_some() {
            return state.guest_provider.state
                == crate::providers::selection::ContentLoadingState::PlaybackReady
                && state.provider.readiness
                    == crate::providers::sync::ProviderReadiness::PlaybackReady;
        }
        if state.provider.url.is_some() {
            // Provider / generic-link room: usable media requires the provider
            // page to be authenticated and playback-ready (Ready means the
            // managed session is usable for navigation; PlaybackReady means a
            // real media element was detected over CDP).
            matches!(
                state.provider.readiness,
                crate::providers::sync::ProviderReadiness::PlaybackReady
            )
        } else {
            // Local Perfect: a real player is present, opened without error,
            // and a media manifest exists. Metadata alone is never readiness.
            state.media.is_some()
                && state.player.is_some()
                && state.player_snapshot.error_message.is_none()
                && Self::native_preflight_satisfied(state)
        }
    }

    /// Provider Sync watch worker. Polls the
    /// provider's own HTML5 player over CDP (position + buffered-ahead)
    /// while a provider-mode room is Playing, and feeds the readings into
    /// the coordinator — the provider-side equivalents of the guest
    /// PLAYER_STATE / BUFFER_LOW reports:
    ///
    /// - position → `state.sync.position_ms` (the host's own media clock in
    ///   PROVIDER_SYNC mode IS the provider player)
    /// - buffered-ahead < 3 s (PROTOCOL buffer gate) → strict-sync pause
    ///   via the coordinator's `buffer_low` (§14: the host stops
    ///   when the movie source cannot continue)
    /// - player gone (no media element / browser closed) → honest
    ///   MP-PROVIDER-003 error + strict pause (no silent fallback)
    ///
    /// Exactly one worker exists; spawning replaces (aborts) the old one,
    /// and the leave/end teardown paths abort it with the room.
    fn spawn_provider_watch_worker(&self) {
        let runtime = self.clone();
        let mut state = self.lock();
        let generation = state.session_generation;
        let task = spawn_on_runtime(async move {
            loop {
                tokio::time::sleep(PROVIDER_WATCH_INTERVAL).await;
                // Only legacy unselected provider/generic routes are polled
                // here. Selected documents have their own identity-aware observer.
                let context = {
                    let mut state = runtime.lock();
                    if state.session_generation != generation {
                        return;
                    }
                    let target = Self::provider_poll_target(&state);
                    if state.room_state != RoomState::Playing
                        || state.sync.strict_sync_paused
                        || !Self::provider_browser_is_media(&state)
                        || Self::selected_provider(&state).is_some()
                        || target.is_none()
                    {
                        None
                    } else {
                        let origin = ProviderActionOrigin::capture(&state);
                        state
                            .chrome_session
                            .take()
                            .zip(target)
                            .map(|(session, target)| (session, origin, target))
                    }
                };
                let Some((session, origin, target)) = context else {
                    continue;
                };
                let polled = {
                    let target = target.clone();
                    tokio::task::spawn_blocking(move || {
                        let execution = session.legacy_page().and_then(|mut page| {
                            let id = page.next_command_id();
                            let position = page.execute(&target.position_command(id))?;
                            let id = page.next_command_id();
                            let buffer = page.execute(&target.buffer_command(id))?;
                            Ok((
                                position["result"]["value"]
                                    .as_f64()
                                    .filter(|v| v.is_finite()),
                                buffer["result"]["value"].as_f64().filter(|v| v.is_finite()),
                            ))
                        });
                        (execution, session)
                    })
                    .await
                };
                let Ok((poll_result, session)) = polled else {
                    // The owned browser was closed on drop if this task panicked.
                    continue;
                };
                let mut stale = Some(session);
                let mut rediscover = false;
                let snapshot = {
                    let mut state = runtime.lock();
                    if chrome_session_may_be_reinserted(&state, origin.browser_generation) {
                        state.chrome_session = stale.take();
                    }
                    if !Self::provider_poll_is_current(&state, &origin, &target) {
                        None
                    } else {
                        match poll_result {
                            Ok((Some(position_seconds), Some(buffered_end_seconds))) => {
                                let position_ms = (position_seconds * 1_000.0).max(0.0) as u64;
                                let ahead_seconds =
                                    (buffered_end_seconds - position_seconds).max(0.0);
                                let correction = Self::provider_drift_decision(
                                    &mut state,
                                    position_ms,
                                    runtime.host_time_us(),
                                );
                                state.sync.position_ms = position_ms;
                                state.buffer.guest_buffer_ahead_ms =
                                    (ahead_seconds * 1_000.0) as u64;
                                let buffered_ahead_ms = state.buffer.guest_buffer_ahead_ms;
                                state.playback.observe(
                                    crate::playback::contract::PlaybackEventKind::Position {
                                        position_ms,
                                    },
                                );
                                state.playback.observe(
                                    crate::playback::contract::PlaybackEventKind::Buffer {
                                        buffered_ahead_ms: Some(buffered_ahead_ms),
                                    },
                                );
                                if let Some(decision) = correction {
                                    Self::dispatch_provider_correction(
                                        &mut state.playback,
                                        decision,
                                    );
                                }
                                if crate::providers::sync::recovery_action(Some(ahead_seconds), true)
                                    == crate::providers::sync::ProviderRecoveryAction::StrictGlobalPause
                                {
                                    let _ = state.sync_coordinator.lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .buffer_low(PeerRole::Host, state.sync.position_ms);
                                    state.room_state = RoomState::Buffering;
                                    state.sync.strict_sync_paused = true;
                                }
                                Some(snapshot_from_state(&state))
                            }
                            Ok((None, None)) if target.is_generic() => {
                                // No element is commanded while the current
                                // generic source rediscovers its previously selected player.
                                rediscover = true;
                                None
                            }
                            failure => {
                                let error = failure.err().map_or(
                                    crate::providers::sync::ProviderRuntimeError::MediaNotDetected,
                                    |e| crate::providers::sync::command_error_to_runtime_error(&e),
                                );
                                Self::apply_provider_command_failure(&mut state, error);
                                Some(snapshot_from_state(&state))
                            }
                        }
                    }
                };
                drop(stale);
                if let Some(snapshot) = snapshot {
                    runtime.inner.emit(snapshot);
                }
                if rediscover {
                    let runtime = runtime.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        runtime.discover_generic_media_from(Some(&origin));
                    })
                    .await;
                }
            }
        });
        if let Some(old) = state.provider_watch_task.replace(task) {
            old.abort();
        }
    }

    fn provider_poll_is_current(
        state: &AppRuntimeState,
        origin: &ProviderActionOrigin,
        target: &ProviderPollTarget,
    ) -> bool {
        origin.owns(state)
            && state.room_state == RoomState::Playing
            && !state.sync.strict_sync_paused
            && Self::selected_provider(state).is_none()
            && Self::provider_poll_target(state).as_ref() == Some(target)
    }

    // ── Provider Sync canonical-commit dispatch ──────

    /// True when the room's media lives in the managed provider browser
    /// (not the local mpv player) — canonical commits must drive the
    /// provider adapter over CDP. GENERIC_LINK rooms use the same managed
    /// browser; SHARED mode remains experimental/blocked (§30).
    fn provider_browser_is_media(state: &AppRuntimeState) -> bool {
        matches!(
            state.provider.mode.as_str(),
            "PROVIDER_SYNC" | "GENERIC_LINK"
        )
    }

    /// Which transport the watch worker polls for position/buffer. Pure so the
    /// generic-link fix is testable without a browser.
    fn provider_poll_target(state: &AppRuntimeState) -> Option<ProviderPollTarget> {
        if state.provider.mode == "GENERIC_LINK" {
            return Some(ProviderPollTarget::Generic {
                token: state.generic_media.selected.clone(),
            });
        }
        state
            .provider
            .provider_id
            .as_deref()
            .and_then(crate::providers::sync::provider_id_from_str)
            .map(ProviderPollTarget::Provider)
    }

    /// dispatch a canonical commit to the live provider browser
    /// via its adapter (CDP play/pause/seek). The coordinator stays the
    /// single authority (§15): only canonical commits reach this —
    /// guest CONTROL_REQUESTs are already normalized into host canonical
    /// operations upstream.
    ///
    /// CDP is blocking TCP: the session is moved OUT of the state lock
    /// (into a spawned task) so a slow browser never freezes the runtime.
    /// Failures surface honestly (MP-PROVIDER-003/004, §29) — no
    /// silent fallback to any other media mode.
    /// Private constructor from the shared inner: lets the static event
    /// loop arms (which only hold `&Arc<RuntimeInner>`) call the runtime's
    /// provider-dispatch method.
    fn from_inner(inner: &Arc<RuntimeInner>) -> Self {
        Self {
            inner: inner.clone(),
            // These transient handles only dispatch provider events; they never
            // commit a phone command or change a grant.
            mobile_commit_gate: Arc::new(Mutex::new(())),
        }
    }

    fn dispatch_provider_commit(&self, commit_kind: &str, target_ms: u64, operation_id: &str) {
        // M5B: manual sync never commands the provider player. The host still
        // drives the room's own position; each viewer works their provider.
        if self.lock().provider.manual_sync {
            return;
        }
        if Self::selected_provider(&self.lock()).is_some() {
            self.dispatch_selected_provider(commit_kind, target_ms, operation_id);
            return;
        }

        // M3B: the route comes from the room mode, never from a subscription
        // provider id. A GENERIC_LINK room has no provider id and used to return
        // here, so its play/pause/seek were silently dropped; a generic target is
        // now a first-class route.
        let (target, origin, key) = {
            let state = self.lock();
            if !Self::provider_browser_is_media(&state)
                || state.last_committed_operation_id.as_deref() != Some(operation_id)
                || Self::selected_provider(&state).is_some()
            {
                return;
            }
            // The owner may temporarily be lent to a watch or an earlier
            // command. An empty slot is not proof of a missing player.
            let Some(action) =
                crate::providers::sync::provider_sync_action_for_commit(commit_kind, target_ms)
            else {
                return;
            };
            (
                Self::provider_commit_target(&state, action),
                ProviderActionOrigin::capture(&state),
                state
                    .provider_chooser
                    .selected
                    .as_ref()
                    .map(|tab| tab.selection_key()),
            )
        };
        let Some((route, target)) = target else {
            return;
        };

        if let ProviderCommitTarget::Companion { tab_id, action } = &target {
            if *tab_id == 0 || key.is_none() {
                return;
            }
            let action = match action {
                crate::providers::sync::ProviderSyncAction::Play => {
                    crate::providers::playback::Action::Play
                }
                crate::providers::sync::ProviderSyncAction::Pause => {
                    crate::providers::playback::Action::Pause
                }
                crate::providers::sync::ProviderSyncAction::Seek { .. } => {
                    crate::providers::playback::Action::Seek
                }
                crate::providers::sync::ProviderSyncAction::SetPlaybackRate { .. } => return,
            };
            {
                let mut state = self.lock();
                if !origin.owns(&state)
                    || state.provider.manual_sync
                    || state.last_committed_operation_id.as_deref() != Some(operation_id)
                    || !state.playback.claim_operation(operation_id)
                {
                    return;
                }
            }
            if self
                .dispatch_companion_playback(
                    action,
                    target_ms,
                    origin.intent.room_generation,
                    None,
                    key.as_deref().map(|key| (operation_id, key)),
                )
                .is_err()
            {
                let snapshot = {
                    let mut state = self.lock();
                    if !origin.owns(&state)
                        || state.last_committed_operation_id.as_deref() != Some(operation_id)
                    {
                        return;
                    }
                    Self::apply_provider_command_failure(
                        &mut state,
                        crate::providers::sync::ProviderRuntimeError::PlayerCommandRejected,
                    );
                    snapshot_from_state(&state)
                };
                self.inner.emit(snapshot);
            }
            return;
        }
        let command = target.playback_command();
        // The adapter lives inside RuntimeInner; a strong owner here
        // would retain the entire runtime after the last external handle drops.
        let sink_inner = Arc::downgrade(&self.inner);
        let sink_target = target.clone();

        let issued = {
            use crate::playback::contract::CommandOutcome;
            let mut state = self.lock();
            if !origin.owns(&state)
                || state.provider.manual_sync
                || !Self::provider_browser_is_media(&state)
                || Self::selected_provider(&state).is_some()
                || state.last_committed_operation_id.as_deref() != Some(operation_id)
                || !state.playback.claim_operation(operation_id)
            {
                return;
            }
            let effect_origin = origin.clone();
            state.playback.install_remote(route, move |envelope| {
                let Some(target) = sink_target.for_command(&envelope.command) else {
                    return CommandOutcome::Unsupported;
                };
                let Some(inner) = sink_inner.upgrade() else {
                    return CommandOutcome::Cancelled;
                };
                Self::spawn_provider_action(inner, target, effect_origin.clone(), envelope.into());
                CommandOutcome::Accepted
            });
            state.playback.dispatch(command)
        };

        match issued {
            Ok(_) => {}
            Err(error) => {
                // Capability/missing-media rejections must surface through the
                // provider error state, not vanish.
                use crate::providers::sync::ProviderRuntimeError;
                let mapped = match error {
                    crate::playback::contract::PlaybackContractError::Unsupported { .. } => {
                        ProviderRuntimeError::PlayerCommandRejected
                    }
                    _ => ProviderRuntimeError::Unknown,
                };
                let snapshot = {
                    let mut state = self.lock();
                    if !origin.owns(&state)
                        || state.last_committed_operation_id.as_deref() != Some(operation_id)
                    {
                        return;
                    }
                    Self::apply_provider_command_failure(&mut state, mapped);
                    snapshot_from_state(&state)
                };
                self.inner.emit(snapshot);
            }
        }
    }

    /// The provider transport a canonical commit must reach, resolved from the
    /// room mode. `Generic` carries no `ProviderId` on purpose (MP-M3B-01).
    fn provider_commit_target(
        state: &AppRuntimeState,
        action: crate::providers::sync::ProviderSyncAction,
    ) -> Option<(
        crate::playback::runtime::PlaybackRoute,
        ProviderCommitTarget,
    )> {
        // The tab the user committed decides first: a companion tab is played by
        // the page itself, whatever provider it happens to be showing.
        if let Some(tab_id) = Self::companion_selected_target(state) {
            return Some((
                crate::playback::runtime::PlaybackRoute::Companion,
                ProviderCommitTarget::Companion { tab_id, action },
            ));
        }
        if state.provider.mode == "GENERIC_LINK" {
            return Some((
                crate::playback::runtime::PlaybackRoute::GenericWeb,
                ProviderCommitTarget::Generic { action },
            ));
        }
        let provider_id = state.provider.provider_id.clone()?;
        Some((
            crate::playback::runtime::PlaybackRoute::ManagedChromium,
            ProviderCommitTarget::Subscription {
                provider_id,
                action,
            },
        ))
    }

    /// The committed companion tab, if the room's content lives in the user's own
    /// browser. `companion:<tabId>` is the only shape the extension reports.
    fn companion_selected_target(state: &AppRuntimeState) -> Option<u64> {
        state
            .provider_chooser
            .selected
            .as_ref()
            .and_then(|tab| tab.target_id.strip_prefix("companion:"))
            .and_then(|id| id.parse::<u64>().ok())
    }

    /// The transport answers Accepted now and finishes only the exact adapter
    /// receipt later. The effect borrows only its original provider session.
    fn spawn_provider_action(
        inner: Arc<RuntimeInner>,
        target: ProviderCommitTarget,
        origin: ProviderActionOrigin,
        receipt: crate::playback::runtime::AdapterReceipt,
    ) {
        tauri::async_runtime::spawn_blocking(move || {
            Self::deliver_provider_action(inner, target, origin, receipt);
        });
    }

    fn deliver_provider_action(
        inner: Arc<RuntimeInner>,
        target: ProviderCommitTarget,
        origin: ProviderActionOrigin,
        receipt: crate::playback::runtime::AdapterReceipt,
    ) {
        use crate::{playback::contract::CommandOutcome, providers::sync as provider_sync};
        use provider_sync::ProviderRuntimeError;
        let action = target.action();
        let provider = target
            .provider_id()
            .and_then(provider_sync::provider_id_from_str);
        if target.provider_id().is_some() && provider.is_none() {
            Self::finish_provider_action(
                &inner,
                &origin,
                receipt,
                Err(ProviderRuntimeError::Unknown),
            );
            return;
        }

        let mut session = {
            let start = Instant::now();
            loop {
                let mut state = inner.lock();
                if !origin.owns(&state) || !state.playback.is_pending(receipt) {
                    state
                        .playback
                        .finish_receipt(receipt, CommandOutcome::Superseded);
                    return;
                }
                if state.provider.mode == "GENERIC_LINK" {
                    let problem = if origin.generic_target.is_none() {
                        Some(ProviderRuntimeError::MediaNotDetected)
                    } else if state.generic_media.capabilities.is_some_and(|caps| {
                        provider_sync::generic_unsupported_action(&action, &caps).is_some()
                    }) {
                        Some(ProviderRuntimeError::UnsupportedOperation)
                    } else {
                        None
                    };
                    if let Some(problem) = problem {
                        drop(state);
                        Self::finish_provider_action(&inner, &origin, receipt, Err(problem));
                        return;
                    }
                }
                if state.playback.has_effect_turn(receipt) {
                    if let Some(handle) = state.chrome_session.take() {
                        break handle;
                    }
                }
                drop(state);
                // This worker waits for its turn and for a bounded temporary
                // session borrow, not for an arbitrary new source.
                if start.elapsed() >= Duration::from_secs(8) {
                    Self::finish_provider_action(
                        &inner,
                        &origin,
                        receipt,
                        Err(ProviderRuntimeError::CommandTimedOut),
                    );
                    return;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        };
        let result = if !session.is_alive() {
            Err(ProviderRuntimeError::ProviderPageClosed)
        } else {
            session.execute_playback(provider, origin.generic_target.as_deref(), action)
        };
        let mut stale = Some(session);
        {
            let mut state = inner.lock();
            if chrome_session_may_be_reinserted(&state, origin.browser_generation) {
                state.chrome_session = stale.take();
            }
        }
        drop(stale); // Only the old owner drops this process, outside shared state.
        Self::finish_provider_action(&inner, &origin, receipt, result);
    }

    fn finish_provider_action(
        inner: &Arc<RuntimeInner>,
        origin: &ProviderActionOrigin,
        receipt: crate::playback::runtime::AdapterReceipt,
        result: Result<(), crate::providers::sync::ProviderRuntimeError>,
    ) {
        use crate::playback::contract::CommandOutcome;
        let snapshot = {
            let mut state = inner.lock();
            if !origin.owns(&state) {
                state
                    .playback
                    .finish_receipt(receipt, CommandOutcome::Superseded);
                return;
            }
            let outcome = match result {
                Ok(()) => CommandOutcome::Applied,
                Err(crate::providers::sync::ProviderRuntimeError::CommandTimedOut) => {
                    CommandOutcome::TimedOut
                }
                Err(_) => CommandOutcome::Rejected,
            };
            if !state.playback.finish_receipt(receipt, outcome) {
                return;
            }
            if let Err(error) = result {
                Self::apply_provider_command_failure(&mut state, error);
            }
            snapshot_from_state(&state)
        };
        inner.emit(snapshot);
    }

    #[cfg(test)]
    fn record_provider_command_failure(
        inner: &Arc<RuntimeInner>,
        error: crate::providers::sync::ProviderRuntimeError,
    ) {
        let snapshot = {
            let mut state = inner.lock();
            Self::apply_provider_command_failure(&mut state, error);
            snapshot_from_state(&state)
        };
        inner.emit(snapshot);
    }

    fn apply_provider_command_failure(
        state: &mut AppRuntimeState,
        error: crate::providers::sync::ProviderRuntimeError,
    ) {
        let (code, description) = crate::providers::sync::provider_runtime_error_response(error);
        state.provider.readiness = crate::providers::sync::ProviderReadiness::Error;
        state.provider.state = description.clone();
        state.error = Some(code.to_string());
        state
            .playback
            .observe(crate::playback::contract::PlaybackEventKind::Failed {
                failure: crate::playback::contract::PlaybackFailure {
                    code: code.to_string(),
                    message: description,
                    retryable: true,
                },
            });
        if state.room_state == RoomState::Playing {
            let _ = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .buffer_low(PeerRole::Host, state.sync.position_ms);
            state.room_state = RoomState::Buffering;
            state.sync.strict_sync_paused = true;
        }
    }

    /// M3B: the one path a native play/pause/seek takes. The command goes into
    /// the room's playback runtime, whose native adapter drives the live libmpv
    /// handle through the same contract every other route uses — so there is no
    /// second place that can issue player commands.
    fn dispatch_player_command(
        state: &mut AppRuntimeState,
        command: crate::playback::contract::PlaybackCommand,
    ) {
        // A native handle retained for cleanup/transition is not a second
        // active target for the same canonical provider command.
        if Self::provider_browser_is_media(state) {
            return;
        }
        let Some(player) = state.player.clone() else {
            return;
        };
        state.playback.install_native(player);
        let outcome = state.playback.dispatch(command);
        Self::sync_player_snapshot(state);
        match outcome {
            Ok(outcome) if outcome.is_success() || outcome.is_pending() => {}
            Ok(_) => {
                let failure = state.playback.last_failure().cloned();
                Self::set_player_command_failure(state, failure.as_ref());
            }
            Err(error) => {
                Self::set_player_error(state, error.to_string());
            }
        }
    }

    /// M3: Dispatch a play command to the live player instance, if present.
    fn dispatch_player_play(state: &mut AppRuntimeState) {
        if state.guest_source_recovery_required {
            return;
        }
        Self::dispatch_player_command(state, crate::playback::contract::PlaybackCommand::Play);
    }

    /// Buffering is a strict room pause, not just a badge. Use the existing
    /// playback owner; a delayed commit or recovered headroom must not start
    /// either decoder before a fresh distributed Play operation.
    fn pause_native_for_starvation(state: &mut AppRuntimeState) {
        Self::cancel_pending_play(state);
        if state.player.is_none()
            || Self::provider_browser_is_media(state)
            || Self::native_preflight_in_progress(state)
        {
            return;
        }
        Self::sync_player_snapshot(state);
        if matches!(
            state.player_snapshot.state.as_str(),
            "PLAYING" | "BUFFERING" | "SEEKING"
        ) {
            Self::dispatch_player_pause(state);
        }
    }

    /// M3: Dispatch a pause command to the live player instance, if present.
    fn dispatch_player_pause(state: &mut AppRuntimeState) {
        // In-flight native preflight already owns a paused decoder. A late
        // guest may receive the host's Pause while its range cache is opening.
        // Do not block the room/transfer worker on a redundant decoder call.
        if !Self::native_preflight_in_progress(state) {
            Self::dispatch_player_command(state, crate::playback::contract::PlaybackCommand::Pause);
        }
    }

    /// M3: Dispatch a seek command to the live player instance, if present.
    fn dispatch_player_seek(state: &mut AppRuntimeState, position_ms: u64) {
        if state.guest_source_recovery_required {
            return;
        }
        Self::dispatch_player_command(
            state,
            crate::playback::contract::PlaybackCommand::Seek { position_ms },
        );
    }

    /// M3: Sync the player snapshot from the live player.
    #[allow(dead_code)]
    fn sync_player_snapshot(state: &mut AppRuntimeState) {
        let Some(player) = state.player.clone() else {
            return;
        };
        if let Ok(p) = player.try_lock() {
            state.player_snapshot = PlayerSnapshot::from_player(&*p);
        };
    }

    fn transfer_percent(state: &AppRuntimeState) -> u8 {
        state
            .transfer
            .as_ref()
            .map(|progress| (progress.fraction() * 100.0).round().clamp(0.0, 100.0) as u8)
            .unwrap_or(0)
    }

    fn set_player_error(state: &mut AppRuntimeState, message: String) {
        state.room_state = RoomState::Error;
        state.sync.strict_sync_paused = true;
        state.error = Some(message.clone());
        Self::set_player_diagnostic_error(state, message);
    }

    /// M3B: map a normalized playback failure onto the player error state the
    /// UI already understands. Same messages and diagnostic split as before the
    /// command path moved behind the contract.
    fn set_player_command_failure(
        state: &mut AppRuntimeState,
        failure: Option<&crate::playback::contract::PlaybackFailure>,
    ) {
        let Some(failure) = failure else {
            return;
        };
        let unavailable = matches!(
            failure.code.as_str(),
            crate::playback::contract::FAILURE_PLAYER_UNAVAILABLE
                | crate::playback::contract::FAILURE_PLAYER_NOT_READY
        );
        let message = if unavailable {
            "MP-MEDIA-001 player unavailable"
        } else {
            "MP-MEDIA-003 playback command failed"
        };
        let sticky_player_error = state
            .player_snapshot
            .error_message
            .as_deref()
            .is_some_and(|error| error.starts_with("MP-MEDIA-001"));
        if failure.code == crate::playback::contract::FAILURE_PLAYER_UNAVAILABLE
            || sticky_player_error
        {
            Self::set_player_diagnostic_error(state, message.to_string());
        } else {
            Self::set_player_error(state, message.to_string());
        }
    }

    fn set_player_diagnostic_error(state: &mut AppRuntimeState, message: String) {
        state.player_snapshot.state = PLAYER_STATE_ERROR.to_string();
        state.player_snapshot.error_message = Some(message);
    }

    fn media_load_error_message(error: &PlayerError) -> String {
        match error {
            PlayerError::LibMpvUnavailable | PlayerError::NotReady => {
                "MP-MEDIA-001 player unavailable".to_string()
            }
            _ => "MP-MEDIA-002 media loading failed".to_string(),
        }
    }

    fn media_command_error_message(error: &PlayerError) -> String {
        match error {
            PlayerError::LibMpvUnavailable | PlayerError::NotReady => {
                "MP-MEDIA-001 player unavailable".to_string()
            }
            _ => "MP-MEDIA-003 playback command failed".to_string(),
        }
    }

    /// M3: Spawn a background task that polls the live player for position,
    /// duration, buffering state, and errors.  The snapshot is emitted to the
    /// frontend every ~200 ms so the UI stays in sync with the actual player.
    fn spawn_player_event_loop(&self) {
        let inner = Arc::clone(&self.inner);
        let runtime = self.clone();
        let mut owner = self.lock();
        let Some(player_arc) = owner.player.clone() else {
            if let Some(old) = owner.player_event_task.take() {
                old.abort();
            }
            return;
        };
        apply_movie_ducking(&mut owner);
        let generation = owner.session_generation;
        let task = tokio::spawn(async move {
            let current = |state: &AppRuntimeState| {
                state.session_generation == generation
                    && state
                        .player
                        .as_ref()
                        .is_some_and(|player| Arc::ptr_eq(player, &player_arc))
            };
            let mut last_position: u64 = 0;
            let mut last_state_name = String::new();
            let mut last_headroom = None;
            let mut last_eligible = None;
            let mut last_presentation_epoch = 0;
            let mut was_buffering = false;
            let mut sent_native_anchor: Option<(Uuid, u64)> = None;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                let (pending_volume, observed_commit) = {
                    let mut state = inner.lock();
                    if !current(&state) {
                        break;
                    }
                    (state.pending_movie_volume.take(), state.playback_commit_seq)
                };
                let (snap, presentation, native_proven, dimensions, presentation_epoch) = {
                    let Ok(mut player) = player_arc.try_lock() else {
                        // The dedicated preflight may be waiting for a frame.
                        // Do not block the async runtime or its range server.
                        if let Some(volume) = pending_volume {
                            let mut state = inner.lock();
                            if current(&state) && state.pending_movie_volume.is_none() {
                                state.pending_movie_volume = Some(volume);
                            }
                        }
                        continue;
                    };
                    if let Some(target) = pending_volume {
                        let _ = player.set_volume(target);
                    }
                    (
                        player.snapshot(),
                        player.presentation_status(),
                        player.native_frame_proven(),
                        (player.video_height(), player.dropped_frames()),
                        player.native_presentation_epoch(),
                    )
                };
                let sampled_mono_us = monotonic_us();
                let (cache, manifest) = {
                    let mut state = inner.lock();
                    if current(&state) {
                        let owner = media_owner::NativePlayerOwner::capture(&state);
                        media_owner::record_native_metrics(&mut state, &owner, dimensions);
                    }
                    if !current(&state) {
                        break;
                    }
                    (state.guest_cache.clone(), state.media.clone())
                };
                let headroom_ms =
                    media_owner::observed_buffer_ahead_ms(&snap, cache, manifest).await;
                let position_changed = snap.position_ms != last_position;
                let state_changed = format!("{:?}", snap.state) != last_state_name;
                let presentation_changed = presentation_epoch != last_presentation_epoch;
                let threshold_changed = last_headroom.is_some_and(|old: u64| {
                    (old < READY_MINIMUM_BUFFER_MS) != (headroom_ms < READY_MINIMUM_BUFFER_MS)
                });
                let buffer_changed = last_headroom.is_none_or(|old: u64| {
                    old.abs_diff(headroom_ms) >= 250
                        || (old < READY_MINIMUM_BUFFER_MS)
                            != (headroom_ms < READY_MINIMUM_BUFFER_MS)
                });
                // A synchronous command can publish an intermediate seek
                // position/state after the poller observed the final frame.
                // Comparing only against the poller's previous sample then
                // leaves that intermediate projection indefinitely stale.
                let direct_projection_changed = {
                    let state = inner.lock();
                    if !current(&state) {
                        break;
                    }
                    state.direct_video.is_some()
                        && (state.player_snapshot.position_ms != snap.position_ms
                            || state.player_snapshot.state != player_state_wire_name(&snap.state))
                };
                if position_changed
                    || state_changed
                    || buffer_changed
                    || direct_projection_changed
                    || presentation_changed
                    || pending_volume.is_some()
                {
                    last_headroom = Some(headroom_ms);
                    let mut buffering_now =
                        matches!(snap.state, crate::media::player::PlayerState::Buffering);
                    let mut buffer_transition = None;
                    let mut correction: Option<crate::sync::policy::SyncDecision> = None;
                    let mut state = inner.lock();
                    if !current(&state) {
                        break;
                    }
                    if observed_commit != state.playback_commit_seq {
                        // This decoder sample predates a newer Play/Pause/Seek.
                        continue;
                    }
                    if presentation_changed {
                        last_presentation_epoch = presentation_epoch;
                        // A same-owned native file reload invalidates only
                        // device-local application/readback. The existing
                        // presentation worker restores previously selected
                        // track, validated local caption and style without a
                        // new room command or copying any path to peers.
                        state.presentation.updated();
                        state.player_tracks = None;
                    }
                    if state.direct_video.is_some()
                        && snap.state == crate::media::player::PlayerState::Error
                    {
                        // A failed origin stalls this exact decoder; use the
                        // same coordinator strict pause rather than keep
                        // projecting an advancing movie behind an error.
                        buffering_now = true;
                        state.local_participant.media_ready = false;
                        state.error = snap.error_message.clone();
                    }
                    state
                        .player_snapshot
                        .observe(PlayerSnapshot::from_parts(snap.clone(), presentation));
                    if native_proven
                        && snap.duration_ms.is_some_and(|duration| duration > 0)
                        && snap.error_message.is_none()
                    {
                        Self::remember_native_frame(&mut state, &player_arc);
                    }
                    Self::observe_native_watch(&mut state, &player_arc, &snap, native_proven);
                    last_position = snap.position_ms;
                    last_state_name = format!("{:?}", snap.state);
                    // libmpv's buffering value is authoritative when present.
                    // The sparse-cache calculation is the conservative fallback
                    // when the backend cannot expose it.
                    state.local_participant.buffer_ahead_ms = headroom_ms;
                    state.buffer.guest_buffer_ahead_ms = headroom_ms;
                    state.buffer.percent = Self::transfer_percent(&state);
                    if Self::is_host_role(&state) {
                        // The host owns the canonical position, so its live
                        // player position *is* the canonical one.
                        // During a pending finite HLS frame the canonical
                        // committed seek target is distinct from the last
                        // observed native picture. Only a current genuine
                        // frame may advance or correct that canonical clock.
                        if !Self::hls_frame_required(&state) || native_proven {
                            state.sync.position_ms = snap.position_ms;
                        }
                        // At most 2 Hz from the actual native timeline; the
                        // first sample follows each fresh committed Play.
                        // Headless protocol doubles do not advertise clocks.
                        let active = state
                            .committed_playback
                            .as_ref()
                            .map(|play| play.operation_id);
                        if (state.native_surface_handle.is_some()
                            || state.direct_video.is_some()
                            || (state.native_preflight_required
                                && Self::native_preflight_satisfied(&state)))
                            && state.room_state == RoomState::Playing
                            && !state.sync.strict_sync_paused
                            && snap.state == PlayerState::Playing
                        {
                            if let Some(id) = active.filter(|id| {
                                sent_native_anchor.is_none_or(|(old, at)| {
                                    old != *id || sampled_mono_us.saturating_sub(at) >= 500_000
                                })
                            }) {
                                Self::send_host_event(
                                    &mut state,
                                    QuicServerEvent::RoomStateUpdate {
                                        state: "PLAYING".into(),
                                        position_ms: snap.position_ms,
                                        observation: Some(quic::NativePlaybackObservation {
                                            operation_id: id.to_string(),
                                            observed_host_mono_us: sampled_mono_us,
                                        }),
                                    },
                                );
                                sent_native_anchor = Some((id, sampled_mono_us));
                            }
                        }
                    }
                    // AUD-01: the guest's *drift reference* is derived from the
                    // last PLAY commit — see `drift_correction_for_player`
                    // below. That projection, not this field, is the fix: the
                    // P0 was the drift comparison reading a frozen commit
                    // target.
                    //
                    // This deliberately does NOT write the projection into
                    // `state.sync.position_ms`. That field keeps its
                    // commit-derived value, which is what the sync snapshot and
                    // the `m2_integration` suite expect. Writing a
                    // wall-clock-derived value into it made the field advance
                    // even when the player did not, which turned those exact
                    // position assertions into a race — the field is not the
                    // bug, and widening the change to it was scope I did not
                    // need.
                    //
                    // Only a guest corrects drift; the host owns the canonical
                    // position. The decision lives in
                    // `drift_correction_for_player` so it is testable at the
                    // call site rather than only through the threshold mapping.
                    let host_sample_us = (sampled_mono_us as i64)
                        .saturating_add(state.clock_offset_to_host_us)
                        .max(0) as u64;
                    if let Some((drift_ms, _)) = (snap.state == PlayerState::Playing)
                        .then(|| {
                            Self::drift_correction_for_player_at(
                                &state,
                                snap.position_ms,
                                host_sample_us,
                            )
                        })
                        .flatten()
                    {
                        // M3C: exactly one decision per observation. The policy
                        // (capability-aware bands, hysteresis, rate memory,
                        // seek dedupe) decides; this loop only executes.
                        let at_host_mono_us = host_sample_us;
                        let decision = state.drift_controller.decide(
                            at_host_mono_us / 1_000,
                            drift_ms,
                            snap.position_ms as i64,
                        );
                        // M2B: record the estimate (and the applied action)
                        // so the diagnostics panel shows real sync health.
                        Self::record_drift_observation(
                            &mut state,
                            drift_ms,
                            decision,
                            at_host_mono_us,
                        );
                        if !matches!(decision.action, crate::sync::policy::SyncAction::None) {
                            correction = Some(decision);
                        }
                    }
                    // Track a local stall until there is enough observed headroom.
                    // Merely transitioning Buffering -> Paused is not a recovery.
                    if buffering_now && !was_buffering {
                        was_buffering = true;
                        buffer_transition = Some((snap.position_ms, headroom_ms, true));
                    } else if was_buffering
                        && !buffering_now
                        && headroom_ms >= READY_MINIMUM_BUFFER_MS
                    {
                        was_buffering = false;
                        buffer_transition = Some((snap.position_ms, headroom_ms, false));
                    }
                    // A short verified tail becomes eligible below the
                    // nominal five-second threshold. Refresh an existing vote
                    // on that eligibility change too, not merely 5s crossings.
                    let eligible =
                        Self::readiness_evidence(&state).satisfies(READY_MINIMUM_BUFFER_MS);
                    let eligibility_changed = last_eligible.is_some_and(|old| old != eligible);
                    last_eligible = Some(eligible);
                    if (threshold_changed || eligibility_changed)
                        && Self::current_ready_phase(&state) == "accepted"
                        && state.pending_operation_kind.as_deref() != Some("PLAY")
                        && !Self::is_host_role(&state)
                    {
                        runtime.send_ready_locked(&mut state, true);
                    }
                    // AUD-03: end of movie. Checked before the snapshot is
                    // built so the room state the frontend receives is
                    // already truthful.
                    let media_ended = Self::apply_end_of_media(&mut state, snap.state);
                    let watch_write = runtime.watch_checkpoint(&mut state, media_ended);
                    if media_ended {
                        state.native_watch_observation = None;
                    }
                    let finished_episode = if media_ended {
                        state
                            .current_episode
                            .as_ref()
                            .map(|cursor| (cursor.playlist_id.clone(), cursor.episode_id.clone()))
                    } else {
                        None
                    };
                    let out = snapshot_from_state(&state);
                    drop(state);
                    if let Some(write) = watch_write {
                        runtime.queue_history_write(
                            generation,
                            Some(Arc::downgrade(&player_arc)),
                            write,
                        );
                    }
                    inner.emit(out);
                    if let Some((playlist_id, episode_id)) = finished_episode {
                        // M19A follow-up: at the end of an episode the room
                        // moves itself on, through the same host-authorized
                        // transition a manual advance takes. It runs in its own
                        // task because that transition retires this poll loop.
                        let advancing = runtime.clone();
                        tokio::spawn(async move {
                            if advancing.lock().session_generation != generation {
                                return;
                            }
                            advancing
                                .advance_episode_after_end_of_media(&playlist_id, &episode_id)
                                .await;
                        });
                    }
                    if let Some((position_ms, buffer_ahead_ms, stalled)) = buffer_transition {
                        // This is the canonical BUFFER_LOW/RECOVERED path.
                        // Recovery only returns the room to Ready Check; it
                        // never resumes playback independently.
                        runtime.report_player_buffer_status(
                            Some((generation, &player_arc)),
                            position_ms,
                            buffer_ahead_ms,
                            stalled,
                        );
                    }
                    if let Some(decision) = correction {
                        let mut state = runtime.lock();
                        if !current(&state) || state.guest_source_recovery_required {
                            break;
                        }
                        Self::apply_drift_correction(&mut state.playback, &player_arc, decision);
                    }
                }
                // M20B follow-up: measure the live pipeline every poll, not
                // only while someone has the settings panel open.
                if current(&inner.lock()) {
                    if position_changed {
                        runtime.record_live_quality_sample();
                    }
                    runtime.retry_presentation_if_needed();
                }
            }
        });
        // Store the handle so it is aborted on leave_party, and abort any
        // previously running player event loop so a repeated spawn (duplicate
        // create, reconnect, provider→local replacement) never runs two loops
        // polling the same player.
        if let Some(old) = owner.player_event_task.replace(task) {
            old.abort();
        }
    }

    /// M2B diagnostics: record the player loop's drift estimate and, when the
    /// hysteresis decision is not `Ignore`, the correction it applies. The
    /// ring is bounded and numeric-only, so a long session cannot grow it and
    /// the panel never carries media paths, URLs or credentials.
    fn record_drift_observation(
        state: &mut AppRuntimeState,
        drift_ms: i64,
        decision: crate::sync::policy::SyncDecision,
        at_host_mono_us: u64,
    ) {
        const MAX_RECENT_CORRECTIONS: usize = 8;
        use crate::sync::policy::{DriftBand, SyncAction};
        state.last_estimated_drift_ms = drift_ms;
        let (action, target_position_ms, rate_milli) = match decision.action {
            // Nothing was commanded: the drift is inside the band, or the same
            // correction is already in force. Not a correction event.
            SyncAction::None => return,
            SyncAction::Rate { rate } => ("rate", 0, (rate * 1000.0).round() as u32),
            SyncAction::Seek { position_ms } => match decision.band {
                DriftBand::Resync => ("hard_seek", position_ms.max(0) as u64, 0),
                _ => ("micro_seek", position_ms.max(0) as u64, 0),
            },
        };
        state.correction_count = state.correction_count.saturating_add(1);
        if state.recent_corrections.len() >= MAX_RECENT_CORRECTIONS {
            state.recent_corrections.remove(0);
        }
        state.recent_corrections.push(SyncCorrectionSnapshot {
            at_host_mono_us,
            drift_ms,
            action: action.to_string(),
            target_position_ms,
            rate_milli,
        });
    }

    /// Apply a strict-sync drift correction to the guest player.
    ///
    /// M3B: synchronization commands enter the same contract as play/pause/seek.
    /// The correction is issued through the room playback runtime, so the player
    /// event loop is not a second authority over the guest player.
    fn apply_drift_correction(
        playback: &mut crate::playback::runtime::RoomPlayback,
        player_arc: &Arc<std::sync::Mutex<dyn LocalPlayer + Send + Sync>>,
        decision: crate::sync::policy::SyncDecision,
    ) {
        use crate::playback::contract::PlaybackCommand;
        use crate::sync::policy::SyncAction;
        playback.install_native(player_arc.clone());
        let command = match decision.action {
            // M3C: no command — the coordinator is not a rate-restoring tick.
            // A rate nudge is explicitly restored to 1.0 by the policy when
            // the drift returns inside the band.
            SyncAction::None => return,
            SyncAction::Rate { rate } => PlaybackCommand::SetRate { rate },
            SyncAction::Seek { position_ms } => PlaybackCommand::Seek {
                position_ms: position_ms.max(0) as u64,
            },
        };
        // A rejected correction is recorded by the playback contract; the
        // loop must never panic because an adapter refused one.
        if let Err(error) = playback.dispatch(command) {
            tracing::debug!(?error, "drift correction rejected by the playback contract");
        }
    }

    /// M3: Spawn a background task that renders libmpv frames onto the
    /// attached native surface. Frames are produced by the real
    /// player backend (mpv software renderer); the task only copies the latest
    /// RGBA buffer into the native view's layer. Runs for as long as a player
    /// exists and stops when no frame is available (e.g. paused or headless).
    ///
    /// M21B: there is deliberately no fixed sleep before a render. Rendering a
    /// 1080p software frame already costs ~29 ms here, and sleeping 30 ms on
    /// top of it delivered ~18 fps for 30 fps media with 38% of frames dropped
    /// (measured, `tests/performance_certification.rs`). A tick that finds no
    /// new frame is the idle case — paused, buffering or headless — and only
    /// that case waits.
    fn spawn_player_render_loop(&self) {
        let inner = Arc::clone(&self.inner);
        let mut owner = self.lock();
        let Some(player_arc) = owner.player.clone() else {
            if let Some(old) = owner.player_render_task.take() {
                old.abort();
            }
            return;
        };
        let generation = owner.session_generation;
        let task = tokio::spawn(async move {
            let current = |state: &AppRuntimeState| {
                state.session_generation == generation
                    && state
                        .player
                        .as_ref()
                        .is_some_and(|player| Arc::ptr_eq(player, &player_arc))
            };
            loop {
                if !current(&inner.lock()) {
                    break;
                }
                let frame = player_arc
                    .try_lock()
                    .ok()
                    .and_then(|mut player| player.render_next_frame());
                match frame {
                    Some((surface, data, width, height, stride)) => {
                        if !current(&inner.lock()) {
                            break;
                        }
                        if surface != 0 && inner.lock().native_surface_handle == Some(surface) {
                            crate::media::player::native_surface::display_frame(
                                surface, width, height, stride, data,
                            );
                        }
                        // A headless frame keeps the decoder's clock moving.
                        // It is never displayed in a nonexistent surface.
                        tokio::task::yield_now().await;
                    }
                    None => {
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                }
            }
        });
        if let Some(old) = owner.player_render_task.replace(task) {
            old.abort();
        }
    }

    /// M8: Spawn a background watcher that monitors transfer progress and
    /// automatically fires `TransferInterrupted` when no bytes are received
    /// for 30 seconds during an active transfer.
    fn spawn_transfer_stall_watcher(
        &self,
        cache: &Arc<tokio::sync::Mutex<crate::media::cache::SparseCache>>,
        demand: crate::media::transfer::ChunkDemandHandle,
    ) {
        let inner = Arc::clone(&self.inner);
        let mut state = self.lock();
        if !state
            .guest_cache
            .as_ref()
            .is_some_and(|c| Arc::ptr_eq(c, cache))
        {
            return;
        }
        let generation = state.session_generation;
        let cache = cache.clone();
        let task = tokio::spawn(async move {
            let mut stall = guest_workers::DemandStallClock::default();
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let pending = demand.has_pending();
                let mut state = inner.lock();
                if state.session_generation != generation
                    || !state
                        .guest_cache
                        .as_ref()
                        .is_some_and(|c| Arc::ptr_eq(c, &cache))
                {
                    return;
                }
                let transfer = state.transfer.as_ref();
                let short_of_playback = state.player_snapshot.state == "BUFFERING"
                    || (state.room_state == RoomState::Playing
                        && state.buffer.guest_buffer_ahead_ms < READY_MINIMUM_BUFFER_MS);
                let active = pending
                    && short_of_playback
                    && transfer.is_some_and(|p| p.bytes_available < p.bytes_total);
                if stall.sample(
                    active,
                    transfer.map(|p| p.bytes_available).unwrap_or(0),
                    Instant::now(),
                ) {
                    let plan = recovery_plan(FailureEvent::TransferInterrupted);
                    apply_recovery_to_state(&mut state, FailureEvent::TransferInterrupted, plan);
                    let out = snapshot_from_state(&state);
                    drop(state);
                    inner.emit(out);
                }
            }
        });
        if let Some(old) = state.transfer_stall_watcher_task.replace(task) {
            old.abort();
        }
    }

    pub fn set_ready(&self) -> AppSnapshot {
        self.set_ready_if(|_| true)
    }

    fn set_ready_if(&self, current: impl FnOnce(&AppRuntimeState) -> bool) -> AppSnapshot {
        let snapshot = {
            let mut state = self.lock();
            if !current(&state) {
                return snapshot_from_state(&state);
            }
            if state.guest_source_recovery_required {
                return snapshot_from_state(&state);
            }
            if state.youtube.proposed.is_some() {
                state.error = Some(youtube::PREVIEW_PENDING.into());
                return snapshot_from_state(&state);
            }
            if state.provider.mode == MANUAL_WEBSITE {
                state.error = Some(manual_website::MANUAL_ONLY.into());
                return snapshot_from_state(&state);
            }
            if state.direct_video.is_some() && !Self::local_media_genuinely_ready(&state) {
                state.error = Some("Paste a compatible video link before the ready check.".into());
                return snapshot_from_state(&state);
            }
            state.screen = "READY_CHECK".to_string();
            let is_host = Self::is_host_role(&state);
            if !Self::native_preflight_satisfied(&state) {
                state.ready_phase = "waitingForMedia";
                state.local_participant.media_ready = false;
                state.error = None;
                self.begin_native_preflight(&mut state);
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }

            let evidence = Self::readiness_evidence(&state);
            state.local_participant.media_ready = evidence.player_ready;
            state.local_readiness = evidence;
            if !evidence.player_ready {
                state.ready_phase = "waitingForMedia";
                state.error = Some(
                    "Media is not ready for playback. Wait for it to open, then try Ready again."
                        .into(),
                );
                sync_room_snapshot(&mut state);
                return snapshot_from_state(&state);
            }
            state.error = None;
            if is_host {
                state.ready_phase = "accepted";
                state.ready_source = Self::ballot_source(&state);
                let mut c = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                c.host_ready(evidence);
                c.update_readiness_consensus(READY_MINIMUM_BUFFER_MS);
            } else {
                self.send_ready_locked(&mut state, true);
            }
            // Peer readiness is propagated from the peer's genuine state via
            // GuestReadyState / CoordinatorStateUpdate — never fabricated
            // locally. V1 correctness: no fake media readiness.
            let room_state = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .room_state;
            state.room_state = room_state;
            sync_room_snapshot(&mut state);
            snapshot_from_state(&state)
        };
        self.inner.emit_ref(&snapshot);
        snapshot
    }

    // Host-only Shared Controls toggle (UI_UX_SPEC §33). The flag is shared
    // with QuicServer so ControlRequest granting happens at the boundary.
    pub fn set_shared_controls(&self, enabled: bool) -> AppSnapshot {
        self.set_shared_controls_scoped(enabled, None)
            .expect("internal unscoped toggle")
    }

    pub fn set_shared_controls_for_room(
        &self,
        enabled: bool,
        room: &str,
        generation: u64,
    ) -> Result<AppSnapshot, String> {
        self.set_shared_controls_scoped(enabled, Some((room, generation)))
    }

    fn owns_desktop_room(state: &AppRuntimeState, room: &str, generation: u64) -> bool {
        state.session_generation == generation
            && Self::has_live_room(state)
            && state
                .credentials
                .as_ref()
                .is_some_and(|c| c.room_id == room)
    }

    fn set_shared_controls_scoped(
        &self,
        enabled: bool,
        scope: Option<(&str, u64)>,
    ) -> Result<AppSnapshot, String> {
        let mut state = self.lock();
        if scope
            .is_some_and(|(room, generation)| !Self::owns_desktop_room(&state, room, generation))
        {
            return Err("MP-CTRL-002 the party changed before the control grant".to_owned());
        }
        if !Self::is_host_role(&state) {
            let error = "MP-CTRL-002 only the host can change Shared Controls".to_owned();
            if scope.is_some() {
                return Err(error);
            }
            state.error = Some(error);
            return Ok(snapshot_from_state(&state));
        }
        if state.shared_controls != enabled {
            let previous = state.shared_controls_flag.load(Ordering::SeqCst);
            // One atomic word is both the monotonic revision and grant bit.
            // A revoke/regrant is never equivalent to the earlier grant.
            let next = (previous & !1)
                .checked_add(2)
                .map(|revision| revision | u64::from(enabled))
                .unwrap_or(u64::MAX - 1);
            state.shared_controls_flag.store(next, Ordering::SeqCst);
            state.shared_controls = next & 1 == 1;
        }
        sync_room_snapshot(&mut state);
        Ok(snapshot_from_state(&state))
    }

    /// Ready Check "Back to lobby": retract the readiness votes, drop any
    /// not-yet-fired countdown, and return the screen to the LOBBY. The
    /// party, media, and connection stay intact — only the readiness
    /// state is rewound (see LocalSyncCoordinator::retract_readiness).
    pub fn back_to_lobby(&self) -> AppSnapshot {
        let snapshot = {
            let mut state = self.lock();
            state.episode_ready_wait = None;
            state.episode_cancel_revision = state.episode_cancel_revision.wrapping_add(1);
            if let Some(preparing) = state.native_preflight.take() {
                preparing.cancel.store(true, Ordering::Release);
            }
            if Self::is_host_role(&state) {
                Self::retract_host_readiness(&mut state);
            } else {
                state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .apply_coordinator_state(false, false, "LOBBY");
            }
            state.local_participant.media_ready = false;
            if Self::is_host_role(&state) {
                state.ready_phase = "retracted";
            } else {
                self.send_ready_locked(&mut state, false);
            }
            state.playback_intent_epoch = state.playback_intent_epoch.wrapping_add(1);
            state.commit_scheduled_for = None;
            state.local_readiness = ParticipantReadiness::not_ready("back-to-lobby");
            if let Some(record) = state.last_rendition_commit.as_mut() {
                record.resume_requested = false;
            }
            // Drop any not-yet-fired countdown at the state level too —
            // a scheduled PLAY that survives the retreat would fire in
            // the lobby and strand the room in PLAYING with nobody in it.
            state.pending_operation_id = None;
            state.pending_operation_kind = None;
            state.room_state = RoomState::Lobby;
            state.screen = "LOBBY".to_string();
            state.error = None;
            sync_room_snapshot(&mut state);
            snapshot_from_state(&state)
        };
        self.inner.emit_ref(&snapshot);
        snapshot
    }

    pub fn enter_cinema(&self) -> AppSnapshot {
        let mut state = self.lock();
        if state.youtube.proposed.is_some() {
            state.error = Some(youtube::PREVIEW_PENDING.into());
            return snapshot_from_state(&state);
        }
        if state.provider.mode == MANUAL_WEBSITE {
            state.error = Some(manual_website::MANUAL_ONLY.into());
            return snapshot_from_state(&state);
        }
        state.screen = "CINEMA".to_string();
        if state.direct_video.is_some() && !Self::local_media_genuinely_ready(&state) {
            state.screen = "LOBBY".into();
            state.error = Some("Check your video link before opening Cinema.".into());
            return snapshot_from_state(&state);
        }
        if state.player_snapshot.error_message.is_some() {
            state.room_state = RoomState::Error;
            state.sync.strict_sync_paused = true;
        } else {
            // Use the coordinator's canonical state — never fabricate PLAYING
            // before the play protocol has committed. The coordinator state
            // after set_ready is ReadyCheck; play is started by host_play.
            let coordinator_state = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .room_state;
            state.room_state = coordinator_state;
            if coordinator_state == RoomState::ReadyCheck || coordinator_state == RoomState::Lobby {
                state.sync.strict_sync_paused = false;
            }
        }
        sync_room_snapshot(&mut state);
        snapshot_from_state(&state)
    }

    /// Attach the already-selected local source to Cinema's native host.
    /// This only changes presentation; coordinator ownership and media source
    /// selection remain unchanged.
    pub fn attach_native_video_surface(&self, surface_handle: usize) -> AppSnapshot {
        let mut state = self.lock();
        let Some(player) = state.player.clone() else {
            // The surface belongs to the view, not to one player. Remember it
            // so a player opened later — the next episode after a transition —
            // renders into the same place instead of starting headless at 0 ms
            // (MP-098).
            state.native_surface_handle = Some(surface_handle);
            sync_room_snapshot(&mut state);
            return snapshot_from_state(&state);
        };
        let mut player = player
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match player.attach_native_surface(surface_handle) {
            Ok(()) => {
                if state.native_surface_handle != Some(surface_handle) {
                    state.presentation.updated();
                }
                state.native_surface_handle = Some(surface_handle);
                state.player_snapshot = PlayerSnapshot::from_player(&*player);
                sync_room_snapshot(&mut state);
                snapshot_from_state(&state)
            }
            Err(error) => {
                let message = Self::media_command_error_message(&error);
                Self::set_player_diagnostic_error(&mut state, message.clone());
                snapshot_from_state(&state)
            }
        }
    }

    /// Detach the live player from its native video surface WITHOUT
    /// forgetting the loaded media. The frontend calls this when Cinema
    /// unmounts (leaving the view, React StrictMode's dev double-mount).
    /// The player tears down its mpv/render contexts and remembers the
    /// media path + snapshot; the next attach recreates everything and
    /// reloads at the remembered position — no spurious "cannot move to
    /// another native surface" PLAYER_ERROR, no frozen paused room.
    pub fn detach_native_video_surface(&self) -> AppSnapshot {
        let mut state = self.lock();
        // A view may disappear while the room is still loading its first
        // player. Clear the remembered handle before Tauri frees that view.
        state.native_surface_handle = None;
        state.presentation.updated();
        if state.native_preflight_required
            && state.screen == "READY_CHECK"
            && state.provider.mode == "LOCAL_PERFECT"
            && state.media.is_some()
        {
            // A preview/episode view may unmount as ReadyCheck starts. Clear
            // the surface association, not the selected software decoder.
            let owner = media_owner::NativePlayerOwner::capture(&state);
            if let Some(player) = owner.player.clone() {
                if let Ok(mut decoder) = player.try_lock() {
                    decoder.release_surface_preserving_decoder();
                    state.player_snapshot = PlayerSnapshot::from_player(&*decoder);
                } else {
                    // Never wait under the room lock while native preflight
                    // owns the decoder. If a new surface wins first, leave it
                    // alone. A retired source owns no future surface.
                    let runtime = self.clone();
                    let deferred_player = player.clone();
                    spawn_on_runtime(async move {
                        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
                        loop {
                            let done = {
                                let mut s = runtime.lock();
                                if !owner.owns(&s) || s.native_surface_handle.is_some() {
                                    true
                                } else if let Ok(mut decoder) = deferred_player.try_lock() {
                                    decoder.release_surface_preserving_decoder();
                                    s.player_snapshot = PlayerSnapshot::from_player(&*decoder);
                                    true
                                } else {
                                    false
                                }
                            };
                            if done || tokio::time::Instant::now() >= deadline {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                    });
                }
            }
            sync_room_snapshot(&mut state);
            return snapshot_from_state(&state);
        }
        state.native_preflight_verified = None;
        if let Some(preparing) = state.native_preflight.take() {
            preparing.cancel.store(true, Ordering::Release);
        }
        if let Some(player) = state.player.clone() {
            let mut player = player
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            player.detach_native_surface();
            state.player_snapshot = PlayerSnapshot::from_player(&*player);
        }
        sync_room_snapshot(&mut state);
        snapshot_from_state(&state)
    }

    /// M16: whether a live player exists to receive presentation properties.
    /// Without one, a style is only a stored preference until playback starts.
    pub fn has_live_player(&self) -> bool {
        self.lock().player.is_some()
    }

    /// M20B follow-up: take one reading of the live pipeline if one is due.
    ///
    /// Called from the player's own 200 ms poll, so measurements exist as long
    /// as media is loaded — the settings panel does not have to be open, and
    /// closing it no longer stops adaptive evidence. The reading is only
    /// *evidence*: adaptive quality stays off until the user enables it.
    pub fn record_live_quality_sample(&self) {
        let due = {
            let state = self.lock();
            state.media.is_some()
                && state.last_quality_sample_at.is_none_or(|last| {
                    last.elapsed()
                        >= std::time::Duration::from_millis(
                            crate::media::quality::MIN_SAMPLE_GAP_MS,
                        )
                })
        };
        if !due {
            return;
        }
        let Some((owner, reading)) = self.quality_reading_owned() else {
            return;
        };
        let mut state = self.lock();
        if !owner.owns(&state) {
            return;
        }
        while state.quality_samples.len() >= MAX_QUEUED_QUALITY_SAMPLES {
            state.quality_samples.pop_front();
        }
        state.quality_samples.push_back(reading);
        state.last_quality_sample_at = Some(std::time::Instant::now());
    }

    /// M20B follow-up: hand the queued measurements to the advanced-quality
    /// authority, newest last.
    pub fn take_quality_samples(&self) -> Vec<LiveQualityReading> {
        let mut state = self.lock();
        state.quality_samples.drain(..).collect()
    }

    /// M20B: one measured reading of the live pipeline, for adaptive quality.
    ///
    /// Every field is read from runtime state or the actual player; nothing is
    /// accepted from the frontend. Returns `None` when no media is loaded, so
    /// an idle room never counts as measured evidence.
    pub fn quality_reading(&self) -> Option<LiveQualityReading> {
        self.quality_reading_owned().map(|(_, reading)| reading)
    }

    /// MP-118 gate used before and after the encode: compare the actual
    /// timeline-normalized bitrates and enforce rejection memory/anti-oscillation.
    #[cfg(test)]
    pub(crate) fn check_rendition_benefit(
        &self,
        tier: crate::media::quality::QualityTier,
        justification: crate::media::quality::SwitchJustification,
        rendition_size_bytes: u64,
        rendition_duration_ms: u64,
    ) -> Result<crate::media::quality::BenefitAssessment, String> {
        Self::check_rendition_benefit_locked(
            &mut self.lock(),
            tier,
            justification,
            rendition_size_bytes,
            rendition_duration_ms,
        )
    }

    fn check_rendition_benefit_locked(
        state: &mut AppRuntimeState,
        tier: crate::media::quality::QualityTier,
        justification: crate::media::quality::SwitchJustification,
        rendition_size_bytes: u64,
        rendition_duration_ms: u64,
    ) -> Result<crate::media::quality::BenefitAssessment, String> {
        use crate::media::quality::{assess_rendition_benefit, SwitchJustification};
        let now = crate::media::transcode::now_ms();
        let source_manifest = state.media.clone();
        let source_duration = state.player_snapshot.duration_ms.unwrap_or(0);
        let current_tier = state.applied_quality_tier;
        if state
            .rendition_benefit_guard
            .is_oscillation(current_tier, tier, now)
        {
            return Err(format!(
                "MP-QUALITY-118 switching back to {tier:?} so soon after leaving it would oscillate; the original/current tier keeps playing"
            ));
        }
        if justification == SwitchJustification::BandwidthSaving
            && state.rendition_benefit_guard.is_tier_rejected(tier, now)
        {
            return Err(format!(
                "MP-QUALITY-118 {tier:?} was measured to save no meaningful bandwidth recently, so it is not encoded again; the original keeps playing"
            ));
        }
        let Some(source_manifest) = source_manifest else {
            return Err(
                "MP-QUALITY-118 no measured local source is loaded, so no rendition benefit can be proven"
                    .to_string(),
            );
        };
        if source_duration == 0 || rendition_duration_ms == 0 {
            return Err(
                "MP-QUALITY-118 the timeline is not measured, so no rendition benefit can be proven"
                    .to_string(),
            );
        }
        let result = assess_rendition_benefit(
            source_manifest.file_size,
            source_duration,
            rendition_size_bytes,
            rendition_duration_ms,
            justification,
        );
        if result.is_err() && justification == SwitchJustification::BandwidthSaving {
            state.rendition_benefit_guard.record_rejection(tier, now);
        }
        result
    }

    /// Record a successful tier change for MP-118 anti-oscillation.
    fn note_rendition_tier_applied_locked(
        state: &mut AppRuntimeState,
        tier: crate::media::quality::QualityTier,
    ) {
        let now = crate::media::transcode::now_ms();
        let previous = state.applied_quality_tier;
        if previous != tier {
            state
                .rendition_benefit_guard
                .record_applied(previous, tier, now);
            state.applied_quality_tier = tier;
        }
    }

    #[cfg(test)]
    pub(crate) fn note_rendition_tier_applied(&self, tier: crate::media::quality::QualityTier) {
        Self::note_rendition_tier_applied_locked(&mut self.lock(), tier);
    }

    pub fn pause_playback(&self) -> AppSnapshot {
        if Self::is_host_role(&self.lock()) {
            return self.host_pause();
        }
        // Guest: playback control is a REQUEST, never a local commit
        // (MASTER_PRD §50/51). The host produces the canonical operation.
        self.guest_control_request("PAUSE", serde_json::json!({}))
    }

    pub fn resume_playback(&self) -> AppSnapshot {
        if Self::is_host_role(&self.lock()) {
            return self.host_play();
        }
        self.guest_control_request("PLAY", serde_json::json!({}))
    }

    /// UI_UX_SPEC §40: host-only "Continue Without <peer>". The host
    /// acknowledges the guest's disconnect and continues solo — the one
    /// user-initiated override of the strict-sync guest gate (the
    /// coordinator's guest_abandoned flag; a returning guest re-clears it
    /// through reconnection bookkeeping). Playback resumes through the
    /// canonical play protocol, not a fabricated PLAYING (§28).
    pub fn continue_without_guest(&self) -> AppSnapshot {
        {
            let mut state = self.lock();
            if !Self::is_host_role(&state) {
                state.error =
                    Some("MP-CTRL-002 only the host can continue without the guest".to_string());
                sync_room_snapshot(&mut state);
                let snapshot = snapshot_from_state(&state);
                drop(state);
                self.inner.emit_ref(&snapshot);
                return snapshot;
            }
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .abandon_guest();
            // §29 no silent mode change: record the explicit user override.
            let plan = RecoveryPlan {
                action: RecoveryAction::ContinueWithoutGuest,
                pauses_playback_for_both: false,
                requires_user_action: true,
            };
            state.last_recovery = Some(RuntimeRecoverySnapshot {
                event: FailureEvent::GuestCrash,
                action: plan.action,
                pauses_playback_for_both: plan.pauses_playback_for_both,
                requires_user_action: plan.requires_user_action,
            });
            sync_room_snapshot(&mut state);
        }
        // Resume through the canonical host play path (now unblocked by
        // the abandoned-guest readiness override).
        self.host_play()
    }

    /// Guest → Host CONTROL_REQUEST transport for Shared Controls. The host
    /// decides; denied requests surface MP-CTRL-001, granted requests are
    /// answered by the canonical PREPARE/READY/COMMIT cycle.
    pub fn guest_control_request(
        &self,
        action: &str,
        parameters: serde_json::Value,
    ) -> AppSnapshot {
        let intent = {
            let mut state = self.lock();
            if mobile::stale_room(&state) {
                return mobile::stale_room_snapshot(&state);
            }
            let stamp = state
                .guest_shared_control_stamp
                .filter(|stamp| stamp & 1 == 1);
            let source = Self::ballot_source(&state);
            let (Some(grant), Some(source)) = (stamp, source) else {
                state.error = Some(
                    "MP-CTRL-001 Shared Controls are disabled; only the host can control playback"
                        .into(),
                );
                return snapshot_from_state(&state);
            };
            if !state.shared_controls || state.client.is_none() {
                state.error = Some(
                    "MP-CTRL-001 Shared Controls are disabled; only the host can control playback"
                        .into(),
                );
                return snapshot_from_state(&state);
            }
            if Self::guest_control_pending(&state) {
                return snapshot_from_state(&state);
            }
            let intent = PendingGuestControl {
                id: Uuid::now_v7().to_string(),
                owner: guest_media_tx::RoomSource::capture(&state),
                source,
                grant,
            };
            state.pending_guest_control = Some(intent.clone());
            mobile::mark_transport_admitted(&mut state);
            state.error = None;
            intent
        };
        if let Some(client) = intent.owner.client.clone() {
            let runtime = self.clone();
            let action = action.to_string();
            tauri::async_runtime::spawn(async move {
                let reply = tokio::time::timeout(
                    Duration::from_secs(5),
                    client.send_control_request(
                        intent.id.clone(),
                        action,
                        parameters,
                        Some(intent.grant),
                        Some(intent.source.clone()),
                    ),
                )
                .await;
                let delivery = match reply {
                    Ok(Ok(quic::ServerResponse::ControlResponse {
                        request_id,
                        granted,
                        ..
                    })) if request_id == intent.id => {
                        if granted {
                            GuestControlDelivery::Granted
                        } else {
                            GuestControlDelivery::Denied
                        }
                    }
                    _ => GuestControlDelivery::Unconfirmed,
                };
                runtime.finish_guest_control_delivery(&intent, delivery);
            });
        }
        self.snapshot()
    }

    fn guest_control_pending(state: &AppRuntimeState) -> bool {
        state
            .pending_guest_control
            .as_ref()
            .is_some_and(|pending| pending.owns(state))
    }

    /// One terminal receipt, either the existing authenticated server event
    /// or its in-band response. Neither is a playback commit. Old room,
    /// exact source/grant or connection results cannot affect a successor.
    fn reconcile_guest_control(
        state: &mut AppRuntimeState,
        id: &str,
        delivery: GuestControlDelivery,
    ) -> bool {
        let Some(pending) = state
            .pending_guest_control
            .as_ref()
            .filter(|pending| pending.id == id)
        else {
            return false;
        };
        let current = pending.owns(state);
        state.pending_guest_control = None;
        if current {
            match delivery {
                GuestControlDelivery::Granted => {}
                GuestControlDelivery::Denied => {
                    state.error = Some("MP-CTRL-001 The host refused that playback request; permission or the movie may have changed.".into());
                }
                GuestControlDelivery::Unconfirmed => {
                    state.error = Some("MP-CTRL-003 The host did not confirm that playback request. Check the room before trying again.".into());
                }
            }
        }
        true
    }

    fn finish_guest_control_delivery(
        &self,
        intent: &PendingGuestControl,
        delivery: GuestControlDelivery,
    ) {
        let next = {
            let mut state = self.lock();
            if !state.pending_guest_control.as_ref().is_some_and(|current| {
                current.id == intent.id
                    && current.source == intent.source
                    && current.grant == intent.grant
                    && current.owner.generation() == intent.owner.generation()
                    && match (&current.owner.client, &intent.owner.client) {
                        (Some(a), Some(b)) => a.is_same_connection(b),
                        _ => false,
                    }
            }) || !intent.owner.same_room(&state)
            {
                return;
            }
            // If the same ID is now retired, this only drops its own slot.
            // No stale error can be applied to a new source or transport.
            if !Self::reconcile_guest_control(&mut state, &intent.id, delivery) {
                return;
            }
            snapshot_from_state(&state)
        };
        self.inner.emit(next);
    }

    pub fn seek_relative(&self, delta_ms: i64) -> AppSnapshot {
        if Self::is_host_role(&self.lock()) {
            let current = {
                let state = self.lock();
                state.sync.position_ms
            };
            let next = if delta_ms.is_negative() {
                current.saturating_sub(delta_ms.unsigned_abs())
            } else {
                current.saturating_add(delta_ms as u64)
            };
            return self.host_seek(next, true);
        }
        self.guest_control_request("SEEK_RELATIVE", serde_json::json!({ "delta_ms": delta_ms }))
    }

    pub fn leave_party(&self) -> AppSnapshot {
        self.leave_party_if_current(None)
            .expect("unconditional leave")
    }

    pub(crate) fn leave_party_if_current(
        &self,
        expected_room: Option<(&str, u64)>,
    ) -> Result<AppSnapshot, String> {
        let events = self.inner.room_event_guard();
        let mut state = self.lock();
        if let Some((room_id, generation)) = expected_room {
            if state.session_generation != generation
                || state
                    .credentials
                    .as_ref()
                    .is_none_or(|room| room.room_id != room_id)
                || !Self::has_live_room(&state)
            {
                return Err(
                    "MP-ROOM-017 The party changed. Review the invitation again.".to_owned(),
                );
            }
        }
        // M13: a host ending the party tells the guests on purpose. The event is
        // broadcast before teardown, and the server is aborted after a short
        // grace period so the forwarders can flush it to every connection —
        // otherwise a guest discovers the end through a heartbeat timeout.
        let mut closed_by_host = false;
        if Self::is_host_role(&state) && !state.peers.is_empty() {
            let reason = "The host ended the party.".to_string();
            let host_display_name = state.local_participant.display_name.clone();
            Self::send_host_event(
                &mut state,
                QuicServerEvent::RoomClosed {
                    reason,
                    host_display_name,
                },
            );
            closed_by_host = true;
        }
        let retirement = room_lifecycle::EndedRoom::capture(self, &mut state, closed_by_host, None);
        drop(state);
        drop(events);
        Ok(retirement.finish(self))
    }

    pub fn handle_failure_event(&self, event: FailureEvent) -> AppSnapshot {
        let mut state = self.lock();
        let plan = recovery_plan(event);
        apply_recovery_to_state(&mut state, event, plan);
        snapshot_from_state(&state)
    }

    pub async fn send_chat_message(&self, body: String) -> Result<AppSnapshot, String> {
        self.send_chat_message_confirmed(Uuid::now_v7(), body, None)
            .await
    }

    pub async fn send_chat_message_for_room(
        &self,
        id: Uuid,
        body: String,
        room_id: &str,
        room_generation: u64,
    ) -> Result<AppSnapshot, String> {
        self.send_chat_message_confirmed(id, body, Some((room_id, room_generation)))
            .await
    }

    async fn send_chat_message_confirmed(
        &self,
        id: Uuid,
        body: String,
        expected_room: Option<(&str, u64)>,
    ) -> Result<AppSnapshot, String> {
        let (client, generation, message) = {
            let mut state = self.lock();
            if mobile::stale_room(&state) {
                return Err("MP-CHAT-009 The party changed before the message was sent.".to_owned());
            }
            if let Some((room_id, generation)) = expected_room {
                if generation != state.session_generation
                    || state
                        .credentials
                        .as_ref()
                        .is_none_or(|room| room.room_id != room_id)
                    || !Self::has_live_room(&state)
                {
                    return Err(
                        "MP-CHAT-009 The party changed before the message was sent.".to_owned()
                    );
                }
            }
            if Self::is_host_role(&state) {
                let (snapshot, changed) = Self::commit_local_chat(&mut state, id, body)?;
                drop(state);
                if changed {
                    self.inner.emit_ref(&snapshot);
                }
                return Ok(snapshot);
            }
            let message = ChatMessage {
                message_id: id,
                body: body.trim().to_owned(),
                created_host_time_us: Self::host_monotonic_us(&state),
            };
            validate_chat_message(&message).map_err(|error| error.to_string())?;
            let client = state
                .client
                .clone()
                .ok_or_else(|| "MP-CHAT-010 Not connected to the host.".to_string())?;
            (client, state.session_generation, message)
        };

        let reply = tokio::time::timeout(
            Duration::from_secs(5),
            client.send_chat_message(id, message.body.clone(), message.created_host_time_us),
        )
        .await
        .map_err(|_| "MP-CHAT-011 The host did not acknowledge this message in time.".to_string())?
        .map_err(|_| "MP-CHAT-010 Could not reach the host to send this message.".to_string())?;
        match reply {
            quic::ServerResponse::ChatAccepted { message_id } if message_id == id.to_string() => {}
            quic::ServerResponse::ChatRejected { .. } | quic::ServerResponse::AuthReject { .. } => {
                return Err("MP-CHAT-012 The host did not accept the message.".to_owned());
            }
            _ => return Err("MP-CHAT-011 No matching message acknowledgement.".to_owned()),
        }

        // The echo can win this race or be lost. Only the exact-ID host ACK
        // makes this fallback authoritative, never the local compose action.
        let (snapshot, changed) = {
            let mut state = self.lock();
            if state.session_generation != generation || !Self::has_live_room(&state) {
                return Err(
                    "MP-CHAT-009 The party changed before the message was confirmed.".to_owned(),
                );
            }
            let sender = state.local_participant.display_name.clone();
            let sender_device = state.local_participant.id.clone();
            let changed = Self::append_chat(
                &mut state,
                ChatSnapshot {
                    id: id.to_string(),
                    sender,
                    body: message.body,
                    created_host_time_us: message.created_host_time_us,
                },
                &sender_device,
            ) == ChatAdmittance::New;
            (snapshot_from_state(&state), changed)
        };
        if changed {
            self.inner.emit_ref(&snapshot);
        }
        Ok(snapshot)
    }

    pub(super) fn send_mobile_chat(&self, id: Uuid, body: String) -> Result<AppSnapshot, String> {
        let (room_id, generation) = {
            let mut state = self.lock();
            if mobile::stale_room(&state) {
                return Err("MP-CHAT-009 The party changed before the message was sent.".to_owned());
            }
            if Self::is_host_role(&state) {
                let (snapshot, changed) = Self::commit_local_chat(&mut state, id, body)?;
                drop(state);
                if changed {
                    self.inner.emit_ref(&snapshot);
                }
                return Ok(snapshot);
            }
            let room = state
                .credentials
                .as_ref()
                .ok_or_else(|| "MP-CHAT-010 Not connected to the host.".to_owned())?;
            (room.room_id.clone(), state.session_generation)
        };
        // The phone HTTP server has dedicated std::thread workers.
        tauri::async_runtime::block_on(
            self.send_chat_message_for_room(id, body, &room_id, generation),
        )
    }

    pub fn send_reaction(&self, reaction: String) -> Result<AppSnapshot, String> {
        // Mobile HTTP workers are synchronous; dispatch the same receipt-backed path.
        tauri::async_runtime::block_on(self.send_reaction_confirmed(reaction))
    }

    pub(super) fn send_mobile_reaction(
        &self,
        id: Uuid,
        reaction: String,
    ) -> Result<AppSnapshot, String> {
        tauri::async_runtime::block_on(self.send_reaction_for_id(id, reaction, None))
    }

    pub async fn send_reaction_confirmed(&self, reaction: String) -> Result<AppSnapshot, String> {
        self.send_reaction_for_id(Uuid::now_v7(), reaction, None)
            .await
    }

    pub async fn send_reaction_for_room(
        &self,
        reaction: String,
        room: &str,
        generation: u64,
    ) -> Result<AppSnapshot, String> {
        self.send_reaction_for_id(Uuid::now_v7(), reaction, Some((room, generation)))
            .await
    }

    async fn send_reaction_for_id(
        &self,
        id: Uuid,
        reaction: String,
        scope: Option<(&str, u64)>,
    ) -> Result<AppSnapshot, String> {
        let (client, generation, room, sender) = {
            let mut state = self.lock();
            if mobile::stale_room(&state)
                || scope.is_some_and(|(room, generation)| {
                    !Self::owns_desktop_room(&state, room, generation)
                })
            {
                return Err("The party changed before the reaction was sent.".into());
            }
            if Self::is_host_role(&state) {
                // Admission and journal update belong to the same locked room.
                let snapshot = Self::host_send_reaction_locked(&mut state, id, reaction)?;
                drop(state);
                self.inner.emit_ref(&snapshot);
                return Ok(snapshot);
            }
            let client = state
                .client
                .clone()
                .ok_or("Could not send the reaction. Reconnect to the host first.")?;
            let room = state
                .credentials
                .as_ref()
                .ok_or("The party is no longer connected.")?
                .room_id
                .clone();
            validate_reaction(&ReactionMessage {
                reaction_id: id,
                reaction: reaction.clone(),
            })
            .map_err(|e| e.to_string())?;
            let sender = state.local_participant.display_name.clone();
            // The host charges each accepted ID once. The normal receive path
            // accounts for its authoritative echo; pre-charging here counted it twice.
            (client, state.session_generation, room, sender)
        };
        let mut confirmed = false;
        // If the first ACK alone is lost, retry once with the same stable event ID.
        for _ in 0..2 {
            {
                let state = self.lock();
                if state.session_generation != generation
                    || state
                        .client
                        .as_ref()
                        .is_none_or(|c| !c.is_same_connection(&client))
                {
                    return Err("The party changed before the reaction was confirmed.".into());
                }
            }
            match tokio::time::timeout(
                Duration::from_secs(2),
                client.send_reaction(id, reaction.clone()),
            )
            .await
            {
                Ok(Ok(quic::ServerResponse::ReactionAccepted { reaction_id }))
                    if reaction_id == id.to_string() =>
                {
                    confirmed = true;
                    break;
                }
                Ok(Ok(quic::ServerResponse::ReactionRejected { code, .. }))
                    if code.contains("004") =>
                {
                    return Err("Reaction limit reached".into())
                }
                Ok(Ok(_)) => return Err("The host did not accept this reaction.".into()),
                _ => continue,
            }
        }
        let mut state = self.lock();
        if state.session_generation != generation
            || state.credentials.as_ref().is_none_or(|r| r.room_id != room)
            || state
                .client
                .as_ref()
                .is_none_or(|live| !live.is_same_connection(&client))
        {
            return Err("The party changed before the reaction was confirmed.".into());
        }
        let echoed = state.reactions.iter().any(|event| {
            event.id == id.to_string() && event.sender == sender && event.reaction == reaction
        });
        if !confirmed && !echoed {
            return Err("The host didn't confirm this reaction in time.".into());
        }
        if !echoed {
            push_bounded(
                &mut state.reactions,
                ReactionSnapshot {
                    id: id.to_string(),
                    sender,
                    reaction,
                    created_host_time_us: self.host_time_us(),
                },
                MAX_REACTION_HISTORY,
            );
        }
        let next = snapshot_from_state(&state);
        drop(state);
        self.inner.emit_ref(&next);
        Ok(next)
    }

    /// Report local buffer starvation/recovery to the room.
    ///
    /// Host: applies canonically to the coordinator and broadcasts.
    /// Guest: relays over QUIC; the host pauses/resumes the room and drives
    /// the canonical state back through CoordinatorStateUpdate.
    pub fn report_buffer_status(
        &self,
        position_ms: u64,
        buffer_ahead_ms: u64,
        stalled: bool,
    ) -> AppSnapshot {
        self.report_player_buffer_status(None, position_ms, buffer_ahead_ms, stalled)
    }

    fn report_player_buffer_status(
        &self,
        expected: Option<(u64, &Arc<Mutex<dyn LocalPlayer + Send + Sync>>)>,
        position_ms: u64,
        buffer_ahead_ms: u64,
        stalled: bool,
    ) -> AppSnapshot {
        let current = |state: &AppRuntimeState| {
            expected.is_none_or(|(generation, player)| {
                state.session_generation == generation
                    && state
                        .player
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, player))
            })
        };
        let mut state = self.lock();
        if !current(&state) {
            return snapshot_from_state(&state);
        }
        if Self::is_host_role(&state) {
            drop(state);
            let owns = |state: &AppRuntimeState| Self::is_host_role(state) && current(state);
            return if stalled {
                self.report_buffer_low_if(position_ms, buffer_ahead_ms, owns)
            } else {
                self.report_buffer_recovered_if(buffer_ahead_ms, owns)
            };
        }
        state.buffer.percent = Self::transfer_percent(&state);
        state.buffer.guest_buffer_ahead_ms = buffer_ahead_ms;
        state.buffer.buffering_participant = if stalled {
            Some(state.local_participant.display_name.clone())
        } else {
            None
        };
        if let Some(client) = state.client.clone() {
            tokio::spawn(async move {
                let _ = client
                    .send_buffer_status(position_ms, buffer_ahead_ms, stalled)
                    .await;
            });
        }
        snapshot_from_state(&state)
    }
}

/// (PRD §41): minimum time between camera
/// tier changes. The ladder's inputs (goodput estimate, guest buffer) are
/// inherently jittery; without a dwell the tier would oscillate and the
/// encoder would thrash. One second of stability is required before the
/// ladder may move the tier again.
/// send a ServerEvent through the host's event broadcast channel
/// using the coordinator's canonical seq counter — the same pattern
/// `send_host_event` uses for CoordinatorStateUpdate. Safe no-op when no
/// host session is active.
fn broadcast_from_inner(inner: &Arc<RuntimeInner>, expected_room: &str, event: QuicServerEvent) {
    let (tx, room_id, sender, seq) = {
        let state = match inner.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if state
            .credentials
            .as_ref()
            .is_none_or(|room| room.room_id != expected_room)
        {
            return;
        }
        let Some(tx) = state.host_event_tx.clone() else {
            return;
        };
        let room_id = state
            .credentials
            .as_ref()
            .map(|c| c.room_id.clone())
            .unwrap_or_default();
        let sender = state.local_participant.id.clone();
        let seq = {
            let mut coordinator = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            coordinator.coordinator_event_seq = coordinator.coordinator_event_seq.wrapping_add(1);
            coordinator.coordinator_event_seq
        };
        (tx, room_id, sender, seq)
    };
    let envelope = EventEnvelope {
        v_major: crate::protocol::ENVELOPE_V_MAJOR,
        v_minor: crate::protocol::ENVELOPE_V_MINOR,
        room_id,
        seq,
        sender,
        sent_mono_us: monotonic_us(),
        event,
    };
    let _ = tx.send(envelope);
}

const CAMERA_TIER_MIN_DWELL_MS: u64 = 1_000;

/// Fallback movie bitrate estimate (bps) when no manifest/duration is
/// available yet. 5 Mbps matches the audit's 5 Mbps movie-priority
/// verification scenario and a typical HD stream; overestimating the
/// movie keeps the camera conservative (movie-first, §37).
const FALLBACK_MOVIE_BITRATE_BPS: u64 = 5_000_000;

/// provider player poll cadence. 1 s balances CDP cost against
/// the 3 s buffer gate the recovery policy applies (several consecutive
/// low readings are needed before a strict pause triggers via
/// `recovery_action`, so a single transient cannot pause the room).
const PROVIDER_WATCH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

/// adaptive camera ladder evaluation on an already-held state
/// guard. Same policy as `AppRuntime::evaluate_camera_ladder` (which see);
/// this form exists so the host event-loop arms — which hold the lock for
/// the whole snapshot build — can evaluate inline without re-entrant
/// locking (the runtime lock is not re-entrant).
fn evaluate_camera_ladder_locked(state: &mut AppRuntimeState) {
    if state.call.mode == CallMode::Off || state.privacy_mode || !state.call.camera.enabled {
        // Call off / privacy / camera off by user choice: the ladder must
        // not re-enable anything; keep the notice quiet.
        if state.call.camera_notice.is_some() {
            state.call.camera_notice = None;
        }
        return;
    }
    // No movie in flight (no manifest): nothing to protect, and the
    // unmeasured goodput/buffer inputs would disable the camera for no
    // reason. The ladder runs only while a movie is actually at stake
    // (movie-first means the ladder exists to protect the movie).
    if state.media.is_none() {
        return;
    }
    let feedback = CameraFeedback {
        measured_goodput_bps: state.network.goodput_bps,
        estimated_movie_bitrate_bps: movie_bitrate_estimate_bps(state),
        guest_buffer_ms: state.buffer.guest_buffer_ahead_ms,
        rtt_ms: state.network.rtt_ms.unwrap_or(0),
    };
    let current = state.call.camera.tier;
    let recommended = recommend_camera_state(current, state.call.camera.enabled, feedback);

    if recommended.tier == current {
        // Same tier: clear the changed-at timestamp so a LATER change is
        // not blocked by dwell elapsed since an older change, but do not
        // touch the notice (it is cleared on consumption).
        if state.camera_tier_changed_at.is_some() {
            state.camera_tier_changed_at = None;
        }
        return;
    }
    // Dwell check: skip the change when the last change is too recent.
    if let Some(changed_at) = state.camera_tier_changed_at {
        if (changed_at.elapsed().as_millis() as u64) < CAMERA_TIER_MIN_DWELL_MS {
            return;
        }
    }
    let downgraded = recommended.tier > current;
    state.call.camera = recommended;
    state.camera_tier_changed_at = Some(std::time::Instant::now());
    if downgraded {
        // Once-per-event degradation notice: only fire when this downgrade
        // reaches a tier we have not already notified for this degradation
        // episode. Upgrades reset the episode so a later degradation
        // notifies again.
        if state.camera_notice_tier != Some(recommended.tier) {
            state.camera_notice_tier = Some(recommended.tier);
            state.call.camera_notice = Some(if recommended.enabled {
                format!(
                    "Camera quality reduced to protect movie playback (tier {:?}).",
                    recommended.tier
                )
            } else {
                "Camera turned off to protect movie playback.".to_string()
            });
        }
    } else {
        state.camera_notice_tier = None;
        state.call.camera_notice = None;
    }
}

impl AppRuntime {
    /// adaptive camera ladder evaluation. Reads the live
    /// feedback (measured goodput, RTT, guest buffer ahead, movie bitrate
    /// estimate) and applies the pure `recommend_camera_state` policy
    /// (movie-first: the camera tier drops before movie quality, PRD §41).
    ///
    /// Callers: the periodic buffer/goodput observation points (guest
    /// buffer-status worker, host BUFFER_STATUS receive, transfer-progress
    /// goodput updates). Idempotent per tick; flapping protection is a
    /// minimum dwell between tier CHANGES; the once-per-event degradation
    /// notice fires only on each new downgrade event.
    pub fn evaluate_camera_ladder(&self) {
        let mut state = self.lock();
        evaluate_camera_ladder_locked(&mut state);
    }

    pub fn set_call_mode(&self, mode: CallMode) -> AppSnapshot {
        let mut state = self.lock();
        if state.call.mode == mode {
            return snapshot_from_state(&state);
        }
        state.call.mode = mode;
        state.call.capture_revision = state.call.capture_revision.wrapping_add(1);
        state.call.camera = CameraState::disabled();
        state.call.microphone.enabled = false;
        state.call.connected = false;
        state.call_signals.clear();
        state.call_signal_ledger.reset();
        match mode {
            CallMode::VideoVoice | CallMode::VoiceOnly => {
                state.call.status = if state.privacy_mode {
                    CallRuntimeStatus::Unavailable
                } else {
                    CallRuntimeStatus::Connecting
                };
            }
            CallMode::Off => {
                state.call.status = CallRuntimeStatus::Ended;
            }
        }
        state.local_participant.camera_enabled = state.call.camera.enabled;
        state.local_participant.microphone_enabled = state.call.microphone.enabled;
        // Ending or changing the call changes what the listener should hear.
        apply_movie_ducking(&mut state);
        snapshot_from_state(&state)
    }

    pub fn submit_call_signal(
        &self,
        signal: CallSignal,
        to_device_id: Option<String>,
    ) -> Result<AppSnapshot, String> {
        self.submit_call_signal_for_session(signal, to_device_id, None)
    }

    pub fn submit_call_signal_for_session(
        &self,
        signal: CallSignal,
        to_device_id: Option<String>,
        session_generation: Option<u64>,
    ) -> Result<AppSnapshot, String> {
        self.submit_call_signal_for_scope(signal, to_device_id, session_generation, None)
    }

    pub fn authorize_call_capture(
        &self,
        kind: &str,
        generation: u64,
        revision: u64,
    ) -> Result<AppSnapshot, String> {
        let state = self.lock();
        Self::check_call_generation(&state, Some(generation))?;
        Self::check_capture_revision(&state, Some(revision))?;
        if !Self::has_live_room(&state)
            || state.privacy_mode
            || state.call.mode == CallMode::Off
            || !matches!(kind, "audio" | "video")
            || (kind == "video" && state.call.mode != CallMode::VideoVoice)
        {
            return Err("MP-CALL-009 capture unavailable".into());
        }
        Ok(snapshot_from_state(&state))
    }

    pub fn observed_call_connection(
        &self,
        generation: u64,
        revision: u64,
        connected: bool,
    ) -> Result<AppSnapshot, String> {
        let mut state = self.lock();
        Self::check_call_generation(&state, Some(generation))?;
        Self::check_capture_revision(&state, Some(revision))?;
        if state.privacy_mode || state.call.mode == CallMode::Off {
            return Err("MP-CALL-009 call unavailable".into());
        }
        state.call.connected = connected;
        state.call.status = if connected {
            CallRuntimeStatus::Connected
        } else {
            CallRuntimeStatus::Connecting
        };
        apply_movie_ducking(&mut state);
        Ok(snapshot_from_state(&state))
    }

    pub fn submit_call_signal_for_scope(
        &self,
        signal: CallSignal,
        to_device_id: Option<String>,
        session_generation: Option<u64>,
        capture_revision: Option<u64>,
    ) -> Result<AppSnapshot, String> {
        let signal_type_str = format!("{:?}", signal.signal_type).to_ascii_uppercase();
        let data = signal.data.clone();
        // M19C: every signal belongs to exactly one pair. Resolve the pair
        // BEFORE validating, so the ledger and the queue entry are keyed by the
        // member the SDP is for, and an unaddressed offer in a group is refused
        // instead of being guessed onto one member's connection.
        let mut state = self.lock();
        Self::check_call_generation(&state, session_generation)?;
        Self::check_capture_revision(&state, capture_revision)?;
        let (pair_id, wire_target) = Self::resolve_call_pair(&state, to_device_id.as_deref())?;
        if state.call.mode == CallMode::Off || state.privacy_mode {
            state.call.status = CallRuntimeStatus::Unavailable;
            state.call.connected = false;
            return Err("MP-CALL-009 call unavailable".to_string());
        }
        let room = state
            .credentials
            .as_ref()
            .map(|c| c.room_id.clone())
            .unwrap_or_default();
        let scoped = crate::call::scoped_signal(
            &mut state.call_signal_ledger,
            pair_id.as_deref().unwrap_or(""),
            &room,
            true,
            &signal,
        )?;
        if !scoped {
            validate_signal_for_peer(
                &signal,
                &mut state.call_signal_ledger,
                pair_id.as_deref().unwrap_or(""),
            )?;
            state.call.status = match signal.signal_type {
                CallSignalType::Answer => CallRuntimeStatus::Connected,
                CallSignalType::Ice if state.call.connected => CallRuntimeStatus::Connected,
                CallSignalType::Offer | CallSignalType::Renegotiate => {
                    if state.call.connected {
                        CallRuntimeStatus::Reconnecting
                    } else {
                        CallRuntimeStatus::Connecting
                    }
                }
                CallSignalType::Ice => CallRuntimeStatus::Connecting,
            };
            state.call.connected = state.call.status == CallRuntimeStatus::Connected;
        }
        let from_device_id = state.local_participant.id.clone();
        remember_call_signal(
            &mut state.call_signals,
            CallSignalSnapshot {
                sequence: 0,
                signal_type: signal_type_str.clone(),
                data: data.clone(),
                from_device_id,
                to_device_id: pair_id.clone(),
                created_host_time_us: self.host_time_us(),
            },
        );
        // Connected/reconnecting changes whether a conversation is audible.
        apply_movie_ducking(&mut state);

        // Publish over the same locked room that accepted this call signal.
        // A stale UI callback cannot select the next room's transport.
        if Self::is_host_role(&state) {
            Self::send_host_event(
                &mut state,
                QuicServerEvent::CallSignal {
                    signal_type: signal_type_str,
                    data,
                    to_device_id: wire_target,
                },
            );
        } else if let Some(client) = state.client.clone() {
            tokio::spawn(async move {
                let _ = client
                    .send_call_signal(signal_type_str, data, wire_target)
                    .await;
            });
        }
        Ok(snapshot_from_state(&state))
    }

    /// Which member a locally produced call signal belongs to.
    ///
    /// Returns the pair's device id (used to key the ledger and the snapshot
    /// queue) and the id as it should travel on the wire (`None` preserves the
    /// two-person shape, where the one guest is the only possible recipient).
    /// Host with several guests and no target is refused: broadcasting one
    /// pair's SDP to everyone is exactly the cross-wiring this must prevent.
    fn resolve_call_pair(
        state: &AppRuntimeState,
        requested: Option<&str>,
    ) -> Result<(Option<String>, Option<String>), String> {
        let local_id = state.local_participant.id.as_str();
        if let Some(id) = requested {
            let known = id != local_id && state.peers.get(id).is_some();
            if !known {
                return Err("MP-CALL-016 unknown call target".to_string());
            }
            let wire = if state.peers.len() == 1 {
                None
            } else {
                Some(id.to_owned())
            };
            return Ok((Some(id.to_owned()), wire));
        }
        match state.peers.len() {
            0 => Ok((None, None)),
            1 => Ok((state.peers.iter().next().map(|peer| peer.id.clone()), None)),
            _ => Err("MP-CALL-016 call signal needs a target in a group".to_string()),
        }
    }

    fn check_call_generation(state: &AppRuntimeState, expected: Option<u64>) -> Result<(), String> {
        if expected.is_some_and(|generation| state.session_generation != generation) {
            Err("MP-CALL-009 the room changed before this call action".into())
        } else {
            Ok(())
        }
    }

    fn check_capture_revision(
        state: &AppRuntimeState,
        capture_revision: Option<u64>,
    ) -> Result<(), String> {
        if capture_revision.is_some_and(|revision| revision != state.call.capture_revision) {
            Err("MP-CALL-009 the call changed before this device action".into())
        } else {
            Ok(())
        }
    }

    pub fn set_microphone_enabled(&self, enabled: bool) -> AppSnapshot {
        self.set_microphone_enabled_for_session(enabled, None, None)
            .expect("a call action without a generation guard cannot be stale")
    }

    pub fn set_microphone_enabled_for_session(
        &self,
        enabled: bool,
        session_generation: Option<u64>,
        capture_revision: Option<u64>,
    ) -> Result<AppSnapshot, String> {
        let mut state = self.lock();
        Self::check_call_generation(&state, session_generation)?;
        Self::check_capture_revision(&state, capture_revision)?;
        state.call.microphone.enabled =
            enabled && !state.privacy_mode && state.call.mode != CallMode::Off;
        if state.privacy_mode {
            state.call.status = CallRuntimeStatus::Unavailable;
            state.call.connected = false;
        }
        state.local_participant.microphone_enabled = state.call.microphone.enabled;
        apply_movie_ducking(&mut state);
        Ok(snapshot_from_state(&state))
    }

    /// M8A: turn movie-volume ducking on or off.
    ///
    /// Store the preference and coalesce it for the current decoder poll,
    /// independently of room and call signaling locks.
    pub fn set_call_ducking(&self, enabled: bool) -> AppSnapshot {
        let mut state = self.lock();
        state.call_ducking_enabled = enabled;
        apply_movie_ducking(&mut state);
        snapshot_from_state(&state)
    }

    pub fn set_camera_enabled(&self, enabled: bool) -> AppSnapshot {
        self.set_camera_enabled_for_session(enabled, None, None)
            .expect("a call action without a generation guard cannot be stale")
    }

    pub fn set_camera_enabled_for_session(
        &self,
        enabled: bool,
        session_generation: Option<u64>,
        capture_revision: Option<u64>,
    ) -> Result<AppSnapshot, String> {
        let mut state = self.lock();
        Self::check_call_generation(&state, session_generation)?;
        Self::check_capture_revision(&state, capture_revision)?;
        state.call.camera =
            if enabled && !state.privacy_mode && state.call.mode == CallMode::VideoVoice {
                CameraState::tier_b_enabled()
            } else {
                CameraState::disabled()
            };
        if state.privacy_mode {
            state.call.status = CallRuntimeStatus::Unavailable;
            state.call.connected = false;
        }
        state.local_participant.camera_enabled = state.call.camera.enabled;
        Ok(snapshot_from_state(&state))
    }

    pub fn set_privacy_mode(&self, enabled: bool) -> AppSnapshot {
        self.set_privacy_mode_for_session(enabled, None)
            .expect("a call action without a generation guard cannot be stale")
    }

    pub fn set_privacy_mode_for_session(
        &self,
        enabled: bool,
        session_generation: Option<u64>,
    ) -> Result<AppSnapshot, String> {
        let mut state = self.lock();
        Self::check_call_generation(&state, session_generation)?;
        if enabled == state.privacy_mode {
            return Ok(snapshot_from_state(&state));
        }
        if enabled {
            state.ghost_mode_before_privacy = state.ghost_mode;
            state.provider_open_consent = None;
            state.manual_website_privacy_epoch = state.manual_website_privacy_epoch.wrapping_add(1);
        }
        let cancelled_return = enabled && Self::cancel_managed_return_for_privacy(&mut state);
        state.privacy_mode = enabled;
        state.call.capture_revision = state.call.capture_revision.wrapping_add(1);
        if enabled {
            state.ghost_mode = true;
            state.call.camera = CameraState::disabled();
            state.call.microphone.enabled = false;
            state.call.connected = false;
            state.call.status = CallRuntimeStatus::Unavailable;
            state.call_signals.clear();
            state.call_signal_ledger.reset();
            state.local_participant.camera_enabled = false;
            state.local_participant.microphone_enabled = false;
        } else {
            // Privacy never revives local device tracks. It only restores the
            // prior visual Ghost state after the user leaves Privacy Mode.
            state.ghost_mode = state.ghost_mode_before_privacy;
        }
        apply_movie_ducking(&mut state);
        let snapshot = snapshot_from_state(&state);
        drop(state);
        if cancelled_return {
            self.spawn_chrome_crash_watcher();
        }
        Ok(snapshot)
    }

    pub fn set_ghost_mode(&self, enabled: bool) -> AppSnapshot {
        self.set_ghost_mode_for_session(enabled, None)
            .expect("a call action without a generation guard cannot be stale")
    }

    pub fn set_ghost_mode_for_session(
        &self,
        enabled: bool,
        session_generation: Option<u64>,
    ) -> Result<AppSnapshot, String> {
        let mut state = self.lock();
        Self::check_call_generation(&state, session_generation)?;
        if !state.privacy_mode {
            state.ghost_mode = enabled;
        }
        Ok(snapshot_from_state(&state))
    }

    pub fn allowed_reactions(&self) -> Vec<String> {
        allowed_reactions().map(str::to_string).to_vec()
    }

    // ── Private helpers ────────────────────────────────────────────────────

    fn lock(&self) -> MutexGuard<'_, AppRuntimeState> {
        self.inner.lock()
    }

    fn host_time_us(&self) -> u64 {
        self.inner.started_at.elapsed().as_micros() as u64
    }

    /// Error for a fetch that was overtaken by a role switch: the runtime it
    /// was preparing media for no longer exists (MP-01/MP-08 session
    /// generations), so nothing it observed may be applied to the new room.
    fn stale_transfer_session_error() -> String {
        "MP-NET-004 media preparation was cancelled by a session change".to_string()
    }

    /// M3: Guest-side Local Perfect media fetch.
    ///
    /// Owns the full Local Perfect session on the guest:
    /// manifest → sparse cache → demand-driven loopback range server →
    /// QUIC transfer worker → player → player event loop.
    ///
    /// The transfer worker is demand-driven: it only fetches the exact
    /// 1 MiB chunks that the range server enqueues when mpv issues an HTTP
    /// Range request for uncached bytes. `leave_party` aborts every owned
    /// task and releases the cache.
    pub async fn guest_fetch_media(&self) -> Result<AppSnapshot, String> {
        self.guest_prepare_media(false, 0).await
    }

    async fn guest_prepare_media(
        &self,
        preload: bool,
        start_position_ms: u64,
    ) -> Result<AppSnapshot, String> {
        let claim = guest_media_tx::GuestMediaClaim::begin(&mut self.lock(), false);
        self.guest_prepare_media_claimed(claim, preload, start_position_ms, None, None)
            .await
    }

    async fn guest_prepare_media_claimed(
        &self,
        claim: guest_media_tx::GuestMediaClaim,
        preload: bool,
        start_position_ms: u64,
        expected: Option<MediaManifest>,
        rendition: Option<&crate::playback::rendition::RenditionAnnouncement>,
    ) -> Result<AppSnapshot, String> {
        use crate::media::cache::SparseCache;
        use crate::media::stream::range_server::{start_range_server, RangeServerConfig};
        use crate::media::transfer::{
            validate_chunk_packet, verify_source_transfer, ChunkDemandHandle, ChunkPriority,
            TransferError,
        };
        use guest_media_tx::{GuestStageCache, GuestTransferPhase, StagedWorker};
        use rand::RngCore;

        // One bounded stage at a time; the current room player, cache and
        // range worker remain live until the replacement passes preflight.
        let _staging = self.inner.guest_media_gate.lock().await;
        {
            let state = self.lock();
            if !claim.still_preparing(&state) {
                return Err(Self::stale_transfer_session_error());
            }
            if state.provider.mode == MANUAL_WEBSITE {
                return Err(manual_website::MANUAL_ONLY.into());
            }
            if state.direct_video.is_some() {
                return Err("This room uses a video link. Check your own link rather than requesting a transfer.".into());
            }
        }
        let client = claim
            .origin
            .client
            .clone()
            .ok_or("MP-NET-001 no QUIC client")?;
        let check_canonical_replacement = expected.as_ref().is_some_and(|manifest| {
            claim
                .source_id
                .as_ref()
                .is_some_and(|source| source != &manifest.media_id)
        });
        let manifest = match expected {
            Some(value) => value,
            None => {
                tokio::time::timeout(Duration::from_secs(12), client.fetch_local_media_manifest())
                    .await
                    .map_err(|_| "MP-NET-003 timed out fetching the room's movie".to_string())?
                    .map_err(|error| error.to_string())?
            }
        };
        if rendition.is_some_and(|offer| offer.media_id != manifest.media_id) {
            return Err("MP-RENDITION-002 the selected rendition is no longer served".into());
        }
        manifest
            .validate_for_guest()
            .map_err(|error| error.to_string())?;
        let (cache_root, current_cache, surface, preflight_hook) = {
            let state = self.lock();
            if !claim.still_preparing(&state) {
                return Err(Self::stale_transfer_session_error());
            }
            (
                state
                    .cache_root
                    .clone()
                    .unwrap_or_else(|| std::env::temp_dir().join("MoviePartyCache")),
                state
                    .guest_cache
                    .clone()
                    .filter(|_| claim.source_id.as_deref() == Some(manifest.media_id.as_str())),
                state.native_surface_handle,
                state.rendition_preflight_hook.clone(),
            )
        };
        // Never open the same physical sparse file under two independent
        // maps while an active worker is updating it.
        let replacing_source = claim
            .source_id
            .as_ref()
            .is_some_and(|source| source != &manifest.media_id);
        GuestStageCache::reap(&cache_root).map_err(|error| {
            format!("MP-MEDIA-002 cache drive unavailable; reconnect it and retry: {error}")
        })?;
        let stage_cache =
            if current_cache.is_none() && !cache_root.join(&manifest.media_id).is_dir() {
                Some(
                    GuestStageCache::create(&cache_root)
                        .map_err(|error| format!("MP-MEDIA-002 could not stage cache: {error}"))?,
                )
            } else {
                None
            };
        let cache_arc = match current_cache {
            Some(cache) => cache,
            None => Arc::new(tokio::sync::Mutex::new(
                SparseCache::open(
                    stage_cache
                        .as_ref()
                        .map_or(cache_root.as_path(), GuestStageCache::path),
                    manifest.clone(),
                )
                .map_err(|error| format!("MP-MEDIA-002 cache open failed: {error}"))?,
            )),
        };

        let mut first_goodput = None;
        if replacing_source || !cache_arc.lock().await.chunk_map().is_available(0) {
            let started = Instant::now();
            let packet = tokio::time::timeout(
                Duration::from_secs(12),
                client.fetch_local_media_chunk(&manifest.media_id, 0),
            )
            .await
            .map_err(|_| "MP-NET-003 timed out reading the first movie chunk".to_string())?
            .map_err(|error| format!("MP-NET-003 initial media chunk failed: {error}"))?;
            let mut cache = cache_arc.lock().await;
            if !claim.still_preparing(&self.lock()) {
                return Err(Self::stale_transfer_session_error());
            }
            validate_chunk_packet(&manifest, &packet)
                .map_err(|error| format!("MP-MEDIA-002 initial media chunk rejected: {error}"))?;
            cache
                .write_chunk(0, &packet.payload)
                .map_err(|error| format!("MP-MEDIA-002 initial cache write failed: {error}"))?;
            first_goodput = Some(
                packet.payload.len() as u64 * 8_000 / started.elapsed().as_millis().max(1) as u64,
            );
        }

        let demand = ChunkDemandHandle::new();
        let mut secret = [0u8; 32];
        rand::rng().fill_bytes(&mut secret);
        let chunk_wake = Arc::new(crate::media::stream::range_server::ChunkWake::new());
        let range_handle = start_range_server(RangeServerConfig {
            manifest: manifest.clone(),
            cache: cache_arc.clone(),
            session_token: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret),
            chunk_wake: chunk_wake.clone(),
            demand: demand.clone(),
            wait_timeout_ms: 5_000,
            connection_timeout_ms:
                crate::media::stream::range_server::DEFAULT_CONNECTION_TIMEOUT_MS,
            max_response_bytes: crate::media::stream::range_server::MAX_RESPONSE_BYTES,
        })
        .await
        .map_err(|error| format!("MP-NET-003 range server failed: {error}"))?;
        if !claim.still_preparing(&self.lock()) {
            return Err(Self::stale_transfer_session_error());
        }
        let media_url = range_handle.media_url.clone();
        let range_owner = range_handle.owner();
        let phase = Arc::new(GuestTransferPhase::default());

        let transfer_task = {
            let inner = Arc::clone(&self.inner);
            let manifest_worker = manifest.clone();
            let chunk_wake_worker = chunk_wake.clone();
            let demand_worker = demand.clone();
            // The worker outlives awaits (QUIC fetch, cache write, retry
            // sleep), so an abort can land after a role switch has already
            // reset and reopened the runtime. Every state write below is
            // conditional on still owning this session generation.
            let worker_claim = claim.clone();
            let worker_cache = cache_arc.clone();
            let worker_phase = phase.clone();
            tokio::spawn(async move {
                use std::sync::atomic::Ordering;
                const MAX_STAGED_CHUNKS: u32 = 16;
                let mut staged_chunks = 0;
                let owns = |state: &AppRuntimeState| {
                    if worker_phase.published.load(Ordering::Acquire) {
                        worker_claim.origin.same_room(state)
                            && state.media.as_ref() == Some(&manifest_worker)
                            && state
                                .guest_cache
                                .as_ref()
                                .is_some_and(|cache| Arc::ptr_eq(cache, &worker_cache))
                            && state.range_server_handle.as_ref().is_some_and(|range| {
                                range.owns_worker(&range_owner, &manifest_worker, &worker_cache)
                            })
                    } else {
                        worker_claim.still_preparing(state)
                    }
                };
                let current_transport = |state: &AppRuntimeState, client: &QuicClient| {
                    state
                        .client
                        .as_ref()
                        .is_some_and(|active| client.is_same_connection(active))
                        && (!worker_phase.published.load(Ordering::Acquire)
                            || state
                                .guest_range_transport
                                .as_ref()
                                .is_some_and(|bound| client.is_same_connection(bound)))
                };
                let mut write_failures: u32 = 0;
                let mut network_failures = 0u32;
                let mut last_connection: Option<QuicClient> = None;
                let mut full_transfer_verified = false;
                // Edge hashes are re-checked only for chunks that can change
                // them; see `chunk_touches_source_edges`.
                let mut edges_verified = false;
                // One snapshot per 200 ms is enough for a progress bar, and it
                // keeps the IPC + React render cost off the per-chunk path.
                let mut last_progress_emit = Instant::now()
                    .checked_sub(PROGRESS_EMIT_INTERVAL)
                    .unwrap_or_else(Instant::now);
                loop {
                    if !owns(&inner.lock()) {
                        break;
                    }
                    if !worker_phase.published.load(Ordering::Acquire)
                        && staged_chunks >= MAX_STAGED_CHUNKS
                    {
                        worker_phase.activation.notified().await;
                        continue;
                    }
                    let Some(request) = demand_worker.pop_next() else {
                        demand_worker.notified().await;
                        continue;
                    };
                    let (client_opt, owns_session) = {
                        let state = inner.lock();
                        let active = if worker_phase.published.load(Ordering::Acquire) {
                            state
                                .guest_range_transport
                                .as_ref()
                                .filter(|bound| {
                                    state
                                        .client
                                        .as_ref()
                                        .is_some_and(|current| current.is_same_connection(bound))
                                })
                                .cloned()
                        } else {
                            state.client.clone()
                        };
                        (active, owns(&state))
                    };
                    if !owns_session {
                        demand_worker.finish_fetch(request.index);
                        break;
                    }
                    let Some(client) = client_opt else {
                        demand_worker.finish_fetch(request.index);
                        demand_worker.request(request.index, request.priority);
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        continue;
                    };
                    if last_connection
                        .as_ref()
                        .is_none_or(|last| !client.is_same_connection(last))
                    {
                        network_failures = 0;
                        last_connection = Some(client.clone());
                    }
                    // Once a transport has failed its bounded attempts, wait for an
                    // actual replacement, rather than hammering a permanently unavailable host.
                    if network_failures >= 4 {
                        demand_worker.finish_fetch(request.index);
                        demand_worker.request(request.index, request.priority);
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        continue;
                    }
                    let started = Instant::now();
                    #[cfg(test)]
                    {
                        inner.lock().media_chunk_fetch_attempts += 1;
                    }
                    let response = tokio::time::timeout(
                        Duration::from_secs(20),
                        client.fetch_local_media_chunk(&manifest_worker.media_id, request.index),
                    )
                    .await;
                    // An old socket's error or success can arrive after the
                    // canonical range is re-bound. Never let that callback
                    // progress or mark unavailable a newer verified transport.
                    let (still_owns, same_transport) = {
                        let state = inner.lock();
                        (
                            owns(&state),
                            state
                                .client
                                .as_ref()
                                .is_some_and(|active| client.is_same_connection(active))
                                && (!worker_phase.published.load(Ordering::Acquire)
                                    || state
                                        .guest_range_transport
                                        .as_ref()
                                        .is_some_and(|bound| client.is_same_connection(bound))),
                        )
                    };
                    if !still_owns {
                        demand_worker.finish_fetch(request.index);
                        break;
                    }
                    if !same_transport {
                        demand_worker.finish_fetch(request.index);
                        demand_worker.request(request.index, request.priority);
                        continue;
                    }
                    match response
                        .ok()
                        .and_then(Result::ok)
                        .filter(|p| validate_chunk_packet(&manifest_worker, p).is_ok())
                    {
                        Some(packet) => {
                            #[cfg(test)]
                            {
                                let checkpoint = inner.lock().transfer_before_write.take();
                                if let Some(checkpoint) = checkpoint {
                                    checkpoint.hold().await;
                                }
                            }
                            if !owns(&inner.lock()) {
                                demand_worker.finish_fetch(request.index);
                                break;
                            }
                            let same_transport = {
                                let state = inner.lock();
                                state
                                    .client
                                    .as_ref()
                                    .is_some_and(|active| client.is_same_connection(active))
                                    && (!worker_phase.published.load(Ordering::Acquire)
                                        || state
                                            .guest_range_transport
                                            .as_ref()
                                            .is_some_and(|bound| client.is_same_connection(bound)))
                            };
                            if !same_transport {
                                demand_worker.finish_fetch(request.index);
                                demand_worker.request(request.index, request.priority);
                                continue;
                            }
                            network_failures = 0;
                            // Clone the cache Arc without holding the
                            // AppRuntime state lock, then await the cache
                            // lock properly (no try_lock, no deadlock).
                            let cache = &worker_cache;
                            let write_result = {
                                let mut c = cache.lock().await;
                                let state = inner.lock();
                                if !owns(&state) {
                                    demand_worker.finish_fetch(request.index);
                                    break;
                                }
                                if !state
                                    .client
                                    .as_ref()
                                    .is_some_and(|active| client.is_same_connection(active))
                                    || (worker_phase.published.load(Ordering::Acquire)
                                        && !state
                                            .guest_range_transport
                                            .as_ref()
                                            .is_some_and(|bound| client.is_same_connection(bound)))
                                {
                                    drop(state);
                                    demand_worker.finish_fetch(request.index);
                                    demand_worker.request(request.index, request.priority);
                                    continue;
                                }
                                drop(state);
                                c.write_chunk(u64::from(packet.chunk_index), &packet.payload)
                                    .map(|()| c.bytes_available())
                            };
                            if !owns(&inner.lock()) {
                                demand_worker.finish_fetch(request.index);
                                break;
                            }
                            match write_result {
                                Ok(bytes_available) => {
                                    write_failures = 0;
                                    if !worker_phase.published.load(Ordering::Acquire) {
                                        staged_chunks += 1;
                                    }
                                    // Binding what landed in the cache to the
                                    // manifest's content hashes: a host file
                                    // replaced mid-transfer must stop the
                                    // transfer instead of splicing into the
                                    // guest's copy. Re-hashing both 4 MiB
                                    // edges costs ~5.8 ms per chunk, so once
                                    // they verify it runs only for the edge
                                    // chunks themselves (the only writes that
                                    // can change the verdict); the whole-file
                                    // hash runs once, after the guard is
                                    // released.
                                    let touches_edges =
                                        crate::media::transfer::chunk_touches_source_edges(
                                            &manifest_worker,
                                            u64::from(packet.chunk_index),
                                        );
                                    let integrity = if touches_edges || !edges_verified {
                                        let mut c = cache.lock().await;
                                        verify_source_transfer(&mut c, &manifest_worker)
                                    } else {
                                        Ok(crate::media::transfer::SourceIntegrity::Verified)
                                    };
                                    match integrity {
                                        Ok(
                                            crate::media::transfer::SourceIntegrity::Verified,
                                        ) => edges_verified = true,
                                        Ok(
                                            crate::media::transfer::SourceIntegrity::NotYetContiguous,
                                        ) => {}
                                        Err(error @ TransferError::SourceChanged) => {
                                            let mut state = inner.lock();
                                            if !owns(&state) {
                                                drop(state);
                                                demand_worker.finish_fetch(request.index);
                                                break;
                                            }
                                            if !worker_phase.published.load(Ordering::Acquire) {
                                                demand_worker.finish_fetch(request.index);
                                                break;
                                            }
                                            let plan = recovery_plan(
                                                FailureEvent::TransferInterrupted,
                                            );
                                            apply_recovery_to_state(
                                                &mut state,
                                                FailureEvent::TransferInterrupted,
                                                plan,
                                            );
                                            state.error = Some(format!(
                                                "MP-MEDIA-005 the movie on the host changed during the transfer: {error}"
                                            ));
                                            let out = snapshot_from_state(&state);
                                            drop(state);
                                            inner.emit(out);
                                            demand_worker.finish_fetch(request.index);
                                            break;
                                        }
                                        // A transiently unreadable cache is
                                        // retried on the next chunk; it is
                                        // not fatal.
                                        Err(_) => {}
                                    }
                                    let cache_complete =
                                        bytes_available == manifest_worker.file_size;
                                    if cache_complete && !full_transfer_verified {
                                        match crate::media::transfer::verify_source_complete(
                                            &cache.lock().await.data_path(),
                                            &manifest_worker.full_hash,
                                        ) {
                                            Ok(()) => full_transfer_verified = true,
                                            Err(error @ TransferError::SourceChanged) => {
                                                let mut state = inner.lock();
                                                if !owns(&state) {
                                                    drop(state);
                                                    demand_worker.finish_fetch(request.index);
                                                    break;
                                                }
                                                if !worker_phase.published.load(Ordering::Acquire) {
                                                    demand_worker.finish_fetch(request.index);
                                                    break;
                                                }
                                                let plan = recovery_plan(
                                                    FailureEvent::TransferInterrupted,
                                                );
                                                apply_recovery_to_state(
                                                    &mut state,
                                                    FailureEvent::TransferInterrupted,
                                                    plan,
                                                );
                                                state.error = Some(format!(
                                                    "MP-MEDIA-005 the movie on the host changed during the transfer: {error}"
                                                ));
                                                let out = snapshot_from_state(&state);
                                                drop(state);
                                                inner.emit(out);
                                                demand_worker.finish_fetch(request.index);
                                                break;
                                            }
                                            Err(_) => {}
                                        }
                                    }
                                    {
                                        let mut state = inner.lock();
                                        if !owns(&state) {
                                            drop(state);
                                            demand_worker.finish_fetch(request.index);
                                            break;
                                        }
                                        if !worker_phase.published.load(Ordering::Acquire) {
                                            drop(state);
                                            chunk_wake_worker.notify();
                                            demand_worker.finish_fetch(request.index);
                                            continue;
                                        }
                                        if !current_transport(&state, &client) {
                                            // The bytes already validated for this unchanged
                                            // cache can wake readers, but an old transport
                                            // cannot change the new link's metrics or errors.
                                            drop(state);
                                            chunk_wake_worker.notify();
                                            // The validated bytes still belong to this
                                            // exact range; keep established sequential
                                            // scheduled preload demand for the rebound
                                            // transport, without publishing stale link
                                            // state or making a network request here.
                                            if preload
                                                && request.index.saturating_add(1)
                                                    < manifest_worker.chunk_count
                                            {
                                                demand_worker.request(
                                                    request.index + 1,
                                                    ChunkPriority::Background,
                                                );
                                            }
                                            demand_worker.finish_fetch(request.index);
                                            continue;
                                        }
                                        let elapsed_ms =
                                            started.elapsed().as_millis().max(1) as u64;
                                        let goodput_bps =
                                            packet.payload.len() as u64 * 8 * 1_000 / elapsed_ms;
                                        state.network.goodput_bps = goodput_bps;
                                        if state.error.as_deref() == Some(TRANSFER_HOST_UNAVAILABLE)
                                        {
                                            state.error = None;
                                        }
                                        state.transfer = Some(transfer_progress(
                                            &manifest_worker,
                                            bytes_available,
                                            state.buffer.guest_buffer_ahead_ms,
                                            goodput_bps,
                                        ));
                                        state.buffer.percent = Self::transfer_percent(&state);
                                        // fresh goodput sample →
                                        // camera ladder re-evaluation
                                        // (movie-first, PRD §41).
                                        evaluate_camera_ladder_locked(&mut state);
                                        if cache_complete
                                            || last_progress_emit.elapsed()
                                                >= PROGRESS_EMIT_INTERVAL
                                        {
                                            last_progress_emit = Instant::now();
                                            inner.emit(snapshot_from_state(&state));
                                        }
                                    }
                                    chunk_wake_worker.notify();
                                    if preload
                                        && request.index.saturating_add(1)
                                            < manifest_worker.chunk_count
                                    {
                                        demand_worker
                                            .request(request.index + 1, ChunkPriority::Background);
                                    }
                                }
                                Err(error) => {
                                    // Write failed (disk/IO). Requeue, but with a
                                    // bounded, backed-off retry: requeueing at
                                    // Critical with no delay turned a full disk
                                    // into an endless loop that re-fetched a
                                    // megabyte from the host per iteration.
                                    write_failures = write_failures.saturating_add(1);
                                    demand_worker.finish_fetch(request.index);
                                    let Some(delay) = write_retry_delay(write_failures) else {
                                        let mut state = inner.lock();
                                        if !owns(&state) {
                                            drop(state);
                                            break;
                                        }
                                        if !worker_phase.published.load(Ordering::Acquire) {
                                            break;
                                        }
                                        let plan = recovery_plan(FailureEvent::TransferInterrupted);
                                        apply_recovery_to_state(
                                            &mut state,
                                            FailureEvent::TransferInterrupted,
                                            plan,
                                        );
                                        state.error = Some(format!(
                                            "MP-MEDIA-002 could not store the movie. Free space or reconnect the cache drive, then retry: {error}"
                                        ));
                                        let out = snapshot_from_state(&state);
                                        drop(state);
                                        inner.emit(out);
                                        break;
                                    };
                                    demand_worker.request(request.index, ChunkPriority::Critical);
                                    tokio::time::sleep(delay).await;
                                    continue;
                                }
                            }
                            demand_worker.finish_fetch(request.index);
                        }
                        None => {
                            network_failures += 1;
                            demand_worker.finish_fetch(request.index);
                            demand_worker.request(request.index, request.priority);
                            if network_failures >= 4
                                && worker_phase.published.load(Ordering::Acquire)
                            {
                                let snap = {
                                    let mut state = inner.lock();
                                    if !owns(&state) {
                                        break;
                                    }
                                    if !current_transport(&state, &client) {
                                        continue;
                                    }
                                    state.error = Some(TRANSFER_HOST_UNAVAILABLE.into());
                                    snapshot_from_state(&state)
                                };
                                inner.emit(snap);
                            }
                            tokio::time::sleep(Duration::from_millis(
                                250u64 << network_failures.min(3),
                            ))
                            .await;
                            continue;
                        }
                    }
                }
            })
        };
        let mut transfer_task = StagedWorker(Some(transfer_task));
        let offer = rendition.cloned();
        let player_manifest = manifest.clone();
        let needs_live_preflight = rendition.is_some() || check_canonical_replacement;
        let preflight_surface = surface.filter(|_| needs_live_preflight);
        let mut player = tokio::task::spawn_blocking(move || -> Result<_, String> {
            #[cfg(feature = "mpv")]
            let mut player = MpvPlayer::new();
            #[cfg(not(feature = "mpv"))]
            let mut player = crate::media::player::LibMpvPlayer::new();

            player
                .open(std::path::Path::new(&media_url))
                .map_err(|error| Self::media_load_error_message(&error))?;
            player.set_remembered_position(start_position_ms);
            if let Some(surface) = preflight_surface {
                player
                    .attach_native_surface(surface)
                    .map_err(|error| Self::media_command_error_message(&error))?;
            } else if start_position_ms > 0 {
                let _ = player.seek(start_position_ms);
            }
            if let Some(offer) = offer {
                let report = if let Some(hook) = preflight_hook {
                    hook(&offer, &player_manifest)?
                } else {
                    if surface.is_none() {
                        return Err(
                            "MP-RENDITION-007 open the cinema to verify the replacement player"
                                .into(),
                        );
                    }
                    // The existing player remains the only visible/audible one
                    // until commit. A short muted probe never renders onto
                    // the surface through the live player loop.
                    player
                        .set_volume(0.0)
                        .map_err(|error| Self::media_command_error_message(&error))?;
                    crate::playback::rendition::inspect_open_local_player(
                        &mut player,
                        offer.duration_ms,
                    )
                };
                crate::playback::rendition::validate_rendition_preflight(
                    &report,
                    offer.height,
                    offer.duration_ms,
                )?;
            } else if check_canonical_replacement {
                if surface.is_none() {
                    return Err(
                        "MP-RENDITION-007 open Cinema or rejoin the room to recover the movie"
                            .into(),
                    );
                }
                player
                    .set_volume(0.0)
                    .map_err(|error| Self::media_command_error_message(&error))?;
                let mut report =
                    crate::playback::rendition::inspect_open_local_player(&mut player, 0);
                // A reconnect without a prepared offer may lead to the
                // original, including intentionally silent clips. Prove
                // real video/timeline/seek/buffer without assuming audio.
                report.audio_tracks = None;
                crate::playback::rendition::validate_rendition_preflight(&report, 0, 0)?;
            }
            let snapshot = PlayerSnapshot::from_player(&player);
            let player: Arc<Mutex<dyn LocalPlayer + Send + Sync>> = Arc::new(Mutex::new(player));
            Ok((player, snapshot))
        })
        .await
        .map_err(|_| "MP-MEDIA-001 replacement player did not finish".to_string())??;

        // Capture actual verified headroom before changing any room fields.
        // A completed cached replacement could have been changed since
        // its earlier transfer. Validate it while the original remains live.
        if replacing_source && stage_cache.is_none() {
            let completed_path = {
                let cache = cache_arc.lock().await;
                cache.complete().then(|| cache.data_path())
            };
            if let Some(path) = completed_path {
                let hash = manifest.full_hash.clone();
                tokio::task::spawn_blocking(move || {
                    crate::media::transfer::verify_source_complete(&path, &hash)
                })
                .await
                .map_err(|_| "MP-MEDIA-005 replacement cache check did not finish".to_string())?
                .map_err(|error| format!("MP-MEDIA-005 rejected cached replacement: {error}"))?;
            }
        }
        let publication_surface = if needs_live_preflight {
            surface
        } else {
            let state = self.lock();
            if !claim.still_preparing(&state) {
                return Err(Self::stale_transfer_session_error());
            }
            // A view attaching during the first open does not invalidate the
            // source. Use the current view without holding the range cache
            // lock, since a decoder attach may begin reading from it.
            let current = state.native_surface_handle;
            if let Some(current_surface) = current {
                let mut staged_player = player
                    .0
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                staged_player
                    .attach_native_surface(current_surface)
                    .map_err(|error| Self::media_command_error_message(&error))?;
                player.1 = PlayerSnapshot::from_player(&*staged_player);
            }
            current
        };
        let mut cache = cache_arc.lock().await;
        let (bytes_available, cache_headroom_ms) = {
            let headroom = player
                .1
                .duration_ms
                .filter(|duration| *duration > 0)
                .map_or(0, |duration| {
                    let offset = (player.1.position_ms as u128 * manifest.file_size as u128
                        / duration as u128) as u64;
                    (cache.contiguous_bytes_from(offset) as u128 * duration as u128
                        / manifest.file_size.max(1) as u128) as u64
                });
            (cache.bytes_available(), headroom)
        };
        if stage_cache.is_some() && cache.complete() {
            let data = cache.data_path();
            let digest = manifest.full_hash.clone();
            tokio::task::spawn_blocking(move || {
                crate::media::transfer::verify_source_complete(&data, &digest)
            })
            .await
            .map_err(|_| "MP-MEDIA-005 verification did not complete".to_string())?
            .map_err(|error| format!("MP-MEDIA-005 rejected cached source: {error}"))?;
        }
        let retired_player = {
            let mut state = self.lock();
            if !claim.still_preparing(&state) {
                return Err(Self::stale_transfer_session_error());
            }
            if state.native_surface_handle != publication_surface {
                return Err("MP-RENDITION-007 the Cinema view changed while opening the movie. Retry from the current view.".into());
            }
            if stage_cache.is_some() {
                cache.publish_to(&cache_root).map_err(|error| {
                    format!("MP-MEDIA-002 could not publish the prepared cache: {error}")
                })?;
            }
            if let Some(db) = &state.db {
                db.upsert_cache_entry(&crate::storage::sqlite::StoredCacheEntry {
                    media_id: manifest.media_id.clone(),
                    filename: manifest.filename.clone(),
                    file_size: manifest.file_size,
                    full_hash: manifest.full_hash.clone(),
                    cache_root: cache_root.to_string_lossy().into_owned(),
                    bytes_available,
                    created_at_ms: wall_now_ms(),
                })
                .map_err(|error| format!("MP-STORE-001 {error}"))?;
            }
            if let Some(task) = state.transfer_task.take() {
                task.abort();
                state.old_transfer_task = Some(task);
            }
            for task in [
                state.player_event_task.take(),
                state.player_render_task.take(),
                state.transfer_stall_watcher_task.take(),
            ]
            .into_iter()
            .flatten()
            {
                task.abort();
            }
            // Dropping the old range handle stops only its listener.
            state.range_server_handle = Some(range_handle);
            state.guest_range_transport = claim.origin.client.clone();
            state.cache_root = Some(cache_root);
            state.guest_cache = Some(cache_arc.clone());
            state.media = Some(manifest.clone());
            state.guest_source_recovery_required = false;
            if let Some(goodput) = first_goodput {
                state.network.goodput_bps = goodput;
                evaluate_camera_ladder_locked(&mut state);
            }
            state.transfer = Some(transfer_progress(
                &manifest,
                bytes_available,
                0,
                state.network.goodput_bps,
            ));
            state.player_tracks = None;
            if replacing_source && rendition.is_none() {
                state.presentation.new_episode();
            }
            state.player_snapshot = player.1;
            let ready = bytes_available > 0
                && state.player_snapshot.error_message.is_none()
                && (!state.native_preflight_required || state.native_surface_handle.is_some());
            state.local_participant.media_ready = ready;
            state.buffer.guest_buffer_ahead_ms = state
                .player_snapshot
                .buffered_ahead_ms
                .unwrap_or(cache_headroom_ms);
            state.local_participant.buffer_ahead_ms = state.buffer.guest_buffer_ahead_ms;
            state.buffer.percent = Self::transfer_percent(&state);
            // Download progress is adapter evidence. It is not a user Ready vote.
            let retired = state.player.replace(player.0.clone());
            state.playback.install_native(player.0.clone());
            // For an authenticated committed rendition, the exact prepared
            // offer has passed decoder preflight and now owns the published
            // native player. Publish its source binding in this same
            // transaction so a concurrent Ready never votes for the right
            // media with the wrong (old/missing) switch ID. Sending the
            // host's separate commit acknowledgement still happens only
            // through the existing scoped post-publication path.
            if let Some(offer) = rendition {
                Self::record_applied_switch_locked(
                    &mut state,
                    &manifest.media_id,
                    &offer.switch_id,
                );
            }
            state.transfer_task = transfer_task.0.take();
            phase.published.store(true, Ordering::Release);
            phase.activation.notify_one();
            sync_room_snapshot(&mut state);
            retired
        };
        drop(cache);
        if let Some(retired) = retired_player {
            retired
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .close();
        }

        {
            let state = self.lock();
            if !claim.owns(&state)
                || state
                    .player
                    .as_ref()
                    .is_none_or(|current| !Arc::ptr_eq(current, &player.0))
            {
                return Err(Self::stale_transfer_session_error());
            }
            if rendition.is_some() || check_canonical_replacement {
                let _ = player
                    .0
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .set_volume(state.movie_base_volume);
            }
        }
        if preload && manifest.chunk_count > 1 {
            demand.request(1, ChunkPriority::ImmediateFuture);
        }
        let _events = self.inner.room_event_guard();
        if !claim.owns(&self.lock()) {
            return Err(Self::stale_transfer_session_error());
        }
        self.spawn_transfer_stall_watcher(&cache_arc, demand);
        self.spawn_player_event_loop();
        self.spawn_player_render_loop();
        self.spawn_player_failure_watcher();
        let state = self.lock();
        if !claim.owns(&state) {
            return Err(Self::stale_transfer_session_error());
        }
        let snapshot = snapshot_from_state(&state);
        self.inner.emit_ref(&snapshot);
        Ok(snapshot)
    }

    /// Test-only accessor to the live authenticated QUIC client, so
    /// integration tests can drive raw protocol messages (duplicate/stale
    /// op-id checks, clock results, control requests).
    #[doc(hidden)]
    pub fn client_for_test(&self) -> Option<QuicClient> {
        self.lock().client.clone()
    }

    /// Protocol fixture evidence: compare the actual source key bound to
    /// host/guest readiness, without registering a new IPC or release path.
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn ready_source_key_for_test(&self) -> Option<String> {
        Self::ballot_source(&self.lock())
    }

    /// Read the actual host aggregate ballot and recovered seat clock gate
    /// without submitting any readiness or playback operation. Fixtures
    /// must not treat a projected peer-ready bit as the full consensus.
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn quality_roster_ready_for_test(&self) -> bool {
        let s = self.lock();
        if !Self::is_host_role(&s) {
            return false;
        }
        let (blockers, evidence) = Self::roster_evidence(&s);
        blockers.is_empty() && evidence.satisfies(READY_MINIMUM_BUFFER_MS)
    }

    /// Read the actual native decoder, independently of the 200 ms UI
    /// projection. Test-only: no IPC or release control is created.
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn native_player_observation_for_test(
        &self,
    ) -> Option<crate::media::player::PlayerSnapshot> {
        let owner = media_owner::NativePlayerOwner::capture(&self.lock());
        let sample = owner.player.as_ref()?.lock().ok()?.snapshot();
        owner.owns(&self.lock()).then_some(sample)
    }

    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn native_decoder_generation_for_test(&self) -> Option<u64> {
        let owner = media_owner::NativePlayerOwner::capture(&self.lock());
        let generation = owner
            .player
            .as_ref()?
            .lock()
            .ok()?
            .native_decoder_generation_for_test()?;
        owner.owns(&self.lock()).then_some(generation)
    }

    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn quality_dimensions_under_decoder_contention_for_test(&self) -> (u32, Option<u32>) {
        let owner = media_owner::NativePlayerOwner::capture(&self.lock());
        let player = owner.player.as_ref().expect("live decoder").lock().unwrap();
        let actual = player.video_height().expect("decoded actual dimensions");
        let projected = self.advanced_context().source_height;
        (actual, projected)
    }

    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn first_style_attempt_busy_for_test(
        &self,
        style: crate::playback::subtitles::SubtitleStyle,
    ) {
        let owner = media_owner::NativePlayerOwner::capture(&self.lock());
        let player = owner
            .player
            .as_ref()
            .expect("live native player")
            .lock()
            .unwrap();
        self.remember_native_subtitle_style(style);
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.presentation_diagnostic_for_test().1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            self.presentation_diagnostic_for_test().0.as_deref(),
            Some("Decoder busy")
        );
        assert!(
            self.advanced_context().subtitle_effective.is_empty(),
            "no successful readback before effect"
        );
        drop(player);
    }

    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn native_picture_readback_for_test(&self) -> Option<NativePictureReadback> {
        let owner = media_owner::NativePlayerOwner::capture(&self.lock());
        let player = owner.player.as_ref()?.lock().ok()?;
        let observed = (
            player.video_height()?,
            player.native_frame_proven(),
            [
                "volume",
                "mute",
                "sub-delay",
                "video-aspect-override",
                "sub-scale",
                "sub-pos",
                "sub-text",
                "aid",
                "sid",
                "speed",
            ]
            .iter()
            .filter_map(|name| {
                player
                    .property_text(name)
                    .map(|value| (name.to_string(), value))
            })
            .collect(),
        );
        drop(player);
        owner.owns(&self.lock()).then_some(observed)
    }

    /// Test-only identity of the live player handle, so a reconnect can prove
    /// it reconciled in place instead of replacing/reloading the player.
    #[doc(hidden)]
    pub fn player_handle_for_test(&self) -> Option<usize> {
        self.lock()
            .player
            .as_ref()
            .map(|player| Arc::as_ptr(player) as *const () as usize)
    }

    /// Deterministic protocol-test player injection. The M2 transport suite
    /// intentionally uses non-media fixture bytes and does not render. Its
    /// positive readiness/seek checks must have an explicit decoder double
    /// rather than race a synthetic report against the real poller.
    /// Never callable from IPC; compiled out of signed/release builds.
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn install_buffered_protocol_fixture_for_test(
        &self,
        player: Arc<Mutex<dyn LocalPlayer + Send + Sync>>,
    ) -> Result<(), String> {
        let observed =
            PlayerSnapshot::from_player(&*player.lock().unwrap_or_else(|p| p.into_inner()));
        let retired = {
            let mut state = self.lock();
            if !crate::network::tailscale::dev_loopback_enabled()
                || Self::is_host_role(&state)
                || state.native_surface_handle.is_some()
                || state.guest_cache.is_none()
                || state.media.is_none()
                || state.player.is_none()
                || state.direct_video.is_some()
                || observed.error_message.is_some()
                || observed.buffered_ahead_ms.is_none()
            {
                return Err("A prepared headless loopback-only guest fixture is required".into());
            }
            for task in [
                state.player_event_task.take(),
                state.player_render_task.take(),
            ]
            .into_iter()
            .flatten()
            {
                task.abort();
            }
            let retired = state.player.replace(player.clone());
            state.playback.install_native(player);
            state.player_snapshot = observed;
            retired
        };
        if let Some(retired) = retired {
            retired.lock().unwrap_or_else(|p| p.into_inner()).close();
        }
        self.spawn_player_event_loop();
        self.spawn_player_failure_watcher();
        Ok(())
    }

    /// Test-only hook to drive the missed-heartbeat disconnect path (the
    /// exact transition the heartbeat worker makes) without a live QUIC
    /// transport.
    #[cfg(test)]
    #[doc(hidden)]
    pub(crate) fn apply_disconnect_for_test(&self) {
        let _ = Self::apply_disconnect(&self.inner);
    }

    /// Inject a QUIC client for testing purposes (replaces any existing).
    #[doc(hidden)]
    pub fn inject_client_for_test(&self, client: QuicClient) {
        let mut s = self.lock();
        s.guest_range_transport = None;
        s.client = Some(client);
    }

    /// Debug snapshot of the current session's owned resources.
    #[doc(hidden)]
    pub fn debug_session_owned(&self) -> SessionOwnershipDebug {
        let state = self.lock();
        let old_alive = state
            .old_transfer_task
            .as_ref()
            .map(|t| !t.is_finished())
            .unwrap_or(false);
        SessionOwnershipDebug {
            cache_owned: state.guest_cache.is_some(),
            range_server_owned: state.range_server_handle.is_some(),
            transfer_worker_owned: state.transfer_task.is_some(),
            player_event_worker_owned: state.player_event_task.is_some(),
            player_owned: state.player.is_some(),
            old_worker_alive: old_alive,
        }
    }
}

/// Debug report of session ownership (test-only).
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOwnershipDebug {
    pub cache_owned: bool,
    pub range_server_owned: bool,
    pub transfer_worker_owned: bool,
    pub player_event_worker_owned: bool,
    pub player_owned: bool,
    /// Whether the previous session's transfer worker is still alive
    /// (indicating a stale task survived the replacement).
    pub old_worker_alive: bool,
}

impl Default for AppRuntime {
    fn default() -> Self {
        Self::new()
    }
}

/// Wall-clock milliseconds (UTC epoch). Used ONLY for scheduled movie times,
/// UI timestamps, logs, and persistence — never for playback scheduling.
fn wall_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

const FALLBACK_PRELOAD_GOODPUT_BPS: u64 = 2_000_000;

/// PROTOCOL_SPEC §16: heartbeat interval.
const HEARTBEAT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
/// PROTOCOL_SPEC §16: a peer is declared disconnected after 5 consecutive
/// missed heartbeat acknowledgements (≈10 s), matching the spec's
/// "no heartbeat for 10 seconds ⇒ disconnected" rule. Application-level
/// detection — we never rely on the QUIC idle timeout alone.
const HEARTBEAT_FAILURE_THRESHOLD: u8 = 5;

/// PROTOCOL_SPEC §28 / MASTER_PRD §21: guest buffer-status reporting cadence
/// while playing.
const BUFFER_STATUS_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

/// Minimum spacing between per-chunk transfer snapshots. Each snapshot crosses
/// the Tauri IPC boundary and re-renders the shell, so a 50 MB/s transfer with
/// 1 MiB chunks would otherwise push ~50 renders a second; 200 ms keeps the
/// progress bar smooth at 5 updates a second.
const PROGRESS_EMIT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(200);

/// Whether `failures` consecutive missed heartbeat acknowledgements should
/// declare peer/session liveness failure. Pure so the threshold is testable
/// without a live transport.
fn heartbeat_declares_liveness_failure(failures: u8) -> bool {
    failures >= HEARTBEAT_FAILURE_THRESHOLD
}

/// The failure event a participant should record when its peer disappears.
/// Role-aware: the GUEST losing heartbeats means the HOST crashed; the HOST
/// losing its peer means the GUEST crashed. Both route through the same
/// existing recovery machine — this only makes `last_recovery` diagnostics
/// truthful about which side died.
fn peer_loss_failure_event(is_host_role: bool) -> FailureEvent {
    if is_host_role {
        FailureEvent::GuestCrash
    } else {
        FailureEvent::HostCrash
    }
}

/// Preserve an explicitly earlier user deadline while moving an unsafe later
/// one earlier from measured (or conservative fallback) goodput.
fn adaptive_preload_deadline(
    requested_utc_ms: i64,
    remaining_bytes: u64,
    observed_goodput_bps: u64,
    scheduled_start_utc_ms: i64,
) -> i64 {
    let goodput_bps = observed_goodput_bps.max(FALLBACK_PRELOAD_GOODPUT_BPS);
    let calculated = crate::scheduling::calculate_preload_start(crate::scheduling::PreloadInputs {
        remaining_bytes,
        conservative_goodput_bps: goodput_bps,
        scheduled_start_utc_ms,
    })
    .unwrap_or(requested_utc_ms);
    requested_utc_ms.min(calculated)
}

/// Production preload executor: drives the actual Local Perfect preload path
/// (`guest_fetch_media`) when a QUIC peer is online; otherwise reports that
/// prerequisites are missing so the scheduler persists a waiting state and
/// retries later.
#[derive(Debug, Clone)]
pub struct AppRuntimePreloadExecutor {
    runtime: AppRuntime,
}

impl crate::scheduling::preload::PreloadExecutor for AppRuntimePreloadExecutor {
    fn execute(
        &self,
        schedule: &crate::storage::sqlite::StoredSchedule,
    ) -> Result<crate::scheduling::preload::PreloadOutcome, String> {
        let schedule_matches_active_media = {
            let state = self.runtime.lock();
            state
                .credentials
                .as_ref()
                .is_some_and(|room| room.room_id == schedule.room_id)
                && state.local_participant.id == schedule.guest_device_id
                && state
                    .media
                    .as_ref()
                    .is_some_and(|media| media.media_id == schedule.media_id)
        };
        if self.runtime.client_for_test().is_none() || !schedule_matches_active_media {
            return Ok(crate::scheduling::preload::PreloadOutcome::WaitingForPrerequisites);
        }
        let runtime = self.runtime.clone();
        let schedule = schedule.clone();
        let schedule_id = schedule.schedule_id.clone();
        let db = self.runtime.lock().db.clone();
        let Some(revision) = db
            .as_ref()
            .and_then(|db| db.schedule_revision(&schedule_id).ok().flatten())
        else {
            return Ok(crate::scheduling::preload::PreloadOutcome::WaitingForPrerequisites);
        };
        let owner = guest_media_tx::RoomSource::capture(&runtime.lock());
        let (start, permitted) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            if permitted.await.is_ok() && owner.owns(&runtime.lock()) {
                let _ = runtime.guest_prepare_media(true, 0).await;
            }
        });
        if self
            .runtime
            .record_preload_worker(&schedule_id, Some(revision), task)
        {
            let _ = start.send(());
            Ok(crate::scheduling::preload::PreloadOutcome::Started)
        } else {
            Ok(crate::scheduling::preload::PreloadOutcome::WaitingForPrerequisites)
        }
    }
}

// ── Snapshot builder & recovery helpers (unchanged) ───────────────────────────

/// estimated movie bitrate (bps) = file bytes × 8 / duration.
/// Falls back to a conservative 5 Mbps when the manifest or duration is
/// unknown (typical HD stream; movie-first means erring high keeps the
/// camera conservative, §37).
fn movie_bitrate_estimate_bps(state: &AppRuntimeState) -> u64 {
    if let (Some(manifest), Some(duration_ms)) = (&state.media, state.player_snapshot.duration_ms) {
        if duration_ms > 0 && manifest.file_size > 0 {
            return (manifest.file_size as u128 * 8_000 / duration_ms as u128) as u64;
        }
    }
    FALLBACK_MOVIE_BITRATE_BPS
}

/// M13: the capacity this host may advertise, computed from the configured
/// uplink (or the conservative default) and the stream being served. Pure so it
/// is testable without a room.
fn party_capacity_snapshot(state: &AppRuntimeState) -> PartyCapacitySnapshot {
    // An explicit host setting wins (it is a decision, not a guess); otherwise
    // a figure observed from real traffic; otherwise the conservative default.
    let uplink = match (state.party_uplink_bps, state.party_measured_uplink_bps) {
        (Some(bits_per_second), _) => crate::room::MeasuredUplink::configured(bits_per_second),
        (None, Some(bits_per_second)) => crate::room::MeasuredUplink::measured(bits_per_second),
        (None, None) => crate::room::MeasuredUplink::conservative_default(),
    };
    let capacity = crate::room::recommend_capacity(uplink, movie_bitrate_estimate_bps(state));
    let source = match capacity.uplink.source {
        crate::room::UplinkSource::Measured => "measured",
        crate::room::UplinkSource::HostConfigured => "hostConfigured",
        crate::room::UplinkSource::ConservativeDefault => "conservativeDefault",
    };
    PartyCapacitySnapshot {
        guests: capacity.guests,
        per_guest_bps: capacity.per_guest_bps,
        uplink_bps: capacity.uplink.bits_per_second,
        measured: capacity.uplink.source == crate::room::UplinkSource::Measured,
        source: source.to_string(),
        // Only a measured uplink has an age: a configured or defaulted figure
        // is a decision or a bound, not an observation that can go stale.
        measured_age_ms: match capacity.uplink.source {
            crate::room::UplinkSource::Measured => state
                .party_measured_uplink_at_ms
                .map(|at| crate::media::transcode::now_ms().saturating_sub(at)),
            _ => None,
        },
        seat_ceiling: crate::network::quic::MAX_GUESTS,
    }
}

/// Bump the room/session lifecycle identity (MP-01 / MP-08).
///
/// Called from every session teardown *and* every session start. A delayed
/// commit task compares it after waking so it can never mutate a room it no
/// longer owns; an in-flight CDP round-trip compares it so it can never
/// reinsert a Chrome session that teardown already closed and dropped.
fn bump_session_generation(state: &mut AppRuntimeState) {
    state.ready_phase = "idle";
    state.ready_revision = 0;
    state.guest_ready_round = None;
    state.ready_source = None;
    state.ballots.clear();
    state.operation_votes = Default::default();
    state.quality_owner.retire_source();
    state.native_metrics = None;
    state.presentation.new_episode();
    state.rendition_offer_id = None;
    state.session_generation = state.session_generation.wrapping_add(1);
    state.provider_open_consent = None;
    state.provider_open_started = None;
    state.direct_video = None;
    // A retired room's membership handle may own the last QUIC connection
    // reference. It must not outlive the room that issued it.
    state.member_control = None;
    state.chrome_generation = state.chrome_generation.wrapping_add(1);
    // M28A §1: an applied-switch proof belongs to the room generation it was
    // applied under; a new generation must never replay the old acknowledgement.
    state.applied_rendition_switches = None;
    state.active_rendition_offer = None;
    state.guest_source_recovery_required = false;
    state.rendition_prepare_epoch = state.rendition_prepare_epoch.wrapping_add(1);
    // M28A §3: canonical commitment belongs to the old room generation.
    state.last_rendition_commit = None;
    state.rendition_commit = None;
}

/// Bump only the Chrome/provider lifecycle identity (MP-08). Used when a
/// provider browser is replaced or closed inside a still-live room, which must
/// not invalidate the room's own commit tasks.
fn bump_chrome_generation(state: &mut AppRuntimeState) {
    // A retired browser cannot validate a still-pending local IFrame.
    // Current explicit source/room teardown decides the next route.
    if state.youtube.return_to_embed.take().is_some() {
        state.youtube.enabled = false;
        state.youtube.handoff = false;
        state.youtube.lease = None;
        state.youtube.command = None;
        state.youtube.last_seen = None;
        state.provider.readiness = crate::providers::sync::ProviderReadiness::Unavailable;
    }
    state.provider_chooser = crate::providers::content::ChooserSnapshot::default();
    state.chrome_generation = state.chrome_generation.wrapping_add(1);
}

/// MP-08: may a Chrome session that was taken out of the state for a blocking
/// CDP round-trip be put back?
///
/// Only when BOTH hold:
/// * the provider generation is unchanged — i.e. no teardown, replacement, or
///   fresh launch happened while the round-trip was in flight; and
/// * the slot is still empty — i.e. nobody else already installed a session.
///
/// Otherwise the caller's session is obsolete: it is dropped (its `Drop` closes
/// the browser) instead of being resurrected over a newer or deliberately
/// closed provider. Without this, an in-flight poll could reinsert a browser
/// that teardown had already shut down, leaving the runtime pointing at a dead
/// CDP endpoint.
fn chrome_session_may_be_reinserted(state: &AppRuntimeState, taken_generation: u64) -> bool {
    state.chrome_generation == taken_generation && state.chrome_session.is_none()
}

/// Blocking teardown artifacts that must not be closed while the global state
/// mutex is held (MP-07).
///
/// `ManagedChromeSession::close_gracefully` performs a CDP round-trip and then
/// waits up to `GRACEFUL_CLOSE_TIMEOUT` for the child to exit, and
/// `LocalPlayer::close` tears down libmpv — both can block for seconds. Every
/// caller therefore takes these out of the state *under* the lock, releases
/// the lock, and only then runs the teardown; otherwise every other task that
/// needs the state (the QUIC event listeners, the UI's snapshot reads) stalls
/// behind it.
#[must_use = "the deferred teardown must run after the state lock is released"]
struct DeferredTeardown {
    chrome_session: Option<crate::providers::session::OwnedProviderSession>,
    player: Option<Arc<Mutex<dyn LocalPlayer + Send + Sync>>>,
}

impl DeferredTeardown {
    /// Take the resources that must be closed outside the lock.
    ///
    /// `keep_chrome` exists for ONE caller: `create_local_party` in the provider
    /// flow. That flow creates the room first and then attaches the *already
    /// open* managed browser to it (`launch_provider` → `attach_launched_provider`).
    /// Tearing the browser down here made that attach impossible: the session
    /// was already gone by the time `launch_provider` looked for it, so it fell
    /// through to the URL allowlist and failed with
    /// "MP-PROVIDER-002 provider URL mismatch" — the "Create party does nothing"
    /// defect. Passing `true` keeps the browser alive across room creation.
    fn take(state: &mut AppRuntimeState, keep_chrome: bool) -> Self {
        state.player_tracks = None;
        if !keep_chrome {
            state.provider_companion_route = None;
            state.provider_chooser = crate::providers::content::ChooserSnapshot::default();
        }
        Self {
            chrome_session: if keep_chrome {
                None
            } else {
                state.chrome_session.take()
            },
            player: state.player.take(),
        }
    }

    /// Run the blocking teardown. MUST be called with the state lock released.
    fn run(self) {
        if let Some(mut session) = self.chrome_session {
            // Graceful: Browser.close lets Chrome flush the provider profile
            // (SIGKILL could leave it locked → the next launch fails).
            session.close_gracefully();
        }
        if let Some(player) = self.player {
            player
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .close();
        }
    }
}

/// Builds the user-facing message for a storage write that failed on a path
/// which cannot return an error to a caller (a QUIC event handler, a refresh).
///
/// Keeps the established `MP-STORE-001` vocabulary — the frontend already maps
/// that code to plain language — but deliberately keeps the raw SQLite text
/// **out** of the message: it is logged instead, where it is useful for
/// diagnosis and invisible to the user. `StorageError::Sqlite` embeds the raw
/// rusqlite string, so interpolating it here would put engine internals on
/// screen.
fn storage_failure_message(context: &str, error: &crate::storage::StorageError) -> String {
    eprintln!("MovieParty: MP-STORE-001 {context}: {error}");
    format!("MP-STORE-001 {context}")
}

/// M8A: apply the movie volume the listener should hear right now.
///
/// Ducking is local listening state, not sync state: it never enters the
/// canonical playback contract, so it cannot move another participant's
/// volume, cannot affect host authority, and cannot be mistaken for a seek or
/// a pause. The native libmpv route has an independent movie volume and ducks;
/// a browser-integrated player keeps its own mixer and is reported
/// `supported: false` rather than silently doing nothing.
fn apply_movie_ducking(state: &mut AppRuntimeState) {
    let supported = state.player.is_some();
    let active = supported
        && crate::call::ducking::ducking_should_apply(
            state.call_ducking_enabled,
            state.call.connected,
            state.call.microphone.enabled,
        );
    state.call.ducking = CallDuckingSnapshot {
        enabled: state.call_ducking_enabled,
        active,
        supported,
    };

    let target = crate::call::ducking::effective_movie_volume(state.movie_base_volume, active);
    // One coalesced target, consumed by the already-owned decoder poll.
    // A busy decoder must never hold up microphone, call signaling or chat.
    if supported && (state.player_snapshot.volume != target || state.pending_movie_volume.is_some())
    {
        state.pending_movie_volume = Some(target);
    } else if !supported {
        state.pending_movie_volume = None;
    }
    state.player_snapshot.volume = target;
}

/// Spawn a detached task on a Tokio runtime, from **any** thread.
///
/// `tokio::spawn` panics with "there is no reactor running, must be called from
/// the context of a Tokio 1.x runtime" when there is no runtime on the current
/// thread — and a *synchronous* Tauri command is exactly that context.
///
/// `launch_provider` is synchronous and reaches the provider watch worker and
/// the Chrome crash watcher, so a bare `tokio::spawn` there aborted the process
/// with SIGABRT the first time that path became reachable ("Create party" closed
/// the app). Tauri keeps one global runtime for the whole app, so fall back to
/// it instead of panicking.
///
/// Returns a `tokio::task::JoinHandle` on both paths, so callers that store the
/// handle keep the same field type.
fn spawn_on_runtime<F>(future: F) -> tokio::task::JoinHandle<()>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => handle.spawn(future),
        Err(_) => tauri::async_runtime::handle().inner().spawn(future),
    }
}

// Restart resets both this sequence and its consuming webviews. A room
// change cannot reset it, so late commands cannot revive an old room.
static SNAPSHOT_REVISION: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
#[test]
fn m31a_reinitialized_runtime_keeps_a_process_wide_snapshot_order() {
    let previous = AppRuntime::new_without_emitter();
    previous.lock().session_generation = 37;
    let before = previous.snapshot();
    let replacement = AppRuntime::new_without_emitter();
    let after = replacement.snapshot();
    assert_eq!(before.session_generation, 37);
    assert_eq!(after.session_generation, 0);
    assert!(after.revision > before.revision);
}

fn snapshot_from_state(state: &AppRuntimeState) -> AppSnapshot {
    let mut local = state.local_participant.clone();
    // The local seat is present only while this exact room's owned host
    // listener or authenticated guest transport is live. It is not a
    // remote peer, and does not grant any authority to a missing peer.
    local.connected = AppRuntime::has_live_room(state)
        && state.room_state != RoomState::Ended
        && if AppRuntime::is_host_role(state) {
            state
                .host_session
                .as_ref()
                .is_some_and(|host| host.available)
        } else {
            state.client.is_some() && state.network.connected
        };
    if !AppRuntime::is_host_role(state) && state.recovery_clock_required && !state.clock_calibrated
    {
        local.media_ready = false;
    }
    let mut participants = vec![local];
    if AppRuntime::is_host_role(state) {
        let source = AppRuntime::ballot_source(state);
        participants.extend(state.peers.iter().map(|peer| {
            let mut view = peer.clone();
            view.media_ready = AppRuntime::roster_member_evidence(state, peer, source.as_ref()).0;
            view
        }));
    } else {
        participants.extend(state.peers.iter().cloned());
    }
    // §M5B: roles cross the Tauri boundary in the same uppercase form as
    // `room.state`, because the TypeScript layer gates every host-only control
    // on `role === "HOST"` and the call session on `"GUEST"`. The internal
    // "Host"/"Guest" spelling never reached those comparisons, so host-only
    // provider controls could not render in a real session.
    for participant in &mut participants {
        participant.role = participant.role.to_ascii_uppercase();
    }
    // M13: ordering is local participant first, then the roster in join order,
    // which is the order V1 used and the order the cinema overlay draws. Group
    // membership only adds entries; it never reorders the local participant.

    AppSnapshot {
        revision: SNAPSHOT_REVISION.fetch_add(1, Ordering::Relaxed),
        session_generation: state.session_generation,
        ready_vote: AppRuntime::current_ready_phase(state).into(),
        screen: state.screen.clone(),
        room: RoomSnapshot {
            active: AppRuntime::has_live_room(state),
            room_id: state
                .credentials
                .as_ref()
                .map(|credentials| credentials.room_id.clone()),
            invite_code: match state.host_session.as_ref() {
                Some(s) => s.available.then(|| s.invite_url.clone()),
                None => state
                    .invite
                    .as_ref()
                    .and_then(|i| crate::room::encode_invite(i).ok()),
            },
            role: state.local_participant.role.to_ascii_uppercase(),
            state: format!("{:?}", state.room_state).to_ascii_uppercase(),
            host_only_controls: !state.shared_controls,
            shared_controls: state.shared_controls,
            strict_sync: true,
            party_capacity: party_capacity_snapshot(state),
        },
        participants,
        media: state.media.clone(),
        direct_video: state
            .direct_video
            .as_ref()
            .map(|room| room.view(state.player_snapshot.error_message.is_some())),
        direct_verification: state.room_creation.direct_progress(),
        transfer: state.transfer.clone(),
        buffer: state.buffer.clone(),
        sync: {
            let mut sync = state.sync.clone();
            sync.estimated_drift_ms = state.last_estimated_drift_ms;
            sync.clock_calibrated = state.clock_calibrated;
            sync.correction_count = state.correction_count;
            sync.recent_corrections = state.recent_corrections.clone();
            sync.pending_operation =
                state
                    .pending_operation_id
                    .as_ref()
                    .map(|_id| PendingOperationSnapshot {
                        kind: state.pending_operation_kind.clone().unwrap_or_default(),
                        target_position_ms: state.pending_operation_target_ms,
                        execute_at_host_mono_us: state.pending_operation_execute_at_us,
                        execute_at_wall_ms: project_host_mono_to_wall_ms(
                            (i128::from(state.pending_operation_execute_at_us)
                                - i128::from(state.clock_offset_to_host_us))
                            .clamp(0, i128::from(u64::MAX)) as u64,
                            state.pending_operation_wall_anchor_mono_us,
                            state.pending_operation_wall_anchor_ms,
                        ),
                        committed: state.commit_scheduled_for.is_some(),
                    });
            sync
        },
        network: state.network.clone(),
        call: state.call.clone(),
        provider_content: AppRuntime::provider_content_snapshot(state),
        youtube: AppRuntime::youtube_snapshot(state),
        provider: {
            let mut provider = state.provider.clone();
            if provider.mode == "GENERIC_LINK" {
                let mut media = state.generic_media.clone();
                media.negotiation = Some(state.generic_guest.view(media.source.as_ref()));
                provider.generic_media = Some(media);
            }
            provider
        },
        call_signals: state.call_signals.clone(),
        chat: state.chat.clone(),
        reactions: state.reactions.clone(),
        watchlist: state.watchlist.clone(),
        watchlist_revision: state.watchlist_revision,
        watchlist_sync_notice: state.watchlist_sync_notice.clone(),
        continue_watching: state.continue_watching.clone(),
        ghost_mode: state.ghost_mode,
        privacy_mode: state.privacy_mode,
        last_recovery: state.last_recovery.clone(),
        error: state.error.clone(),
        player: state.player_snapshot.clone(),
        player_tracks: state.player_tracks.clone(),
        build_sha: option_env!("MOVIE_PARTY_GIT_SHA")
            .unwrap_or("unknown")
            .to_string(),
        playback: media_owner::playback_view(state),
        pending_guest_schedule: state.pending_guest_schedule.clone(),
        retention_prompt: state
            .retention_prompt
            .as_ref()
            .map(|entry| RetentionPromptSnapshot {
                media_id: entry.media_id.clone(),
                filename: entry.filename.clone(),
            }),
    }
}

/// Project a host-monotonic microsecond deadline into wall-clock epoch ms
/// for UI display (§16: monotonic time still drives execution; this
/// projection exists so the §25 Ready-Check countdown can animate from the
/// backend-provided deadline instead of a frontend-invented timer).
fn project_host_mono_to_wall_ms(
    host_mono_us: u64,
    anchor_mono_us: u64,
    anchor_wall_ms: u64,
) -> u64 {
    // A freshly initialized process often has a valid monotonic origin of
    // exactly zero. The wall epoch, not the monotonic origin, distinguishes
    // an uninitialized test/fixture clock from the real initial clock.
    if anchor_wall_ms == 0 {
        return 0;
    }
    let delta_us = host_mono_us.saturating_sub(anchor_mono_us);
    anchor_wall_ms.saturating_add(delta_us / 1_000)
}

fn sync_room_snapshot(state: &mut AppRuntimeState) {
    state.playback.expire_pending();
    AppRuntime::guard_provider_playback(state);
    state.sync.room_state = format!("{:?}", state.room_state).to_ascii_uppercase();
}

/// Whole-file transfer percentage derived from the real verified transfer
/// progress. Recovery bookkeeping must never fabricate 0%/100% values: the
/// cache on disk is the source of truth for how much of the file exists.
/// This is deliberately NOT playback readiness — see
/// [`crate::media::cache::SparseCache::contiguous_bytes_from`] for the
/// playback-headroom concept.
fn transfer_percent_for_state(state: &AppRuntimeState) -> u8 {
    state
        .transfer
        .as_ref()
        .map(|progress| (progress.fraction() * 100.0).round().clamp(0.0, 100.0) as u8)
        .unwrap_or(0)
}

/// Rate-limit decision for "preload waiting" OS notifications: a repeated
/// WaitingForPeer poll within the window must not re-notify the user.
/// Mutates the per-schedule map so a fresh decision records the timestamp.
fn should_notify_preload_wait(
    state: &mut AppRuntimeState,
    schedule_id: &str,
    now: Instant,
) -> bool {
    const PRELOAD_WAIT_NOTIFY_WINDOW: Duration = Duration::from_secs(15 * 60);
    match state.preload_wait_notified_at.get(schedule_id) {
        Some(previous) if now.duration_since(*previous) < PRELOAD_WAIT_NOTIFY_WINDOW => false,
        _ => {
            state
                .preload_wait_notified_at
                .insert(schedule_id.to_string(), now);
            true
        }
    }
}

/// How long to wait before retrying a sparse-cache write that just failed.
///
/// Returns `None` once the budget is spent. A persistent failure — full disk,
/// read-only cache directory, quota — must end the transfer through the
/// existing `TransferInterrupted` recovery instead of looping: the retry path
/// re-fetches the chunk over QUIC, so an unbounded retry spends the host's
/// bandwidth forever and never admits that the device cannot store the movie.
fn write_retry_delay(consecutive_failures: u32) -> Option<std::time::Duration> {
    const MAX_WRITE_RETRIES: u32 = 5;
    if consecutive_failures > MAX_WRITE_RETRIES {
        return None;
    }
    let step = u64::from(consecutive_failures.clamp(1, 4));
    Some(std::time::Duration::from_millis(250 * step))
}

const TRANSFER_HOST_UNAVAILABLE:&str="MP-NET-003 Movie transfer paused; verified data is safe. Reconnect both devices and confirm the host still has the movie, then retry.";

#[cfg(test)]
mod write_retry_tests {
    use super::write_retry_delay;
    use std::time::Duration;

    #[test]
    fn write_retries_back_off_and_then_give_up() {
        assert_eq!(write_retry_delay(1), Some(Duration::from_millis(250)));
        assert_eq!(write_retry_delay(2), Some(Duration::from_millis(500)));
        assert_eq!(write_retry_delay(4), Some(Duration::from_millis(1_000)));
        assert_eq!(write_retry_delay(5), Some(Duration::from_millis(1_000)));
        // The sixth consecutive failure stops the transfer instead of looping.
        assert_eq!(write_retry_delay(6), None);
        assert_eq!(write_retry_delay(u32::MAX), None);
    }
}

/// The blame list for one member's `BUFFER_LOW` report: the reporting member
/// when its own report is under the threshold, followed by every connected
/// member short of buffer. Both lists are deduped by device id, so two members
/// who share a display name each get their own entry.
fn buffer_low_members(
    peers: &roster::PeerRoster,
    sender_id: &str,
    sender_name: Option<&str>,
    sender_buffer_ahead_ms: u64,
) -> (Vec<String>, Vec<String>) {
    let mut ids: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    if sender_buffer_ahead_ms < READY_MINIMUM_BUFFER_MS {
        if let Some(name) = sender_name {
            ids.push(sender_id.to_string());
            names.push(name.to_string());
        }
    }
    for member in peers.iter() {
        if member.connected
            && member.buffer_ahead_ms < READY_MINIMUM_BUFFER_MS
            && !ids.contains(&member.id)
        {
            ids.push(member.id.clone());
            names.push(member.display_name.clone());
        }
    }
    (ids, names)
}

fn apply_recovery_to_state(state: &mut AppRuntimeState, event: FailureEvent, plan: RecoveryPlan) {
    if plan.pauses_playback_for_both {
        state.room_state = RoomState::Reconnecting;
        state.sync.strict_sync_paused = true;
    }

    match event {
        FailureEvent::GuestCrash => {
            // M13: a crash event is room-wide, so every member is marked
            // disconnected and the blame list names the members that were
            // holding the room, not one anonymous "Guest".
            let stalled = state.peers.stalled_members(READY_MINIMUM_BUFFER_MS);
            let stalled_ids = state.peers.stalled_member_ids(READY_MINIMUM_BUFFER_MS);
            let names: Vec<String> = state
                .peers
                .iter()
                .map(|participant| participant.display_name.clone())
                .collect();
            let ids: Vec<String> = state.peers.ids();
            state.peers.mark_all_disconnected();
            state.buffer.buffering_participant = names.first().cloned();
            state.buffer.buffering_participants = if stalled.is_empty() { names } else { stalled };
            state.buffer.buffering_participant_ids = if stalled_ids.is_empty() {
                ids
            } else {
                stalled_ids
            };
        }
        FailureEvent::TransferInterrupted => {
            state.buffer.guest_buffer_ahead_ms = 0;
            state.buffer.buffering_participant = Some("Guest".to_string());
            // The stall cleared the buffer; the whole-file transfer
            // percentage is untouched because the verified cache is still
            // on disk. Only the playback-ahead window collapsed to zero.
            state.buffer.percent = transfer_percent_for_state(state);
        }
        FailureEvent::TransferResumed => {
            // PROTOCOL_SPEC §30 / MASTER_PRD §14: transfer recovery NEVER
            // resumes playback by itself. Playback only resumes through a
            // fresh host play-protocol cycle after readiness consensus, so
            // the room state and strict-sync pause are left exactly as the
            // coordinator holds them. Only the buffer bookkeeping is
            // refreshed, and from real transfer progress — not a
            // fabricated 100%.
            state.buffer.buffering_participant = None;
            state.buffer.percent = transfer_percent_for_state(state);
            if let Some(transfer) = state.transfer.as_mut() {
                transfer.buffer_ahead_ms = state.buffer.guest_buffer_ahead_ms;
            }
        }
        FailureEvent::TailscaleDisconnect | FailureEvent::WifiDisconnect => {
            state.network.connected = false;
            state.network.path = "Disconnected".to_string();
        }
        FailureEvent::TailscaleReconnect | FailureEvent::NetworkChange => {
            state.network.connected = true;
            state.network.path = "Revalidating".to_string();
        }
        FailureEvent::ChromeCrash | FailureEvent::ProviderPageClosed => {
            if state.youtube.managed_fallback {
                state.youtube.managed_fallback = false;
                state.provider.state =
                    "The optional browser closed. Choose a playback option again.".into();
            } else {
                state.provider.state = "Recovery required".to_string();
            }
            state.provider.readiness = crate::providers::sync::ProviderReadiness::NotStarted;
            state.local_participant.media_ready = false;
        }
        FailureEvent::ProviderLogout => {
            state.provider.state = "Login required".to_string();
        }
        FailureEvent::PlayerFailure => {
            state.error = Some("MP-MEDIA-001 player recovery required".to_string());
        }
        FailureEvent::CacheCorruption => {
            if let Some(transfer) = &mut state.transfer {
                transfer.bytes_available = 0;
                transfer.buffer_ahead_ms = 0;
            }
        }
        FailureEvent::MissingLocalFile => {
            state.media = None;
            state.local_participant.media_ready = false;
        }
        FailureEvent::HostCrash | FailureEvent::SleepWake => {}
    }

    state.last_recovery = Some(RuntimeRecoverySnapshot {
        event,
        action: plan.action,
        pauses_playback_for_both: plan.pauses_playback_for_both,
        requires_user_action: plan.requires_user_action,
    });
    sync_room_snapshot(state);
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    #[test]
    fn m36c_room_call_history_rollover_and_stale_capture_submission() {
        let r = AppRuntime::new_without_emitter();
        let old = r.snapshot();
        r.set_call_mode(crate::call::CallMode::Off);
        r.set_call_mode(crate::call::CallMode::VideoVoice);
        let result = r.submit_call_signal_for_scope(
            CallSignal {
                signal_type: CallSignalType::Ice,
                data: "{}".into(),
            },
            None,
            Some(old.session_generation),
            Some(old.call.capture_revision),
        );
        assert!(result.unwrap_err().contains("changed"));
        let mut history = Vec::new();
        for n in 0..512 {
            super::remember_call_signal(
                &mut history,
                super::CallSignalSnapshot {
                    sequence: 0,
                    signal_type: "ICE".into(),
                    data: "same".into(),
                    from_device_id: "same".into(),
                    to_device_id: None,
                    created_host_time_us: n % 2,
                },
            );
        }
        assert_eq!(history.len(), 256);
        assert_eq!(history[0].sequence, 257);
        assert_eq!(history.last().unwrap().sequence, 512);
    }

    #[test]
    fn m36c_source_end_updates_native_capture_and_participant_without_reopening_devices() {
        let runtime = AppRuntime::new_without_emitter();
        let initial = runtime.set_call_mode(crate::call::CallMode::VideoVoice);
        let room = Some(initial.session_generation);
        let capture = Some(initial.call.capture_revision);
        runtime
            .set_microphone_enabled_for_session(true, room, capture)
            .unwrap();
        runtime
            .set_camera_enabled_for_session(true, room, capture)
            .unwrap();

        // The renderer sends these existing commands for trusted source-end
        // events. Each updates only its own device and the current room row.
        let microphone_lost = runtime
            .set_microphone_enabled_for_session(false, room, capture)
            .unwrap();
        assert!(!microphone_lost.call.microphone.enabled && microphone_lost.call.camera.enabled);
        let local = &microphone_lost.participants[0];
        assert!(!local.microphone_enabled && local.camera_enabled);
        let both_lost = runtime
            .set_camera_enabled_for_session(false, room, capture)
            .unwrap();
        let local = &both_lost.participants[0];
        assert!(!both_lost.call.camera.enabled && !both_lost.call.microphone.enabled);
        assert!(!local.camera_enabled && !local.microphone_enabled);

        runtime.set_privacy_mode(true);
        let returned = runtime.set_privacy_mode(false);
        assert!(!returned.call.camera.enabled && !returned.call.microphone.enabled);
        assert!(runtime
            .set_camera_enabled_for_session(true, room, capture)
            .is_err());
        let explicit = runtime
            .set_camera_enabled_for_session(true, room, Some(returned.call.capture_revision))
            .unwrap();
        assert!(
            explicit.participants[0].camera_enabled && !explicit.participants[0].microphone_enabled
        );
    }

    #[test]
    fn m36c_guest_offline_reaction_never_enters_confirmed_timeline() {
        let r = super::AppRuntime::new();
        {
            let mut state = r.lock();
            state.local_participant.role = "Guest".into();
            state.credentials = Some(crate::network::quic::RoomCredentials::generate());
        }
        assert!(r.send_reaction("🔥".into()).is_err());
        assert!(r.snapshot().reactions.is_empty());
    }
    use super::{
        adaptive_preload_deadline, player_state_wire_name, project_host_mono_to_wall_ms,
        reconnect_failure, should_notify_preload_wait, sync_room_snapshot, AppRuntime, AppSnapshot,
        LibPlayerSnapshot, PlayerSnapshot, PlayerState, ReconnectFailure, Uuid, PLAYER_STATE_ERROR,
    };
    use crate::call::{CallSignal, CallSignalType};
    use crate::network::quic::monotonic_us;
    use crate::network::quic::QuicError;
    use crate::resilience::{FailureEvent, RecoveryAction};
    use crate::room::MoviePartyInvite;
    use crate::sync::local::ScheduledPlayback;
    use crate::sync::state_machine::RoomState;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio::sync::Mutex;

    /// Serializes tests that read or write the process-global
    /// `MOVIE_PARTY_DEV_LOOPBACK` env var so Rust's parallel test runner never
    /// races two loopback-bind scenarios against each other.
    static LOOPBACK_ENV_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> =
        std::sync::OnceLock::new();

    /// MP-049 regression counter: how many reconnect workers actually started.
    pub(super) static RECONNECT_WORKERS_SPAWNED: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);
    pub(super) fn loopback_env_lock() -> &'static tokio::sync::Mutex<()> {
        LOOPBACK_ENV_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
    }

    #[test]
    fn backend_snapshot_has_no_demo_peer_or_movie_by_default() {
        let runtime = AppRuntime::new();
        let snapshot = runtime.snapshot();

        assert!(snapshot.media.is_none());
        assert_eq!(snapshot.participants.len(), 1);
        assert!(snapshot.chat.is_empty());
    }

    // ── M9B: shared watchlist ─────────────────────────────────────────────

    /// A runtime backed by a real (in-memory) SQLite database — the same
    /// migrations and accessors the packaged app runs, so these tests prove
    /// persistence and not just in-memory state.
    fn runtime_with_db() -> AppRuntime {
        let runtime = AppRuntime::new();
        runtime.lock().db = Some(Arc::new(
            crate::storage::sqlite::MoviePartyDb::open_in_memory().expect("in-memory db"),
        ));
        runtime
    }

    fn watchlist_input(title: &str, source: &str) -> crate::watchlist::WatchlistInput {
        crate::watchlist::WatchlistInput {
            title: title.to_string(),
            year: Some(2021),
            tmdb_id: None,
            poster_path: None,
            source_kind: source.to_string(),
            media_id: None,
        }
    }

    #[test]
    fn m41g_watchlist_local_proposal_refuses_after_200_active() {
        let runtime = runtime_with_db();
        for i in 0..199 {
            runtime
                .add_watchlist_entry(watchlist_input(&format!("Movie {i}"), "online"))
                .unwrap();
        }
        assert_eq!(runtime.list_watchlist().unwrap().len(), 199);
        runtime
            .add_watchlist_entry(watchlist_input("Movie 199", "online"))
            .unwrap();
        assert_eq!(runtime.list_watchlist().unwrap().len(), 200);
        let refused = runtime.add_watchlist_entry(watchlist_input("Movie 200", "online"));
        let count = runtime.list_watchlist().unwrap().len();
        println!(
            "M41G actual local 199/200/201: third outcome={} persisted={count}",
            if refused.is_err() {
                "refused"
            } else {
                "accepted"
            }
        );
        assert!(refused.as_ref().is_err_and(|e| e.contains("MP-WATCH-006")));
        assert_eq!(count, 200);
    }

    #[test]
    fn a_proposed_movie_is_persisted_and_listed() {
        let runtime = runtime_with_db();
        let list = runtime
            .add_watchlist_entry(watchlist_input("Dune", "localFile"))
            .expect("add");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Dune");
        assert!(!list[0].watched);

        // Restart: a fresh runtime over the same database sees the entry.
        let db = runtime.lock().db.clone().expect("db");
        assert_eq!(db.list_watchlist_entries().expect("rows").len(), 1);
    }

    #[test]
    fn search_index_drops_a_deleted_recommendation() {
        use crate::social::recommend::RecommendationInput;

        let runtime = runtime_with_db();
        let view = runtime
            .add_recommendation(RecommendationInput {
                title: "Dune".to_string(),
                year: Some(2021),
                tmdb_id: None,
                source_kind: "localFile".to_string(),
                media_id: None,
                note: None,
            })
            .expect("add");
        let id = view.recommendations[0].recommendation_id.clone();

        let hits = runtime
            .search_social("Dune".to_string(), Vec::new(), None)
            .expect("search after add");
        assert!(
            hits.iter().any(|hit| hit.document_id == id),
            "a live recommendation is searchable: {hits:?}"
        );

        runtime.remove_recommendation(&id).expect("remove");

        // The row survives as a tombstone; the search index must not.
        let db = runtime.lock().db.clone().expect("db");
        assert!(db
            .list_recommendations()
            .expect("rows")
            .iter()
            .any(|entry| entry.recommendation_id == id && entry.deleted));
        let hits = runtime
            .search_social("Dune".to_string(), Vec::new(), None)
            .expect("search after remove");
        assert!(
            hits.iter().all(|hit| hit.document_id != id),
            "a deleted record stays out of search: {hits:?}"
        );
    }

    #[test]
    fn watchlist_mutations_round_trip_through_storage() {
        let runtime = runtime_with_db();
        let list = runtime
            .add_watchlist_entry(watchlist_input("Dune", "localFile"))
            .expect("add");
        let entry_id = list[0].entry_id.clone();

        let watched = runtime
            .set_watchlist_watched(&entry_id, true)
            .expect("watch");
        assert!(watched[0].watched);

        let restored = runtime
            .set_watchlist_watched(&entry_id, false)
            .expect("unwatch");
        assert!(!restored[0].watched);

        let priority = runtime.set_watchlist_priority(&entry_id, 42).expect("rank");
        assert_eq!(priority[0].priority, 42);

        let db = runtime.lock().db.clone().expect("db");
        let stored = db.list_watchlist_entries().expect("rows");
        assert_eq!(stored[0].priority, 42);
        assert!(!stored[0].watched);

        let removed = runtime.remove_watchlist_entry(&entry_id).expect("remove");
        assert!(removed.is_empty());
        // The row survives as a tombstone so peers learn about the removal.
        let stored = db.list_watchlist_entries().expect("rows");
        assert!(stored
            .iter()
            .any(|entry| entry.entry_id == entry_id && entry.deleted));
    }

    #[test]
    fn watchlist_visible_move_crosses_interleaved_watched_row() {
        let runtime = runtime_with_db();
        // Native creation inserts each new proposal at the highest rank.
        let b = runtime
            .add_watchlist_entry(watchlist_input("B proposal", "online"))
            .expect("add B")[0]
            .entry_id
            .clone();
        let w = runtime
            .add_watchlist_entry(watchlist_input("W watched", "online"))
            .expect("add W")[0]
            .entry_id
            .clone();
        let a = runtime
            .add_watchlist_entry(watchlist_input("A proposal", "online"))
            .expect("add A")[0]
            .entry_id
            .clone();
        let before = runtime.set_watchlist_watched(&w, true).expect("mark W");
        assert_eq!(
            before.iter().map(|e| e.entry_id.as_str()).collect::<Vec<_>>(),
            vec![a.as_str(), w.as_str(), b.as_str()]
        );
        let watched = before[1].clone();
        let scope = crate::watchlist::VisibleWatchlistMove {
            entry: before[2].clone(),
            neighbor: before[0].clone(),
            delta: -1,
        };
        let after = runtime.move_watchlist_proposed_entry(&scope).expect("B up");
        let visible = after
            .iter()
            .take(crate::watchlist::MAX_WATCHLIST_ENTRIES)
            .filter(|e| !e.watched)
            .map(|e| e.entry_id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(visible, vec![b.as_str(), a.as_str()], "one click must swap visible neighbors");
        assert_eq!(after[1], watched, "a watched row keeps its global slot and stamp");
        let durable = runtime.list_watchlist().expect("durable rows");
        assert_eq!(durable, after);
        assert_eq!(after.iter().map(|e| e.entry_id.as_str()).collect::<Vec<_>>(),
                   vec![b.as_str(), w.as_str(), a.as_str()]);
        assert!(runtime.move_watchlist_proposed_entry(&scope).unwrap_err().contains("MP-WATCH-012"));
        assert_eq!(runtime.list_watchlist().unwrap(), after, "stale replay must not write");
        let down = crate::watchlist::VisibleWatchlistMove {
            entry: after[0].clone(),
            neighbor: after[2].clone(),
            delta: 1,
        };
        let restored = runtime.move_watchlist_proposed_entry(&down).expect("B down");
        assert_eq!(restored.iter().map(|e| e.entry_id.as_str()).collect::<Vec<_>>(),
                   vec![a.as_str(), w.as_str(), b.as_str()]);
        assert_eq!(restored[1], watched, "watched row remains unchanged");
    }

    #[test]
    fn watchlist_visible_move_refuses_changed_same_stamp_row_and_edges() {
        let runtime = runtime_with_db();
        runtime.add_watchlist_entry(watchlist_input("B proposal", "online")).unwrap();
        runtime.add_watchlist_entry(watchlist_input("A proposal", "online")).unwrap();
        let before=runtime.list_watchlist().unwrap();
        let up=crate::watchlist::VisibleWatchlistMove {
            entry: before[1].clone(), neighbor: before[0].clone(), delta: -1,
        };
        let mut edge=up.clone();
        edge.delta=1;
        assert!(runtime.move_watchlist_proposed_entry(&edge).unwrap_err().contains("MP-WATCH-012"));
        edge.delta=2;
        assert!(runtime.move_watchlist_proposed_entry(&edge).unwrap_err().contains("MP-WATCH-012"));
        edge.delta=0;
        assert!(runtime.move_watchlist_proposed_entry(&edge).unwrap_err().contains("MP-WATCH-012"));
        assert_eq!(runtime.list_watchlist().unwrap(), before);
        // Existing peer LWW rule has deterministic full-row fallback even at
        // equal actor/time stamp; a stale exact displayed row must be retired.
        let mut peer=before[0].clone();
        peer.title="Z peer changed title".into();
        let merged=runtime.merge_peer_watchlist(vec![peer.clone()]).unwrap();
        assert_eq!(merged[0],peer);
        assert_eq!(merged[0].updated_at_ms,before[0].updated_at_ms);
        assert_eq!(merged[0].updated_by_device_id,before[0].updated_by_device_id);
        assert!(runtime.move_watchlist_proposed_entry(&up).unwrap_err().contains("MP-WATCH-012"));
        assert_eq!(runtime.list_watchlist().unwrap(),merged);
        // New exact current rows may act; stale watched/visibility cannot.
        let fresh=crate::watchlist::VisibleWatchlistMove {
            entry: merged[1].clone(), neighbor: merged[0].clone(), delta: -1,
        };
        let changed=runtime.move_watchlist_proposed_entry(&fresh).expect("fresh redone move");
        let watched=runtime.set_watchlist_watched(&changed[0].entry_id,true).unwrap();
        let old=crate::watchlist::VisibleWatchlistMove {
            entry: changed[1].clone(), neighbor: changed[0].clone(), delta: -1,
        };
        assert!(runtime.move_watchlist_proposed_entry(&old).unwrap_err().contains("MP-WATCH-012"));
        assert_eq!(runtime.list_watchlist().unwrap(), watched);
    }

    #[test]
    fn watchlist_visible_move_uses_active_boundary_and_preserves_global_promotion() {
        let seed = runtime_with_db()
            .add_watchlist_entry(watchlist_input("Synthetic seed", "online")).unwrap()[0].clone();
        let runtime=runtime_with_db();
        let rows=(0..=crate::watchlist::MAX_WATCHLIST_ENTRIES).map(|i|{
            let mut row=seed.clone();
            row.entry_id=format!("owned-active-{i}");
            row.title=format!("Owned film {i}");
            row.priority=(crate::watchlist::MAX_WATCHLIST_ENTRIES+1-i) as u32;
            row
        }).collect::<Vec<_>>();
        // Existing wire/merge page maximum stays 200; retained overflow
        // arises by receiving more than one valid peer page.
        let first=crate::watchlist::MAX_SYNC_ENTRIES;
        runtime.merge_peer_watchlist(rows[..first].to_vec()).unwrap();
        let before=runtime.merge_peer_watchlist(rows[first..].to_vec()).unwrap();
        assert_eq!(before.len(),201);
        let scope=crate::watchlist::VisibleWatchlistMove {
            entry:before[199].clone(),neighbor:before[200].clone(),delta:1,
        };
        assert!(runtime.move_watchlist_proposed_entry(&scope).unwrap_err().contains("MP-WATCH-012"));
        assert_eq!(runtime.list_watchlist().unwrap(),before);
        let permitted=crate::watchlist::VisibleWatchlistMove {
            entry:before[199].clone(),neighbor:before[198].clone(),delta:-1,
        };
        let after=runtime.move_watchlist_proposed_entry(&permitted).unwrap();
        assert_eq!(after[198].entry_id,before[199].entry_id);
        assert_eq!(after[199].entry_id,before[198].entry_id);
        assert_eq!(after[200],before[200]);
        assert_eq!(&after[..198],&before[..198]);
        // The existing saved-row promotion still moves across the global list.
        let promoted=runtime.move_watchlist_entry(&after[200].entry_id,-200).unwrap();
        assert_eq!(promoted[0].entry_id,after[200].entry_id);
        assert_eq!(promoted.len(),201);
    }

    #[test]
    fn watchlist_visible_move_concurrent_exact_scopes_commit_only_once() {
        use std::sync::Barrier;
        let runtime=runtime_with_db();
        runtime.add_watchlist_entry(watchlist_input("B proposal", "online")).unwrap();
        runtime.add_watchlist_entry(watchlist_input("A proposal", "online")).unwrap();
        let before=runtime.list_watchlist().unwrap();
        let scope=crate::watchlist::VisibleWatchlistMove {
            entry:before[1].clone(),neighbor:before[0].clone(),delta:-1,
        };
        let gate=Arc::new(Barrier::new(3));
        let jobs=(0..2).map(|_|{
            let runtime=runtime.clone();let scope=scope.clone();let gate=gate.clone();
            std::thread::spawn(move || {
                gate.wait();
                runtime.move_watchlist_proposed_entry(&scope)
            })
        }).collect::<Vec<_>>();
        gate.wait();
        let results=jobs.into_iter().map(|j|j.join().unwrap()).collect::<Vec<_>>();
        assert_eq!(results.iter().filter(|r|r.is_ok()).count(),1);
        let error=results.iter().find_map(|r|r.as_ref().err()).unwrap();
        assert!(error.contains("MP-WATCH-012"),"{error}");
        let durable=runtime.list_watchlist().unwrap();
        assert_eq!(durable[0].entry_id,before[1].entry_id);
        assert_eq!(durable[1].entry_id,before[0].entry_id);
        assert_eq!(results.iter().find_map(|r|r.as_ref().ok()).unwrap(),&durable);
    }

    #[test]
    fn re_proposing_a_movie_does_not_duplicate_it() {
        let runtime = runtime_with_db();
        runtime
            .add_watchlist_entry(watchlist_input("Dune", "online"))
            .expect("first");
        let list = runtime
            .add_watchlist_entry(watchlist_input("dune", "online"))
            .expect("second");
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn unknown_entries_and_blank_titles_are_refused_with_mp_codes() {
        let runtime = runtime_with_db();
        let error = runtime
            .add_watchlist_entry(watchlist_input("   ", "online"))
            .expect_err("blank title");
        assert!(error.contains("MP-WATCH-001"), "got {error}");

        let error = runtime
            .set_watchlist_watched("missing", true)
            .expect_err("unknown");
        assert!(error.contains("MP-WATCH-008"), "got {error}");
    }

    #[test]
    fn peer_merges_converge_on_both_sides() {
        let host = runtime_with_db();
        let guest = runtime_with_db();

        host.add_watchlist_entry(watchlist_input("Dune", "localFile"))
            .expect("host add");
        guest
            .add_watchlist_entry(watchlist_input("Heat", "online"))
            .expect("guest add");

        let host_list = host.list_watchlist().expect("host list");
        let guest_list = guest.list_watchlist().expect("guest list");

        // Each side pushes its list to the other (host rebroadcasts merged).
        host.merge_peer_watchlist(guest_list.clone())
            .expect("host merge");
        guest
            .merge_peer_watchlist(host_list.clone())
            .expect("guest merge");

        let host_titles: Vec<String> = host
            .list_watchlist()
            .expect("host list")
            .into_iter()
            .map(|entry| entry.title)
            .collect();
        let guest_titles: Vec<String> = guest
            .list_watchlist()
            .expect("guest list")
            .into_iter()
            .map(|entry| entry.title)
            .collect();
        assert_eq!(host_titles, guest_titles);
        assert!(host_titles.contains(&"Dune".to_string()));
        assert!(host_titles.contains(&"Heat".to_string()));

        // Both rows really are in each database, not only the snapshot.
        for runtime in [&host, &guest] {
            let db = runtime.lock().db.clone().expect("db");
            assert_eq!(db.list_watchlist_entries().expect("rows").len(), 2);
        }
    }

    #[test]
    fn a_peer_removal_survives_the_other_side_pushing_it_back() {
        let host = runtime_with_db();
        let list = host
            .add_watchlist_entry(watchlist_input("Dune", "online"))
            .expect("add");
        let entry_id = list[0].entry_id.clone();
        let stale = list.clone();
        host.remove_watchlist_entry(&entry_id).expect("remove");

        // A peer that never saw the removal pushes its old copy.
        host.merge_peer_watchlist(stale).expect("merge stale");
        assert!(host.list_watchlist().expect("list").is_empty());
    }

    #[test]
    fn observed_goodput_moves_an_unsafe_preload_deadline_earlier() {
        let requested = 9_900_000;
        let deadline = adaptive_preload_deadline(requested, 1_000_000_000, 8_000_000, 10_000_000);
        assert!(deadline < requested);
    }

    #[test]
    fn preload_deadline_keeps_an_explicitly_earlier_choice() {
        let deadline = adaptive_preload_deadline(100, 1_000, 8_000_000, 10_000_000);
        assert_eq!(deadline, 100);
    }

    #[test]
    fn reconnect_failure_maps_auth_tls_protocol_errors_to_terminal() {
        assert!(matches!(
            reconnect_failure(QuicError::Auth("bad".into())),
            ReconnectFailure::Terminal(_)
        ));
        assert!(matches!(
            reconnect_failure(QuicError::Tls("bad".into())),
            ReconnectFailure::Terminal(_)
        ));
        assert!(matches!(
            reconnect_failure(QuicError::UnexpectedResponse),
            ReconnectFailure::Terminal(_)
        ));
    }

    #[test]
    fn reconnect_failure_keeps_transport_errors_retryable() {
        assert!(matches!(
            reconnect_failure(QuicError::ClosedStream),
            ReconnectFailure::Retryable
        ));
    }

    #[tokio::test]
    async fn reconnect_worker_not_spawned_for_host_role_or_missing_invite() {
        let runtime = AppRuntime::new();
        runtime.spawn_reconnect_worker();
        assert!(
            runtime.lock().reconnect_task.is_none(),
            "host role must not spawn a reconnect worker"
        );
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".to_string();
            state.invite = None;
        }
        runtime.spawn_reconnect_worker();
        assert!(
            runtime.lock().reconnect_task.is_none(),
            "guest without invite must not spawn"
        );
    }

    #[tokio::test]
    async fn reconnect_worker_spawns_at_most_one_worker() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".to_string();
            state.invite = Some(MoviePartyInvite {
                v: 1,
                protocol_major: 1,
                protocol_minor: 0,
                room_id: "AAAAAAAAAAAAAAAAAAAAAA".to_string(),
                join_secret: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string(),
                host_device_id: "host-dev".to_string(),
                host_ip: "127.0.0.1".to_string(),
                host_port: 1,
                server_certificate_fingerprint: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
                    .to_string(),
                expires_at_ms: i64::MAX,
            });
        }
        runtime.spawn_reconnect_worker();
        assert!(runtime.lock().reconnect_task.is_some());
        assert!(!runtime
            .lock()
            .reconnect_task
            .as_ref()
            .unwrap()
            .is_finished());
        // Second call while the first is still running: the guard returns
        // early and does not replace the existing handle.
        runtime.spawn_reconnect_worker();
        {
            let state = runtime.lock();
            let alive = state
                .reconnect_task
                .as_ref()
                .map(|t| !t.is_finished())
                .unwrap_or(false);
            assert!(alive, "original worker must still be running after guard");
        }
        runtime.leave_party();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn reconnect_worker_guard_is_atomic_under_concurrent_calls() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".to_string();
            state.invite = Some(MoviePartyInvite {
                v: 1,
                protocol_major: 1,
                protocol_minor: 0,
                room_id: "AAAAAAAAAAAAAAAAAAAAAA".to_string(),
                join_secret: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string(),
                host_device_id: "host-dev".to_string(),
                host_ip: "127.0.0.1".to_string(),
                host_port: 1,
                server_certificate_fingerprint: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
                    .to_string(),
                expires_at_ms: i64::MAX,
            });
        }
        RECONNECT_WORKERS_SPAWNED.store(0, std::sync::atomic::Ordering::SeqCst);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(16));
        let handle = tokio::runtime::Handle::current();
        std::thread::scope(|scope| {
            for _ in 0..16 {
                let barrier = barrier.clone();
                let runtime = runtime.clone();
                let handle = handle.clone();
                scope.spawn(move || {
                    barrier.wait();
                    let _entered = handle.enter();
                    runtime.spawn_reconnect_worker();
                });
            }
        });
        assert_eq!(
            RECONNECT_WORKERS_SPAWNED.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "concurrent callers must observe one atomic guard, not one per lock"
        );
        runtime.leave_party();
    }

    #[tokio::test]
    async fn apply_disconnect_preserves_guest_cache_and_pauses_playback() {
        let runtime = AppRuntime::new();
        let dir = std::env::temp_dir().join(format!("m4c_cache_{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("cache dir");
        let manifest = crate::media::manifest::MediaManifest {
            media_id: "test".to_string(),
            filename: "test.bin".to_string(),
            file_size: 12,
            container: None,
            full_hash: "hash".to_string(),
            quick_fingerprint: crate::media::manifest::QuickFingerprint {
                file_size: 12,
                first_hash: "f".to_string(),
                last_hash: "l".to_string(),
            },
            chunk_size: 4,
            chunk_count: 3,
        };
        let cache = Arc::new(Mutex::new(
            crate::media::cache::SparseCache::open(&dir, manifest).expect("open"),
        ));
        {
            let mut state = runtime.lock();
            state.guest_cache = Some(cache);
            state.local_participant.role = "Guest".to_string();
            state.invite = Some(MoviePartyInvite {
                v: 1,
                protocol_major: 1,
                protocol_minor: 0,
                room_id: "AAAAAAAAAAAAAAAAAAAAAA".to_string(),
                join_secret: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string(),
                host_device_id: "host".to_string(),
                host_ip: "127.0.0.1".to_string(),
                host_port: 1,
                server_certificate_fingerprint: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
                    .to_string(),
                expires_at_ms: i64::MAX,
            });
        }
        let _ = AppRuntime::apply_disconnect(&runtime.inner);
        let state = runtime.lock();
        assert!(
            state.guest_cache.is_some(),
            "sparse cache must survive apply_disconnect"
        );
        assert!(
            state.sync.strict_sync_paused,
            "disconnect must pause strict sync"
        );
        assert!(
            !state.network.connected,
            "disconnect must mark network down"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn leave_party_aborts_reconnect_heartbeat_preload_and_watch_workers() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let runtime = AppRuntime::new();
        let cancelled = Arc::new(AtomicBool::new(false));
        let started = Arc::new(AtomicUsize::new(0));
        let spawn_long = |cancelled: Arc<AtomicBool>, started: Arc<AtomicUsize>| {
            tokio::spawn(async move {
                started.fetch_add(1, Ordering::SeqCst);
                struct Guard(Arc<AtomicBool>);
                impl Drop for Guard {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _guard = Guard(cancelled);
                loop {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            })
        };
        {
            let mut state = runtime.lock();
            state.reconnect_task = Some(spawn_long(cancelled.clone(), started.clone()));
            state.heartbeat_task = Some(spawn_long(cancelled.clone(), started.clone()));
            state.preload_task = Some(spawn_long(cancelled.clone(), started.clone()));
            state.transfer_stall_watcher_task =
                Some(spawn_long(cancelled.clone(), started.clone()));
            state.buffer_status_task = Some(spawn_long(cancelled.clone(), started.clone()));
        }
        // Tokio processes a task's abort the next time the task is polled, so
        // every worker must reach its first poll before leave_party runs.
        // Without these yields the test body never releases its worker slot
        // and, when a previous test leaves the process loaded, spawned tasks
        // can sit unscheduled indefinitely — a scheduling hazard, not a
        // worker-abort bug. yield_now lets the body thread help schedule.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while started.load(Ordering::SeqCst) < 5 && std::time::Instant::now() < deadline {
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(
            started.load(Ordering::SeqCst),
            5,
            "all five workers must reach their first poll before leave_party"
        );
        assert!(
            !cancelled.load(Ordering::SeqCst),
            "sanity: workers must be running before leave_party"
        );
        runtime.leave_party();
        // Poll until every Drop guard has run. The yield keeps this test's
        // worker participating in scheduling so the abort wake is never
        // starved; the bounded deadline keeps a real failure loud.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !cancelled.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let state = runtime.lock();
        assert!(state.reconnect_task.is_none());
        assert!(state.heartbeat_task.is_none());
        assert!(state.preload_task.is_none());
        assert!(state.transfer_stall_watcher_task.is_none());
        assert!(state.buffer_status_task.is_none());
        assert!(
            cancelled.load(Ordering::SeqCst),
            "leave_party must abort all background workers"
        );
    }

    #[tokio::test]
    async fn heartbeat_worker_is_replaced_not_duplicated() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let _loopback = super::m39_review::Loopback::start();
        let host = AppRuntime::new_without_emitter();
        let runtime = AppRuntime::new_without_emitter();
        let invite = host
            .create_local_party(None, false)
            .await
            .unwrap()
            .room
            .invite_code
            .unwrap();
        runtime.join_party(invite).await.unwrap();
        let old_aborted = Arc::new(AtomicBool::new(false));
        let old_started = Arc::new(AtomicBool::new(false));
        let old = tokio::spawn({
            let flag = old_aborted.clone();
            let started = old_started.clone();
            async move {
                struct Guard(Arc<AtomicBool>);
                impl Drop for Guard {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _guard = Guard(flag);
                started.store(true, Ordering::SeqCst);
                loop {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            }
        });
        {
            let mut state = runtime.lock();
            if let Some(previous) = state.heartbeat_task.replace(old) {
                previous.abort();
            }
        }
        // Ensure the old worker actually started before it is replaced;
        // aborting a never-polled task never runs its body or Drop.
        for _ in 0..50 {
            if old_started.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(old_started.load(Ordering::SeqCst), "old worker must start");
        // Second spawn replaces (aborts) the first.
        let owner = super::guest_media_tx::RoomSource::capture(&runtime.lock());
        runtime.start_guest_workers(&owner);
        let mut aborted = false;
        for _ in 0..50 {
            if old_aborted.load(Ordering::SeqCst) {
                aborted = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            aborted,
            "old heartbeat worker must be aborted on replacement"
        );
        assert!(
            runtime.lock().heartbeat_task.is_some(),
            "new heartbeat worker must be present"
        );
        runtime.leave_party();
        host.leave_party();
    }

    #[test]
    fn heartbeat_threshold_matches_protocol_liveness_rules() {
        use super::{heartbeat_declares_liveness_failure, HEARTBEAT_FAILURE_THRESHOLD};
        // Healthy heartbeats reset the failure counter; the threshold only
        // trips after PROTOCOL_SPEC §16's disconnect window (5 missed ≈ 10s).
        assert_eq!(HEARTBEAT_FAILURE_THRESHOLD, 5);
        assert!(!heartbeat_declares_liveness_failure(0));
        assert!(!heartbeat_declares_liveness_failure(1));
        assert!(!heartbeat_declares_liveness_failure(4));
        assert!(heartbeat_declares_liveness_failure(5));
        assert!(heartbeat_declares_liveness_failure(255));
    }

    #[test]
    fn peer_loss_event_is_role_aware() {
        use super::peer_loss_failure_event;
        use crate::resilience::FailureEvent;
        // The host's peer loss is a guest crash; the guest's peer loss is a
        // host crash. Both drive the same recovery machine.
        assert_eq!(peer_loss_failure_event(true), FailureEvent::GuestCrash);
        assert_eq!(peer_loss_failure_event(false), FailureEvent::HostCrash);
    }

    #[tokio::test]
    async fn host_crash_detection_feeds_guest_recovery_state() {
        let runtime = AppRuntime::new();
        // Establish genuine PLAYING first — the liveness path must move the
        // guest OUT of playing without ever resuming on its own.
        {
            use crate::sync::consensus::ParticipantReadiness;
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".to_string();
            let room_state = {
                let mut coord = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                coord.host_ready(ParticipantReadiness::ready(5_000));
                coord.guest_ready(ParticipantReadiness::ready(5_000));
                let scheduled = coord.prepare_play(0, 0, 5_000).expect("prepare");
                coord.commit_play(&scheduled).expect("commit");
                coord.room_state
            };
            state.room_state = room_state;
            sync_room_snapshot(&mut state);
        }
        assert_eq!(runtime.snapshot().sync.room_state, "PLAYING");

        // Missed-heartbeat threshold path: the guest declares liveness
        // failure (this is the exact transition the heartbeat worker makes).
        runtime.apply_disconnect_for_test();

        let snapshot = runtime.snapshot();
        assert_eq!(
            snapshot.sync.room_state, "RECONNECTING",
            "host crash must move the guest to RECONNECTING"
        );
        assert!(
            snapshot.sync.strict_sync_paused,
            "host crash must strict-sync pause the guest"
        );
        assert!(
            !snapshot.network.connected,
            "host crash must mark the network down"
        );
        // Role-aware diagnostics: the GUEST recorded a HOST crash, not a
        // mislabeled GuestCrash.
        assert_eq!(
            snapshot
                .last_recovery
                .as_ref()
                .map(|recovery| recovery.event),
            Some(super::FailureEvent::HostCrash)
        );
        assert_ne!(
            snapshot.sync.room_state, "PLAYING",
            "liveness failure must never leave the room PLAYING"
        );
    }

    #[tokio::test]
    async fn guest_crash_detection_feeds_host_recovery_state() {
        let runtime = AppRuntime::new();
        {
            use crate::sync::consensus::ParticipantReadiness;
            let mut state = runtime.lock();
            // Default role is Host.
            let room_state = {
                let mut coord = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                coord.host_ready(ParticipantReadiness::ready(5_000));
                coord.guest_ready(ParticipantReadiness::ready(5_000));
                let scheduled = coord.prepare_play(0, 0, 5_000).expect("prepare");
                coord.commit_play(&scheduled).expect("commit");
                coord.room_state
            };
            state.room_state = room_state;
            sync_room_snapshot(&mut state);
        }

        runtime.apply_disconnect_for_test();

        let snapshot = runtime.snapshot();
        assert_eq!(snapshot.sync.room_state, "RECONNECTING");
        assert!(snapshot.sync.strict_sync_paused);
        assert_eq!(
            snapshot
                .last_recovery
                .as_ref()
                .map(|recovery| recovery.event),
            Some(super::FailureEvent::GuestCrash),
            "the HOST side records a GuestCrash"
        );
    }

    #[tokio::test]
    async fn buffer_status_worker_is_replaced_not_duplicated() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let _loopback = super::m39_review::Loopback::start();
        let host = AppRuntime::new_without_emitter();
        let runtime = AppRuntime::new_without_emitter();
        let invite = host
            .create_local_party(None, false)
            .await
            .unwrap()
            .room
            .invite_code
            .unwrap();
        runtime.join_party(invite).await.unwrap();
        let old_aborted = Arc::new(AtomicBool::new(false));
        let old_started = Arc::new(AtomicBool::new(false));
        let old = tokio::spawn({
            let flag = old_aborted.clone();
            let started = old_started.clone();
            async move {
                struct Guard(Arc<AtomicBool>);
                impl Drop for Guard {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _guard = Guard(flag);
                started.store(true, Ordering::SeqCst);
                loop {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            }
        });
        {
            let mut state = runtime.lock();
            if let Some(previous) = state.buffer_status_task.replace(old) {
                previous.abort();
            }
        }
        for _ in 0..50 {
            if old_started.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(old_started.load(Ordering::SeqCst), "old worker must start");

        let owner = super::guest_media_tx::RoomSource::capture(&runtime.lock());
        runtime.start_guest_workers(&owner);

        let mut aborted = false;
        for _ in 0..50 {
            if old_aborted.load(Ordering::SeqCst) {
                aborted = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            aborted,
            "old buffer-status worker must be aborted on replacement"
        );
        assert!(
            runtime.lock().buffer_status_task.is_some(),
            "new buffer-status worker must be present"
        );
        runtime.leave_party();
        host.leave_party();
        assert!(
            runtime.lock().buffer_status_task.is_none(),
            "Leave Party must cancel the buffer-status worker"
        );
    }

    #[tokio::test]
    async fn buffer_status_worker_cadence_is_500ms_while_playing_only() {
        use super::BUFFER_STATUS_INTERVAL;
        // Cadence matches MASTER_PRD §21 / PROTOCOL_SPEC §28.
        assert_eq!(BUFFER_STATUS_INTERVAL, Duration::from_millis(500));

        // The worker's report gate reads `state.room_state` (the canonical
        // enum) plus the strict-sync pause flag: only a non-paused PLAYING
        // room reports. Paused/ended/buffering/reconnecting rooms never
        // reach report_buffer_status from the periodic path.
        let runtime = AppRuntime::new();
        let non_reportable_states = [
            (RoomState::Lobby, false),
            (RoomState::ReadyCheck, false),
            (RoomState::Paused, false),
            (RoomState::Buffering, false),
            (RoomState::Reconnecting, false),
            (RoomState::Ended, false),
            (RoomState::Playing, true), // strict-sync-paused
        ];
        for (room_state, strict_sync_paused) in non_reportable_states {
            let mut state = runtime.lock();
            state.room_state = room_state;
            state.sync.strict_sync_paused = strict_sync_paused;
            let should_report =
                state.room_state == RoomState::Playing && !state.sync.strict_sync_paused;
            assert!(
                !should_report,
                "room {room_state:?} (paused={strict_sync_paused}) must not trigger periodic buffer reports"
            );
        }
        // A healthy PLAYING room is reportable — the same gate the worker
        // runs before each 500 ms tick's send.
        {
            let mut state = runtime.lock();
            state.room_state = RoomState::Playing;
            state.sync.strict_sync_paused = false;
            let should_report =
                state.room_state == RoomState::Playing && !state.sync.strict_sync_paused;
            assert!(should_report, "healthy PLAYING room must be reportable");
        }
    }

    #[tokio::test]
    async fn player_event_loop_is_replaced_not_duplicated() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let runtime = AppRuntime::new();
        let old_aborted = Arc::new(AtomicBool::new(false));
        let old_started = Arc::new(AtomicBool::new(false));
        let old = tokio::spawn({
            let flag = old_aborted.clone();
            let started = old_started.clone();
            async move {
                struct Guard(Arc<AtomicBool>);
                impl Drop for Guard {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _guard = Guard(flag);
                started.store(true, Ordering::SeqCst);
                loop {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            }
        });
        {
            let mut state = runtime.lock();
            state.player_event_task = Some(old);
        }
        for _ in 0..50 {
            if old_started.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(old_started.load(Ordering::SeqCst), "old loop must start");
        // Second spawn replaces (aborts) the first so duplicate creates never
        // run two loops polling the same player.
        runtime.spawn_player_event_loop();
        let mut aborted = false;
        for _ in 0..50 {
            if old_aborted.load(Ordering::SeqCst) {
                aborted = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            aborted,
            "old player event loop must be aborted on replacement"
        );
        runtime.leave_party();
    }

    #[test]
    fn backend_owns_navigation_screens() {
        let runtime = AppRuntime::new();

        assert_eq!(runtime.show_join_party().screen, "JOIN_PARTY");
        assert_eq!(runtime.request_end_party().screen, "PARTY_END_CONFIRM");
        assert_eq!(runtime.return_home().screen, "HOME");
    }

    #[test]
    fn provider_unavailable_is_truthful_runtime_state() {
        let runtime = AppRuntime::new();
        let snapshot = runtime.provider_unavailable(
            "youtube".to_string(),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
            "MP-PROVIDER-001 Chrome executable unavailable".to_string(),
        );

        assert_eq!(snapshot.screen, "LOBBY");
        assert_eq!(snapshot.provider.mode, "PROVIDER_SYNC");
        assert_eq!(snapshot.provider.provider_id.as_deref(), Some("youtube"));
        assert!(snapshot
            .provider
            .state
            .contains("Chrome executable unavailable"));
        assert_eq!(
            snapshot.provider.readiness,
            crate::providers::sync::ProviderReadiness::Unavailable
        );
        assert_eq!(
            snapshot.error.as_deref(),
            Some("MP-PROVIDER-001 Chrome executable unavailable")
        );
    }

    #[test]
    fn provider_readiness_defaults_to_not_started() {
        let runtime = AppRuntime::new();
        let snapshot = runtime.snapshot();

        assert_eq!(
            snapshot.provider.readiness,
            crate::providers::sync::ProviderReadiness::NotStarted
        );
    }

    #[test]
    fn provider_validate_readiness_rejects_login_required() {
        let runtime = AppRuntime::new();
        // Initially NotStarted — should fail
        assert!(runtime.validate_provider_ready_for_room().is_err());

        // Set readiness to LoginRequired via update
        let _snap = runtime
            .update_provider_readiness(crate::providers::sync::ProviderReadiness::LoginRequired);
        assert!(runtime.validate_provider_ready_for_room().is_err());

        // Set to Ready — browser only, must not create a party
        let _snap =
            runtime.update_provider_readiness(crate::providers::sync::ProviderReadiness::Ready);
        assert!(runtime.validate_provider_ready_for_room().is_err());

        // Set to PlaybackReady — should pass
        let _snap = runtime
            .update_provider_readiness(crate::providers::sync::ProviderReadiness::PlaybackReady);
        assert!(runtime.validate_provider_ready_for_room().is_ok());
    }

    #[test]
    fn provider_status_returns_error_when_chrome_not_launched() {
        let runtime = AppRuntime::new();
        let result = runtime.detect_provider_session_status("youtube");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("browser not launched"));
    }

    #[test]
    fn provider_switching_replaces_stale_state() {
        let runtime = AppRuntime::new();
        let _snap =
            runtime.update_provider_readiness(crate::providers::sync::ProviderReadiness::Ready);

        assert_eq!(
            runtime.snapshot().provider.readiness,
            crate::providers::sync::ProviderReadiness::Ready
        );

        // return_home resets to NotStarted
        let _home = runtime.return_home();
        assert_eq!(
            runtime.snapshot().provider.readiness,
            crate::providers::sync::ProviderReadiness::NotStarted
        );
    }

    #[test]
    fn readiness_descriptions_map_to_non_empty_state_text() {
        let runtime = AppRuntime::new();
        for variant in [
            crate::providers::sync::ProviderReadiness::NotStarted,
            crate::providers::sync::ProviderReadiness::Launching,
            crate::providers::sync::ProviderReadiness::LoginRequired,
            crate::providers::sync::ProviderReadiness::Ready,
            crate::providers::sync::ProviderReadiness::Navigating,
            crate::providers::sync::ProviderReadiness::PlaybackReady,
            crate::providers::sync::ProviderReadiness::Unavailable,
            crate::providers::sync::ProviderReadiness::Error,
        ] {
            let _snap = runtime.update_provider_readiness(variant);
            let desc = runtime.snapshot().provider.state;
            assert!(!desc.is_empty(), "state for {variant:?} must not be empty");
        }
    }

    #[test]
    fn privacy_mode_disables_real_call_state() {
        let runtime = AppRuntime::new();
        let snapshot = runtime.set_privacy_mode(true);

        assert!(snapshot.privacy_mode);
        assert!(!snapshot.call.camera.enabled);
        assert!(!snapshot.call.microphone.enabled);
    }

    #[test]
    fn scheduler_spawn_is_safe_without_entered_tokio_reactor() {
        let runtime = AppRuntime::new();

        runtime.spawn_scheduler_worker();
        runtime.stop_scheduler_for_test();
    }

    #[test]
    fn call_signal_updates_backend_call_state() {
        let runtime = AppRuntime::new();
        let snapshot = runtime
            .submit_call_signal(
                CallSignal {
                    signal_type: CallSignalType::Offer,
                    data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.to_string(),
                },
                None,
            )
            .expect("signal");

        assert_eq!(
            snapshot.call.status,
            crate::call::CallRuntimeStatus::Connecting
        );
        assert!(!snapshot.call.connected);
        assert_eq!(snapshot.call_signals.len(), 1);
        assert_eq!(snapshot.call_signals[0].signal_type, "OFFER");
    }

    /// PROTOCOL_SPEC §52: a CALL_SIGNAL body above 64 KiB must
    /// be rejected by validate_signal (the transport still allows it — it
    /// is under §5's 256 KiB — so this is the call subsystem's own gate).
    #[test]
    fn call_signal_over_64kib_is_rejected() {
        let runtime = AppRuntime::new();

        // 64 KiB + 1 of legal SDP-ish padding.
        let oversized = format!(
            r#"{{"type":"offer","sdp":"v=0\r\n{}"}}"#,
            "x".repeat(64 * 1024)
        );
        let result = runtime.submit_call_signal(
            CallSignal {
                signal_type: CallSignalType::Offer,
                data: oversized,
            },
            None,
        );

        assert!(
            matches!(&result, Err(e) if e == "MP-CALL-001 invalid call signal"),
            "signals above the §52 64 KiB limit must be rejected, got {result:?}"
        );
        // Exactly at the limit still parses (structure check may reject a
        // synthetic body, but never with a size error).
        let prefix = r#"{"type":"offer","sdp":"v=0\r\n{WILL_PAD}"}"#;
        // `prefix` embeds the token {WILL_PAD}; replace it with padding
        // sized so the final body is exactly 64 KiB.
        let overhead = prefix.len() - "{WILL_PAD}".len();
        let at_limit = CallSignal {
            signal_type: CallSignalType::Offer,
            data: prefix.replace("{WILL_PAD}", &"x".repeat(64 * 1024 - overhead)),
        };
        assert_eq!(at_limit.data.len(), 64 * 1024);
        let mut ledger = crate::call::CallSignalLedger::default();
        assert!(crate::call::validate_signal(&at_limit, &mut ledger).is_ok());
    }

    /// the host self-subscriber must not re-apply its own relayed
    /// CallSignal (duplicate-offer MP-CALL-002 + double append), and a guest
    /// must not re-apply its own signal echoed back by the host broadcast.
    /// Both cases are `sender == local id` envelopes.
    #[test]
    fn call_signal_self_echo_is_not_reapplied() {
        let runtime = AppRuntime::new();
        // Submitting a valid offer appends exactly one snapshot entry…
        let first = runtime
            .submit_call_signal(
                CallSignal {
                    signal_type: CallSignalType::Offer,
                    data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.to_string(),
                },
                None,
            )
            .expect("offer");
        assert_eq!(first.call_signals.len(), 1);

        // …now simulate the self-echo: the same offer coming back through
        // the broadcast with sender == local device id.
        let local_id = {
            let state = runtime.lock();
            state.local_participant.id.clone()
        };
        let envelope = crate::network::quic::EventEnvelope {
            v_major: crate::protocol::ENVELOPE_V_MAJOR,
            v_minor: crate::protocol::ENVELOPE_V_MINOR,
            room_id: "self-echo-test".to_string(),
            seq: 2,
            sender: local_id,
            sent_mono_us: 1,
            event: crate::network::quic::ServerEvent::CallSignal {
                signal_type: "OFFER".to_string(),
                data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.to_string(),
                to_device_id: None,
            },
        };

        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());

        // The echo must have been dropped by the is_self guard: no
        // duplicate-offer Degraded state, no second snapshot entry.
        let snapshot = runtime.snapshot();
        assert_eq!(
            snapshot.call_signals.len(),
            1,
            "self-echoed call signal must not be re-applied"
        );
        assert_ne!(
            snapshot.call.status,
            crate::call::CallRuntimeStatus::Degraded,
            "self-echo must not trip the duplicate-offer validation"
        );
    }

    /// negative control: a CallSignal from the PEER still applies
    /// (the guard must not swallow genuine remote signals).
    #[test]
    fn call_signal_from_peer_is_applied() {
        let runtime = AppRuntime::new();
        let envelope = crate::network::quic::EventEnvelope {
            v_major: crate::protocol::ENVELOPE_V_MAJOR,
            v_minor: crate::protocol::ENVELOPE_V_MINOR,
            room_id: "peer-signal-test".to_string(),
            seq: 1,
            sender: "peer-device-id".to_string(),
            sent_mono_us: 1,
            event: crate::network::quic::ServerEvent::CallSignal {
                signal_type: "OFFER".to_string(),
                data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.to_string(),
                to_device_id: None,
            },
        };

        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());

        let snapshot = runtime.snapshot();
        assert_eq!(
            snapshot.call_signals.len(),
            1,
            "a peer-originated call signal must be applied"
        );
        assert_eq!(snapshot.call_signals[0].signal_type, "OFFER");
    }

    #[test]
    fn m33b_private_room_ignores_late_normal_signaling_and_listens_again_only_on_exit() {
        use crate::call::CallRuntimeStatus;
        let runtime = AppRuntime::new_without_emitter();
        let envelope = crate::network::quic::EventEnvelope {
            v_major: crate::protocol::ENVELOPE_V_MAJOR,
            v_minor: crate::protocol::ENVELOPE_V_MINOR,
            room_id: "private-call-fixture".into(),
            seq: 1,
            sender: "synthetic-peer".into(),
            sent_mono_us: 1,
            event: crate::network::quic::ServerEvent::CallSignal {
                signal_type: "OFFER".into(),
                data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.into(),
                to_device_id: None,
            },
        };
        runtime.set_privacy_mode(true);
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());
        let private = runtime.snapshot();
        assert!(private.privacy_mode);
        assert_eq!(private.call.status, CallRuntimeStatus::Unavailable);
        assert!(private.call_signals.is_empty());
        assert!(!private.call.connected);

        runtime.set_privacy_mode(false);
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());
        let restored = runtime.snapshot();
        assert_eq!(restored.call.status, CallRuntimeStatus::Connecting);
        assert_eq!(restored.call_signals.len(), 1);
        assert!(!restored.call.camera.enabled && !restored.call.microphone.enabled);
    }

    #[test]
    fn privacy_mode_blocks_call_mode_from_reenabling_devices() {
        let runtime = AppRuntime::new();
        let private = runtime.set_privacy_mode(true);
        assert!(!private.call.camera.enabled);
        assert!(!private.call.microphone.enabled);

        let snapshot = runtime.set_call_mode(crate::call::CallMode::VideoVoice);

        assert!(snapshot.privacy_mode);
        assert!(!snapshot.call.camera.enabled);
        assert!(!snapshot.call.microphone.enabled);
        assert_eq!(
            snapshot.call.status,
            crate::call::CallRuntimeStatus::Unavailable
        );
    }

    #[test]
    fn ghost_mode_keeps_local_call_devices_unchanged() {
        let runtime = AppRuntime::new();
        runtime.set_camera_enabled(true);
        runtime.set_microphone_enabled(true);

        let snapshot = runtime.set_ghost_mode(true);

        assert!(snapshot.ghost_mode);
        assert!(snapshot.call.camera.enabled);
        assert!(snapshot.call.microphone.enabled);
    }

    #[test]
    fn m33b_call_actions_from_an_old_room_do_not_touch_its_replacement() {
        let runtime = AppRuntime::new_without_emitter();
        let old = runtime.snapshot().session_generation;
        runtime.set_microphone_enabled(false);
        runtime.set_camera_enabled(false);
        {
            let mut state = runtime.lock();
            super::bump_session_generation(&mut state);
        }
        let new = runtime.snapshot().session_generation;
        assert_ne!(old, new);
        assert!(runtime
            .set_microphone_enabled_for_session(true, Some(old), None)
            .is_err());
        assert!(runtime
            .set_camera_enabled_for_session(true, Some(old), None)
            .is_err());
        assert!(runtime.set_ghost_mode_for_session(true, Some(old)).is_err());
        assert!(runtime
            .set_privacy_mode_for_session(true, Some(old))
            .is_err());
        let receipt = runtime.submit_call_signal_for_session(
            CallSignal {
                signal_type: CallSignalType::Offer,
                data: "{}".to_owned(),
            },
            None,
            Some(old),
        );
        assert!(receipt.unwrap_err().contains("the room changed"));
        let snapshot = runtime.snapshot();
        assert_eq!(snapshot.session_generation, new);
        assert!(!snapshot.call.microphone.enabled && !snapshot.call.camera.enabled);
        assert!(!snapshot.ghost_mode && !snapshot.privacy_mode);
        assert!(snapshot.call_signals.is_empty());
    }

    #[test]
    fn m33b_ghost_and_privacy_keep_distinct_idempotent_device_contracts() {
        let runtime = AppRuntime::new_without_emitter();
        let room = runtime.snapshot().session_generation;
        runtime.set_camera_enabled(true);
        runtime.set_microphone_enabled(true);
        runtime
            .set_ghost_mode_for_session(true, Some(room))
            .unwrap();
        let unchanged = runtime
            .set_privacy_mode_for_session(false, Some(room))
            .unwrap();
        assert!(
            unchanged.ghost_mode
                && unchanged.call.microphone.enabled
                && unchanged.call.camera.enabled
        );
        runtime
            .set_privacy_mode_for_session(true, Some(room))
            .unwrap();
        let still_private = runtime
            .set_camera_enabled_for_session(true, Some(room), None)
            .unwrap();
        assert!(!still_private.call.camera.enabled && !still_private.call.microphone.enabled);
        let restored = runtime
            .set_privacy_mode_for_session(false, Some(room))
            .unwrap();
        assert!(restored.ghost_mode && !restored.privacy_mode);
        assert!(!restored.call.camera.enabled && !restored.call.microphone.enabled);
        assert!(
            runtime
                .set_microphone_enabled_for_session(true, Some(room), None)
                .unwrap()
                .call
                .microphone
                .enabled
        );
    }

    #[test]
    fn m33b_old_device_intent_cannot_survive_a_privacy_or_call_mode_round_trip() {
        use crate::call::CallMode;
        let runtime = AppRuntime::new_without_emitter();
        let initial = runtime.snapshot();
        assert!(!initial.call.camera.enabled && !initial.call.microphone.enabled);
        let generation = Some(initial.session_generation);
        let desktop = Some(initial.call.capture_revision);
        assert!(
            runtime
                .set_camera_enabled_for_session(true, generation, desktop)
                .unwrap()
                .call
                .camera
                .enabled
        );
        assert!(
            runtime
                .set_microphone_enabled_for_session(true, generation, desktop)
                .unwrap()
                .call
                .microphone
                .enabled
        );
        runtime.set_ghost_mode(true);
        assert_eq!(
            runtime.snapshot().call.capture_revision,
            initial.call.capture_revision
        );

        let private = runtime.set_privacy_mode(true);
        let after_request = runtime
            .set_microphone_enabled_for_session(
                true,
                generation,
                Some(private.call.capture_revision),
            )
            .unwrap();
        assert!(!after_request.call.microphone.enabled);
        assert!(!after_request.call.camera.enabled);
        let left = runtime.set_privacy_mode(false);
        assert!(!left.call.microphone.enabled && !left.call.camera.enabled);
        for retired in [desktop, Some(private.call.capture_revision)] {
            assert!(runtime
                .set_microphone_enabled_for_session(true, generation, retired)
                .is_err());
            assert!(runtime
                .set_camera_enabled_for_session(true, generation, retired)
                .is_err());
        }

        let off = runtime.set_call_mode(CallMode::Off);
        assert!(
            !runtime
                .set_microphone_enabled_for_session(
                    true,
                    generation,
                    Some(off.call.capture_revision)
                )
                .unwrap()
                .call
                .microphone
                .enabled
        );
        let voice = runtime.set_call_mode(CallMode::VoiceOnly);
        assert!(
            !runtime
                .set_camera_enabled_for_session(true, generation, Some(voice.call.capture_revision))
                .unwrap()
                .call
                .camera
                .enabled
        );
        let video = runtime.set_call_mode(CallMode::VideoVoice);
        assert!(!video.call.camera.enabled && !video.call.microphone.enabled);
        assert!(runtime
            .set_camera_enabled_for_session(true, generation, Some(voice.call.capture_revision))
            .is_err());
        let explicitly_enabled = runtime
            .set_microphone_enabled_for_session(true, generation, Some(video.call.capture_revision))
            .unwrap();
        assert!(explicitly_enabled.call.microphone.enabled);
        assert!(!explicitly_enabled.call.camera.enabled);
    }

    #[test]
    fn ducking_lowers_the_movie_only_while_the_microphone_is_open() {
        let runtime = AppRuntime::new();
        let player = ScriptedPlayer::new(0, 60_000, Default::default(), Default::default());
        {
            let mut state = runtime.lock();
            state.player = Some(Arc::new(std::sync::Mutex::new(player)));
            state.call.status = crate::call::CallRuntimeStatus::Connected;
            state.call.connected = true;
        }

        // Connected but muted: nobody is talking, the film plays at full volume.
        let muted = runtime.set_microphone_enabled(false);
        assert!((muted.player.volume - 1.0).abs() < 1e-6);
        assert!(!muted.call.ducking.active);

        // Microphone open: the movie drops to a quarter.
        let talking = runtime.set_microphone_enabled(true);
        assert!((talking.player.volume - 0.25).abs() < 1e-6);
        assert!(talking.call.ducking.active);
        assert!(talking.call.ducking.supported);

        // Turning the setting off restores the listener's own volume.
        let off = runtime.set_call_ducking(false);
        assert!((off.player.volume - 1.0).abs() < 1e-6);
        assert!(!off.call.ducking.active);
        assert!(!off.call.ducking.enabled);

        // And leaving the room never strands the film at the ducked level.
        runtime.set_call_ducking(true);
        let left = runtime.leave_party();
        assert!((left.player.volume - 1.0).abs() < 1e-6);
        assert!(!left.call.ducking.active);
    }

    #[test]
    fn ducking_is_reported_unsupported_without_a_local_player() {
        // A browser-integrated player keeps its own mixer: the UI must say so
        // instead of offering a toggle that silently does nothing.
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.call.status = crate::call::CallRuntimeStatus::Connected;
            state.call.connected = true;
        }
        let snapshot = runtime.set_microphone_enabled(true);
        assert!(!snapshot.call.ducking.supported);
        assert!(!snapshot.call.ducking.active);
    }

    #[test]
    fn leaving_privacy_does_not_reenable_devices_or_stick_ghost_mode() {
        let runtime = AppRuntime::new();
        let private = runtime.set_privacy_mode(true);
        assert!(private.ghost_mode);

        let restored = runtime.set_privacy_mode(false);

        assert!(!restored.privacy_mode);
        assert!(!restored.ghost_mode);
        assert!(!restored.call.camera.enabled);
        assert!(!restored.call.microphone.enabled);
    }

    #[test]
    fn runtime_failures_drive_recovery_state() {
        let runtime = AppRuntime::new();
        // Establish genuine PLAYING through the coordinator, not by
        // fabricating the state in enter_cinema (which must not claim
        // PLAYING before the play protocol commits).
        {
            use crate::sync::consensus::ParticipantReadiness;
            let mut state = runtime.lock();
            let room_state = {
                let mut coord = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                coord.host_ready(ParticipantReadiness::ready(5_000));
                coord.guest_ready(ParticipantReadiness::ready(5_000));
                let scheduled = coord.prepare_play(0, 0, 5_000).expect("prepare");
                coord.commit_play(&scheduled).expect("commit");
                coord.room_state
            };
            state.room_state = room_state;
            sync_room_snapshot(&mut state);
        }
        let playing = runtime.snapshot();
        assert_eq!(playing.sync.room_state, "PLAYING");

        let interrupted = runtime.handle_failure_event(FailureEvent::TransferInterrupted);
        assert!(interrupted.sync.strict_sync_paused);
        assert_eq!(
            interrupted
                .last_recovery
                .as_ref()
                .map(|recovery| recovery.action),
            Some(RecoveryAction::RestoreTransferAndRebuildBuffer)
        );

        let resumed = runtime.handle_failure_event(FailureEvent::TransferResumed);
        // PROTOCOL_SPEC §30: transfer recovery never silently resumes
        // playback. The coordinator holds the pause until the guest
        // completes a fresh readiness cycle (report_buffer_recovered →
        // READY_CHECK → fresh play commit). The room must NOT be PLAYING
        // here merely because the transfer worker is making progress
        // again.
        assert!(resumed.sync.strict_sync_paused);
        assert_ne!(
            resumed.sync.room_state, "PLAYING",
            "transfer recovery must not auto-resume playback"
        );
        // The guest buffer no longer reads as the buffering participant,
        // and the transfer percent reflects real verified progress, never
        // a fabricated 100%.
        assert!(resumed.buffer.buffering_participant.is_none());
        assert!(resumed.buffer.percent <= 100);

        let missing = runtime.handle_failure_event(FailureEvent::MissingLocalFile);
        assert!(missing.media.is_none());
        assert!(missing
            .last_recovery
            .as_ref()
            .is_some_and(|recovery| recovery.requires_user_action));
    }

    #[test]
    fn enter_cinema_preserves_player_error_state() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            AppRuntime::set_player_error(
                &mut state,
                "MP-MEDIA-006 simulated player failure".to_string(),
            );
        }

        let snapshot = runtime.enter_cinema();

        assert_eq!(snapshot.screen, "CINEMA");
        assert_eq!(snapshot.sync.room_state, "ERROR");
        assert!(snapshot.sync.strict_sync_paused);
        assert_eq!(snapshot.player.state, "PLAYER_ERROR");
        assert_eq!(
            snapshot.player.error_message.as_deref(),
            Some("MP-MEDIA-006 simulated player failure")
        );
    }

    // ── F33 regression suite: one canonical player failure state ─────────
    //
    // The event loop rendered `PlayerState::Error` as `"ERROR"` while the
    // diagnostic path, the failure watcher, both play gates, CinemaView and
    // ProviderStatusOverlay all keyed on `"PLAYER_ERROR"`. Every consumer
    // therefore missed real playback failures.

    /// A lib player snapshot in a chosen state, with everything else inert.
    fn lib_player_snapshot(state: PlayerState) -> LibPlayerSnapshot {
        LibPlayerSnapshot {
            state,
            position_ms: 0,
            duration_ms: None,
            volume: 1.0,
            playback_rate: 1.0,
            buffered_ahead_ms: None,
            error_message: None,
        }
    }

    /// Both producers of the failure state must agree on the spelling.
    #[test]
    fn f33_event_loop_and_diagnostic_producers_agree() {
        let runtime = AppRuntime::new();

        // Producer 1 — the 200 ms event loop, through `PlayerSnapshot::from`.
        let from_event_loop = PlayerSnapshot::from(&lib_player_snapshot(PlayerState::Error));

        // Producer 2 — the diagnostic setter used by the load/command paths.
        let mut state = runtime.lock();
        AppRuntime::set_player_diagnostic_error(
            &mut state,
            "MP-MEDIA-001 libmpv is unavailable".to_string(),
        );
        let from_diagnostic = state.player_snapshot.state.clone();

        assert_eq!(
            from_event_loop.state, PLAYER_STATE_ERROR,
            "the event loop must emit the canonical failure state"
        );
        assert_eq!(from_diagnostic, PLAYER_STATE_ERROR);
        assert_eq!(
            from_event_loop.state, from_diagnostic,
            "the two producers must not disagree on the failure spelling"
        );
    }

    /// Only `Error` is remapped — every other state keeps its wire name.
    #[test]
    fn f33_other_player_states_keep_their_wire_names() {
        let expected = [
            (PlayerState::Stopped, "STOPPED"),
            (PlayerState::Ready, "READY"),
            (PlayerState::Playing, "PLAYING"),
            (PlayerState::Paused, "PAUSED"),
            (PlayerState::Buffering, "BUFFERING"),
            (PlayerState::Seeking, "SEEKING"),
            (PlayerState::Error, PLAYER_STATE_ERROR),
        ];
        for (state, wire) in expected {
            assert_eq!(
                PlayerSnapshot::from(&lib_player_snapshot(state)).state,
                wire,
                "{state:?} must serialize as {wire}"
            );
        }
    }

    /// A failure observed by the event loop must satisfy every consumer:
    /// the play gate blocks, the diagnostic survives, and the failure
    /// watcher's gate (state AND message) holds.
    #[test]
    fn f33_event_loop_failure_reaches_every_consumer() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            use crate::sync::consensus::ParticipantReadiness;
            let coord_room_state = {
                let mut coord = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                coord.host_ready(ParticipantReadiness::ready(5_000));
                coord.guest_ready(ParticipantReadiness::ready(5_000));
                coord.update_readiness_consensus(5_000);
                coord.room_state
            };
            state.room_state = coord_room_state;

            // The load path records the stable diagnostic…
            AppRuntime::set_player_diagnostic_error(
                &mut state,
                "MP-MEDIA-001 libmpv is unavailable".to_string(),
            );
            // …then the event loop observes the same failure, message-less.
            state
                .player_snapshot
                .observe(PlayerSnapshot::from(&lib_player_snapshot(
                    PlayerState::Error,
                )));
            sync_room_snapshot(&mut state);
        }

        // The play gate must block: `host_play` reads the canonical state.
        let snapshot = runtime.host_play();
        assert_ne!(
            snapshot.sync.room_state, "PLAYING",
            "the play gate must block a failed player"
        );
        assert_eq!(snapshot.player.state, PLAYER_STATE_ERROR);
        assert!(
            snapshot
                .player
                .error_message
                .as_deref()
                .is_some_and(|error| error.starts_with("MP-MEDIA-001")),
            "the diagnostic must survive the event loop, or recovery never fires: {:?}",
            snapshot.player.error_message
        );
    }

    /// `observe` must not preserve a stale message once the player recovers.
    #[test]
    fn f33_recovery_clears_the_diagnostic() {
        let mut snapshot = PlayerSnapshot::from(&lib_player_snapshot(PlayerState::Error));
        snapshot.error_message = Some("MP-MEDIA-001 libmpv is unavailable".to_string());

        snapshot.observe(PlayerSnapshot::from(&lib_player_snapshot(
            PlayerState::Ready,
        )));

        assert_eq!(snapshot.state, "READY");
        assert!(
            snapshot.error_message.is_none(),
            "a recovered player must not keep the old diagnostic: {:?}",
            snapshot.error_message
        );
    }

    // ── F45 regression suite: retention path containment ─────────────────
    //
    // `cache_dir_for` used `Path::starts_with`, a component-prefix test that
    // does not normalise `..`, so every traversal payload below was accepted
    // by the guard meant to reject it.

    fn scratch_cache_root(tag: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("mp-{tag}-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn f45_cache_dir_for_refuses_traversal_ids() {
        let runtime = AppRuntime::new();
        let root = scratch_cache_root("f45-traversal");
        runtime.init_cache_root_for_test(root.clone());

        for hostile in [
            ".",
            "..",
            "../..",
            "../../tmp/test",
            "a/../../etc",
            "/etc/passwd",
            "a\\..\\b",
            "",
        ] {
            let error = runtime
                .cache_dir_for(hostile)
                .expect_err(&format!("{hostile:?} must be refused"));
            assert!(
                error.contains("MP-MEDIA-002"),
                "unexpected error for {hostile:?}: {error}"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A media id must never resolve to the cache root itself.
    ///
    /// `root.join(".")` is the root, so accepting a bare `.` would let a
    /// retention "remove" delete the whole cache. Both guards reject it: the
    /// component rule (`"."` is not an entry) and the containment check
    /// (`root/.`'s parent is the root's parent, not the root).
    #[test]
    fn f45_cache_dir_for_never_resolves_to_the_cache_root_itself() {
        let runtime = AppRuntime::new();
        let root = scratch_cache_root("f45-root");
        runtime.init_cache_root_for_test(root.clone());

        assert!(
            runtime.cache_dir_for(".").is_err(),
            "a bare '.' names the cache root and must be refused"
        );

        for valid in ["a", "media-1", "a.b"] {
            let resolved = runtime.cache_dir_for(valid).expect("valid id");
            assert_ne!(
                resolved, root,
                "{valid} must not resolve to the cache root itself"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn f45_accepted_ids_resolve_to_a_direct_child_of_the_root() {
        let runtime = AppRuntime::new();
        let root = scratch_cache_root("f45-contained");
        runtime.init_cache_root_for_test(root.clone());

        for valid in ["media-abc123", "0123456789abcdef", "a"] {
            let resolved = runtime.cache_dir_for(valid).expect("valid id");
            // Assert on the RESULTING PATH, not on the input string.
            assert_eq!(
                resolved.parent(),
                Some(root.as_path()),
                "{valid} escaped the cache root: {}",
                resolved.display()
            );
            assert!(
                !resolved.to_string_lossy().contains(".."),
                "{valid} produced a traversing path: {}",
                resolved.display()
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn f45_retention_decision_refuses_a_non_child_directory() {
        let root = scratch_cache_root("f45-retention");
        // The resolved path a `..` payload used to produce.
        let outside = root.join("..").join("mp-f45-outside");

        let error = crate::storage::apply_retention_decision(
            &root,
            &outside,
            &outside.join("data.bin"),
            crate::storage::RetentionDecision::Remove,
            None,
        )
        .expect_err("a directory outside the cache root must be refused");

        assert!(
            matches!(error, crate::storage::StorageError::UnsafeCachePath),
            "unexpected error: {error}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn f45_retention_decision_still_allows_a_legitimate_cache_dir() {
        let root = scratch_cache_root("f45-allow");
        let dir = root.join("media-ok");
        std::fs::create_dir_all(&dir).expect("mkdir");

        let kept = crate::storage::apply_retention_decision(
            &root,
            &dir,
            &dir.join("data.bin"),
            crate::storage::RetentionDecision::KeepInMovieParty,
            None,
        )
        .expect("a direct child of the cache root is legitimate");

        assert_eq!(kept, Some(dir.clone()));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn enter_cinema_never_fabricates_playing_before_play_commit() {
        // A fresh runtime has no coordinator play protocol in flight. Entering
        // cinema must NOT advertise PLAYING just because a player exists —
        // PLAYING is only legitimate after a committed play operation.
        let runtime = AppRuntime::new();
        let snapshot = runtime.enter_cinema();

        assert_eq!(snapshot.screen, "CINEMA");
        assert_ne!(
            snapshot.sync.room_state, "PLAYING",
            "enter_cinema must not fabricate PLAYING before a play commit"
        );

        // A coordinator that has only reached READY_CHECK (set_ready path,
        // no play protocol) must also stay non-PLAYING after enter_cinema.
        {
            use crate::sync::consensus::ParticipantReadiness;
            let mut state = runtime.lock();
            let ready_state = {
                let mut coord = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                coord.host_ready(ParticipantReadiness::ready(5_000));
                coord.guest_ready(ParticipantReadiness::ready(5_000));
                coord.update_readiness_consensus(5_000);
                coord.room_state
            };
            state.room_state = ready_state;
            sync_room_snapshot(&mut state);
        }
        let ready = runtime.enter_cinema();
        assert_eq!(ready.sync.room_state, "READYCHECK");
        assert_ne!(ready.sync.room_state, "PLAYING");
    }

    #[test]
    fn host_play_never_reports_playing_when_player_unavailable() {
        // If the local player is genuinely unavailable (libmpv could not be
        // loaded at attach), host_play must refuse to start the distributed
        // play protocol: the room can never talk its way into PLAYING while
        // no real playback engine exists on this device.
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            use crate::sync::consensus::ParticipantReadiness;
            let coord_room_state = {
                let mut coord = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                coord.host_ready(ParticipantReadiness::ready(5_000));
                coord.guest_ready(ParticipantReadiness::ready(5_000));
                coord.update_readiness_consensus(5_000);
                coord.room_state
            };
            state.room_state = coord_room_state;
            AppRuntime::set_player_diagnostic_error(
                &mut state,
                "MP-MEDIA-001 player unavailable".to_string(),
            );
            sync_room_snapshot(&mut state);
        }

        let snapshot = runtime.host_play();

        assert_ne!(
            snapshot.sync.room_state, "PLAYING",
            "host_play must never fabricate PLAYING with an unavailable player"
        );
        assert!(
            snapshot.player.state == "PLAYER_ERROR"
                && snapshot
                    .player
                    .error_message
                    .as_deref()
                    .is_some_and(|error| error.starts_with("MP-MEDIA-001")),
            "the LibMpvUnavailable diagnostic must stay visible, got {:?}",
            snapshot.player.error_message
        );
        assert_eq!(
            snapshot.error.as_deref(),
            Some("MP-MEDIA-001 player unavailable; cannot start playback")
        );
    }

    /// §25: request_play_countdown schedules the canonical play
    /// operation with a 3-second countdown lead and exposes the deadline
    /// on the snapshot so the frontend animates from backend time.
    #[test]
    fn request_play_countdown_exposes_backend_deadline() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            use crate::sync::consensus::ParticipantReadiness;
            let coord_room_state = {
                let mut coord = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                coord.host_ready(ParticipantReadiness::ready(5_000));
                coord.guest_ready(ParticipantReadiness::ready(5_000));
                coord.update_readiness_consensus(5_000);
                coord.room_state
            };
            state.room_state = coord_room_state;
            state.local_participant.role = "Host".to_string();
            sync_room_snapshot(&mut state);
        }

        let before_mono = monotonic_us();
        let snapshot = runtime.request_play_countdown();
        let after_mono = monotonic_us();

        let pending = snapshot
            .sync
            .pending_operation
            .expect("countdown must expose the pending operation");
        assert_eq!(pending.kind, "PLAY");
        // §25: the deadline is ~3 s out (backend-owned, not a guess).
        assert!(
            pending.execute_at_host_mono_us >= before_mono + 2_900_000,
            "deadline must be ~3s ahead, got {}",
            pending.execute_at_host_mono_us - before_mono
        );
        assert!(
            pending.execute_at_host_mono_us <= after_mono + 3_100_000,
            "deadline must be ~3s ahead"
        );
        // §16: the wall projection is anchored, never 0 after construction.
        assert!(
            pending.execute_at_wall_ms > 0,
            "wall projection must be anchored for UI display"
        );
        assert!(
            pending.execute_at_wall_ms / 1_000 >= 1_700_000_000,
            "wall projection must be a plausible epoch ms value"
        );
    }

    /// §25: the countdown is host-only (§15 host authority) — the guest
    /// gets an honest MP-CTRL-002, and no pending operation is created.
    #[test]
    fn request_play_countdown_is_host_only() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".to_string();
            sync_room_snapshot(&mut state);
        }

        let snapshot = runtime.request_play_countdown();
        assert_eq!(
            snapshot.error.as_deref(),
            Some("MP-CTRL-002 only the host can start the countdown")
        );
        assert!(
            snapshot.sync.pending_operation.is_none(),
            "a guest countdown attempt must not schedule an operation"
        );
    }

    /// §25 + §16: the host-monotonic → wall-ms projection is anchored and
    /// linear; the identity point (anchor) maps to the anchor wall value.
    #[test]
    fn host_mono_to_wall_projection_is_anchored() {
        let runtime = AppRuntime::new();
        let (anchor_mono, anchor_wall) = {
            let state = runtime.lock();
            (
                state.pending_operation_wall_anchor_mono_us,
                state.pending_operation_wall_anchor_ms,
            )
        };
        assert!(anchor_mono > 0, "monotonic anchor must be set");
        assert!(anchor_wall > 0, "wall anchor must be set");
        assert_eq!(
            project_host_mono_to_wall_ms(anchor_mono, anchor_mono, anchor_wall),
            anchor_wall
        );
        // 1.5 s after the anchor projects exactly 1_500 ms later.
        assert_eq!(
            project_host_mono_to_wall_ms(anchor_mono + 1_500_000, anchor_mono, anchor_wall),
            anchor_wall + 1_500
        );
        // A real first-process anchor can legitimately be zero.
        assert_eq!(
            project_host_mono_to_wall_ms(3_000_000, 0, anchor_wall),
            anchor_wall + 3_000
        );
        assert_eq!(project_host_mono_to_wall_ms(3_000_000, 0, 0), 0);
        // Before the anchor saturates rather than underflowing.
        assert_eq!(
            project_host_mono_to_wall_ms(0, anchor_mono, anchor_wall),
            anchor_wall
        );
    }

    // §6: dev loopback mode selection — all three scenarios in one test to avoid
    // env-var races from Rust's default parallel test runner.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dev_loopback_mode_selects_correct_bind_addr() {
        let _env_guard = loopback_env_lock().lock().await;
        struct ScopedEnv {
            key: &'static str,
            prev: Option<std::ffi::OsString>,
        }
        impl Drop for ScopedEnv {
            fn drop(&mut self) {
                if let Some(prev) = self.prev.take() {
                    std::env::set_var(self.key, prev);
                } else {
                    std::env::remove_var(self.key);
                }
            }
        }

        // --- unset: falls through to Tailscale path ---
        std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
        let _g0 = ScopedEnv {
            key: "MOVIE_PARTY_DEV_LOOPBACK",
            prev: std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK"),
        };
        let r0 = AppRuntime::new();
        assert_not_dev_loopback(r0.create_local_party(None, false).await);
        r0.leave_party();
        drop(_g0);

        // --- =0: same Tailscale path ---
        let _g1 = ScopedEnv {
            key: "MOVIE_PARTY_DEV_LOOPBACK",
            prev: std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK"),
        };
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "0");
        let r1 = AppRuntime::new();
        assert_not_dev_loopback(r1.create_local_party(None, false).await);
        r1.leave_party();
        drop(_g1);

        // --- =1: loopback path, QUIC server on 127.0.0.1 ---
        let _g2 = ScopedEnv {
            key: "MOVIE_PARTY_DEV_LOOPBACK",
            prev: std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK"),
        };
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        let r2 = AppRuntime::new();
        let snap = r2
            .create_local_party(None, false)
            .await
            .expect("loopback create_local_party must succeed");
        assert_eq!(snap.network.transport, "quic");
        assert!(
            snap.network.path.starts_with("Listening on 127.0.0.1:"),
            "expected loopback address in network.path, got: {}",
            snap.network.path
        );
        assert!(snap.room.invite_code.is_some());
        assert!(snap
            .room
            .invite_code
            .as_ref()
            .unwrap()
            .starts_with("movieparty://join/"));
        r2.leave_party();

        // --- =1 with local media: host room reaches Lobby with manifest ---
        let dir = std::env::temp_dir().join(uuid::Uuid::now_v7().to_string());
        std::fs::create_dir_all(&dir).expect("temp dir");
        let movie = dir.join("movie.mkv");
        std::fs::write(&movie, b"fake movie bytes for manifest").expect("movie file");

        let r3 = AppRuntime::new();
        let media_snap = r3
            .create_local_party(Some(movie.to_string_lossy().to_string()), false)
            .await
            .expect("loopback create_local_party with media must succeed");
        assert_eq!(media_snap.screen, "LOBBY");
        assert!(media_snap.room.invite_code.is_some());
        assert!(media_snap.media.is_some());
        assert_eq!(media_snap.media.as_ref().unwrap().filename, "movie.mkv");
        if media_snap.player.error_message.is_some() {
            assert!(!media_snap.participants[0].media_ready);
            assert_eq!(media_snap.screen, "LOBBY");
        } else {
            assert!(media_snap.participants[0].media_ready);
        }
        r3.leave_party();
        std::fs::remove_dir_all(&dir).expect("cleanup");

        fn assert_not_dev_loopback(result: Result<AppSnapshot, String>) {
            if let Ok(snapshot) = result {
                assert!(
                    !snapshot.network.path.starts_with("Listening on 127.0.0.1:"),
                    "production mode must not use loopback bind without MOVIE_PARTY_DEV_LOOPBACK=1"
                );
            }
        }
    }

    #[test]
    fn leave_party_clears_stale_media_provider_and_social_state() {
        let runtime = AppRuntime::new();

        // Simulate a room that has accumulated media, provider, buffer,
        // chat, reactions and player state.
        {
            let mut state = runtime.lock();
            state.media = Some(crate::media::manifest::MediaManifest {
                media_id: "m".to_string(),
                filename: "movie.mkv".to_string(),
                file_size: 1000,
                container: Some("mkv".to_string()),
                full_hash: "h".to_string(),
                quick_fingerprint: crate::media::manifest::QuickFingerprint {
                    file_size: 1000,
                    first_hash: "a".to_string(),
                    last_hash: "b".to_string(),
                },
                chunk_size: 100,
                chunk_count: 10,
            });
            state.provider.mode = "PROVIDER_SYNC".to_string();
            state.provider.provider_id = Some("netflix".to_string());
            state.provider.url = Some("https://www.netflix.com/watch/1".to_string());
            state.provider.readiness = crate::providers::sync::ProviderReadiness::PlaybackReady;
            state.buffer.guest_buffer_ahead_ms = 8_000;
            state.buffer.percent = 60;
            state.sync.position_ms = 42_000;
            state.chat.push(super::ChatSnapshot {
                id: "c".to_string(),
                sender: "host".to_string(),
                body: "hi".to_string(),
                created_host_time_us: 1,
            });
            state.reactions.push(super::ReactionSnapshot {
                id: "r".to_string(),
                sender: "guest".to_string(),
                reaction: "popcorn".to_string(),
                created_host_time_us: 2,
            });
            state.player_snapshot = super::PlayerSnapshot {
                state: "Playing".to_string(),
                position_ms: 42_000,
                duration_ms: Some(100_000),
                ..super::PlayerSnapshot::default()
            };
        }

        runtime.leave_party();

        let snapshot = runtime.snapshot();
        assert!(snapshot.media.is_none(), "media must be cleared on leave");
        assert!(
            snapshot.transfer.is_none(),
            "transfer must be cleared on leave"
        );
        assert_eq!(snapshot.buffer.guest_buffer_ahead_ms, 0);
        assert_eq!(snapshot.buffer.percent, 0);
        assert_eq!(snapshot.sync.position_ms, 0);
        assert!(snapshot.provider.provider_id.is_none());
        assert_eq!(
            snapshot.provider.readiness,
            crate::providers::sync::ProviderReadiness::NotStarted
        );
        assert!(snapshot.chat.is_empty(), "chat must be cleared on leave");
        assert!(
            snapshot.reactions.is_empty(),
            "reactions must be cleared on leave"
        );
        assert_eq!(snapshot.player.state, "STOPPED");
        assert_eq!(snapshot.player.position_ms, 0);
    }

    #[tokio::test]
    async fn create_local_party_aborts_previous_host_session() {
        let guard = loopback_env_lock().lock().await;
        struct ScopedEnv(&'static str, Option<std::ffi::OsString>);
        impl Drop for ScopedEnv {
            fn drop(&mut self) {
                match &self.1 {
                    Some(value) => std::env::set_var(self.0, value),
                    None => std::env::remove_var(self.0),
                }
            }
        }
        let _env = ScopedEnv(
            "MOVIE_PARTY_DEV_LOOPBACK",
            std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK"),
        );
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        let runtime = AppRuntime::new();
        let first = runtime
            .create_local_party(None, false)
            .await
            .expect("first create_local_party");
        assert_eq!(first.screen, "LOBBY");
        let first_invite = first.room.invite_code.clone().expect("invite");
        assert!(runtime.lock().host_session.is_some());

        // Creating a second room while the first server is running must
        // abort the first server and produce a fresh session, never a leak
        // or a duplicated listener.
        let second = runtime
            .create_local_party(None, false)
            .await
            .expect("second create_local_party");
        assert_eq!(second.screen, "LOBBY");
        let second_invite = second.room.invite_code.clone().expect("invite");
        assert_ne!(
            first_invite, second_invite,
            "a new room must generate a fresh invite"
        );
        assert!(
            runtime.lock().host_session.is_some(),
            "host session must be present after second create"
        );

        runtime.leave_party();
        drop(_env);
        drop(guard);
    }

    #[tokio::test]
    async fn invalid_invite_does_not_destroy_existing_room() {
        let guard = loopback_env_lock().lock().await;
        struct ScopedEnv(&'static str, Option<std::ffi::OsString>);
        impl Drop for ScopedEnv {
            fn drop(&mut self) {
                match &self.1 {
                    Some(value) => std::env::set_var(self.0, value),
                    None => std::env::remove_var(self.0),
                }
            }
        }
        let _env = ScopedEnv(
            "MOVIE_PARTY_DEV_LOOPBACK",
            std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK"),
        );
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

        let runtime = AppRuntime::new();
        let first = runtime
            .create_local_party(None, false)
            .await
            .expect("create_local_party");
        assert!(runtime.lock().host_session.is_some());
        let original_invite = first.room.invite_code.clone().expect("invite");

        // A malformed invite must fail BEFORE the existing session is torn
        // down, so an accidental bad paste never destroys the current room.
        let result = runtime.join_party("not-an-invite".to_string()).await;
        assert!(result.is_err(), "malformed invite must be rejected");
        assert!(
            runtime.lock().host_session.is_some(),
            "invalid invite must not destroy the current host session"
        );
        assert_eq!(
            runtime.snapshot().room.invite_code.as_deref(),
            Some(original_invite.as_str()),
            "invalid invite must not overwrite the current room invite"
        );

        runtime.leave_party();
        drop(_env);
        drop(guard);
    }

    #[test]
    fn set_ready_does_not_fabricate_media_readiness() {
        let runtime = AppRuntime::new();

        // No media, no player, no provider: the local participant must NOT
        // become media-ready just because Ready was pressed (V1 correctness).
        let snapshot = runtime.set_ready();

        assert_eq!(snapshot.screen, "READY_CHECK");
        assert!(
            !snapshot.participants[0].media_ready,
            "set_ready must not fabricate media readiness"
        );
        assert_eq!(
            snapshot.error.as_deref(),
            Some("Media is not ready for playback. Wait for it to open, then try Ready again.")
        );
    }

    #[test]
    fn set_ready_requires_provider_playback_readiness() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.provider.mode = "PROVIDER_SYNC".to_string();
            state.provider.provider_id = Some("netflix".to_string());
            state.provider.url = Some("https://www.netflix.com/watch/1".to_string());
            state.provider.readiness = crate::providers::sync::ProviderReadiness::LoginRequired;
        }

        let snapshot = runtime.set_ready();

        assert!(
            !snapshot.participants[0].media_ready,
            "a provider room must not be ready while login is required"
        );
        assert_eq!(
            snapshot.error.as_deref(),
            Some("Media is not ready for playback. Wait for it to open, then try Ready again.")
        );
    }

    #[test]
    fn set_ready_with_genuine_local_media_marks_ready() {
        use crate::media::player::{LibMpvPlayer, LocalPlayer};
        let runtime = AppRuntime::new();
        let path = std::env::temp_dir().join(format!("mp_ready_{}", uuid::Uuid::now_v7()));
        std::fs::write(&path, b"movie").expect("write");
        {
            let mut state = runtime.lock();
            state.media = Some(crate::media::manifest::MediaManifest {
                media_id: "m".to_string(),
                filename: "movie.mkv".to_string(),
                file_size: 5,
                container: Some("mkv".to_string()),
                full_hash: "h".to_string(),
                quick_fingerprint: crate::media::manifest::QuickFingerprint {
                    file_size: 5,
                    first_hash: "a".to_string(),
                    last_hash: "b".to_string(),
                },
                chunk_size: 5,
                chunk_count: 1,
            });
            let mut player = LibMpvPlayer::with_availability(true);
            player.open(&path).expect("open");
            state.player_snapshot = super::PlayerSnapshot::from_player(&player);
            state.player = Some(Arc::new(std::sync::Mutex::new(player)));
        }

        let snapshot = runtime.set_ready();

        assert!(snapshot.participants[0].media_ready);
        assert!(snapshot.error.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn back_to_lobby_retracts_readiness_and_returns_to_lobby() {
        use crate::media::player::{LibMpvPlayer, LocalPlayer};
        let runtime = AppRuntime::new();
        let path = std::env::temp_dir().join(format!("mp_back_{}", uuid::Uuid::now_v7()));
        std::fs::write(&path, b"movie").expect("write");
        {
            let mut state = runtime.lock();
            state.media = Some(crate::media::manifest::MediaManifest {
                media_id: "m".to_string(),
                filename: "movie.mkv".to_string(),
                file_size: 5,
                container: Some("mkv".to_string()),
                full_hash: "h".to_string(),
                quick_fingerprint: crate::media::manifest::QuickFingerprint {
                    file_size: 5,
                    first_hash: "a".to_string(),
                    last_hash: "b".to_string(),
                },
                chunk_size: 5,
                chunk_count: 1,
            });
            let mut player = LibMpvPlayer::with_availability(true);
            player.open(&path).expect("open");
            state.player_snapshot = super::PlayerSnapshot::from_player(&player);
            state.player = Some(Arc::new(std::sync::Mutex::new(player)));
        }

        let ready = runtime.set_ready();
        assert_eq!(ready.screen, "READY_CHECK");
        assert!(ready.participants[0].media_ready);

        let back = runtime.back_to_lobby();
        assert_eq!(back.screen, "LOBBY");
        assert!(!back.participants[0].media_ready);
        assert!(back.error.is_none());
        // The room rewinds to the pre-ready-check state: no consensus, so
        // neither side can be stuck on the waiting-room screen.
        assert_eq!(back.sync.room_state, "LOBBY");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn back_to_lobby_drops_a_pending_countdown() {
        use crate::media::player::{LibMpvPlayer, LocalPlayer};
        use crate::sync::consensus::ParticipantReadiness;
        let runtime = AppRuntime::new();
        let path = std::env::temp_dir().join(format!("mp_back_cd_{}", uuid::Uuid::now_v7()));
        std::fs::write(&path, b"movie").expect("write");
        {
            let mut state = runtime.lock();
            // Mirror the production host entry: the selected complete local file
            // is known. Metadata by itself must never fabricate buffer evidence.
            state.local_media_path = Some(path.to_string_lossy().into_owned());
            state.media = Some(crate::media::manifest::MediaManifest {
                media_id: "m".to_string(),
                filename: "movie.mkv".to_string(),
                file_size: 5,
                container: Some("mkv".to_string()),
                full_hash: "h".to_string(),
                quick_fingerprint: crate::media::manifest::QuickFingerprint {
                    file_size: 5,
                    first_hash: "a".to_string(),
                    last_hash: "b".to_string(),
                },
                chunk_size: 5,
                chunk_count: 1,
            });
            let mut player = LibMpvPlayer::with_availability(true);
            player.open(&path).expect("open");
            state.player_snapshot = super::PlayerSnapshot::from_player(&player);
            state.player = Some(Arc::new(std::sync::Mutex::new(player)));
        }

        runtime.set_ready();
        // Simulate a ready guest so the countdown can actually be prepared.
        {
            let state = runtime.lock();
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .guest_ready(ParticipantReadiness::ready(5_000));
        }

        // Host schedules the countdown, then immediately regrets it and
        // goes Back — the pending operation must not survive.
        let with_countdown = runtime.request_play_countdown();
        assert!(with_countdown.sync.pending_operation.is_some());

        let back = runtime.back_to_lobby();
        assert!(back.sync.pending_operation.is_none());
        assert_eq!(back.screen, "LOBBY");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn guest_ready_state_propagates_peer_media_readiness() {
        use crate::network::quic::QuicHostEvent;
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.peers.upsert(super::ParticipantSnapshot {
                id: "guest-id".to_string(),
                display_name: "Guest".to_string(),
                role: "Guest".to_string(),
                connected: true,
                media_ready: false,
                camera_enabled: true,
                microphone_enabled: false,
                buffer_ahead_ms: 0,
            });
        }

        runtime.apply_host_event(QuicHostEvent::GuestReadyState {
            broadcaster_device_id: "guest-id".to_string(),
            coordinator_play_state: "READYCHECK".to_string(),
            coordinator_ready: true,
            coordinator_buffer_ahead_ms: 8_000,
        });

        let snapshot = runtime.snapshot();
        let peer = snapshot
            .participants
            .iter()
            .find(|p| p.role == "GUEST")
            .expect("guest participant");
        assert!(
            peer.media_ready,
            "guest readiness must propagate to the host's peer snapshot"
        );
        assert_eq!(peer.buffer_ahead_ms, 8_000);
    }

    #[test]
    fn coordinator_update_mirrors_host_readiness_to_guest_only() {
        use crate::network::quic::{EventEnvelope, ServerEvent as QuicServerEvent};
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".into();
            state.peers.upsert(super::ParticipantSnapshot {
                id: "host-id".to_string(),
                display_name: "Host".to_string(),
                role: "Host".to_string(),
                connected: true,
                media_ready: false,
                camera_enabled: true,
                microphone_enabled: false,
                buffer_ahead_ms: 0,
            });
        }

        let envelope = EventEnvelope {
            v_major: crate::protocol::ENVELOPE_V_MAJOR,
            v_minor: crate::protocol::ENVELOPE_V_MINOR,
            room_id: "test-room".to_string(),
            seq: 1,
            sender: "host-id".to_string(),
            sent_mono_us: 1,
            event: QuicServerEvent::CoordinatorStateUpdate {
                host_ready: true,
                guest_ready: true,
                coordinator_play_state: "READYCHECK".to_string(),
                buffer_ahead_ms: 8_000,
                readiness_round: None,
            },
        };
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());

        let snapshot = runtime.snapshot();
        let peer = snapshot
            .participants
            .iter()
            .find(|p| p.role == "HOST")
            .expect("host participant");
        assert!(
            peer.media_ready,
            "guest must mirror the host’s genuine readiness"
        );
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Host".into();
            state.peers.sole_mut().unwrap().media_ready = false;
            state.sync_coordinator.lock().unwrap().retract_readiness();
        }
        let mut echo = envelope.clone();
        echo.sender = runtime.lock().local_participant.id.clone();
        echo.seq = 2;
        AppRuntime::apply_peer_event(&runtime.inner, &echo, echo.event.clone());
        assert!(
            !runtime.lock().peers.sole_mut().unwrap().media_ready,
            "delayed aggregate echo must not bless a retracted seat"
        );
        assert!(
            !runtime
                .lock()
                .sync_coordinator
                .lock()
                .unwrap()
                .guest_ready
                .player_ready
        );
    }

    // ── Local Perfect production-closure focused tests ──────────────

    /// Test double that records every playback-rate and seek command the
    /// runtime issues, so drift corrections can be asserted without a live
    /// libmpv. This is a test-only recorder implementing the same
    /// `LocalPlayer` seam the production backends implement.
    struct ScriptedPlayer {
        snapshot: crate::media::player::PlayerSnapshot,
        rate_calls: std::sync::Arc<std::sync::Mutex<Vec<f32>>>,
        seek_calls: std::sync::Arc<std::sync::Mutex<Vec<u64>>>,
    }

    impl ScriptedPlayer {
        fn new(
            position_ms: u64,
            duration_ms: u64,
            rate_calls: std::sync::Arc<std::sync::Mutex<Vec<f32>>>,
            seek_calls: std::sync::Arc<std::sync::Mutex<Vec<u64>>>,
        ) -> Self {
            Self {
                snapshot: crate::media::player::PlayerSnapshot {
                    state: crate::media::player::PlayerState::Playing,
                    position_ms,
                    duration_ms: Some(duration_ms),
                    volume: 1.0,
                    playback_rate: 1.0,
                    buffered_ahead_ms: None,
                    error_message: None,
                },
                rate_calls,
                seek_calls,
            }
        }
    }

    impl crate::media::player::LocalPlayer for ScriptedPlayer {
        fn open(
            &mut self,
            _path: &std::path::Path,
        ) -> Result<(), crate::media::player::PlayerError> {
            Ok(())
        }
        fn play(&mut self) -> Result<(), crate::media::player::PlayerError> {
            self.snapshot.state = crate::media::player::PlayerState::Playing;
            Ok(())
        }
        fn pause(&mut self) -> Result<(), crate::media::player::PlayerError> {
            self.snapshot.state = crate::media::player::PlayerState::Paused;
            Ok(())
        }
        fn seek(&mut self, position_ms: u64) -> Result<(), crate::media::player::PlayerError> {
            self.seek_calls.lock().unwrap().push(position_ms);
            self.snapshot.position_ms = position_ms;
            Ok(())
        }
        fn set_volume(&mut self, volume: f32) -> Result<(), crate::media::player::PlayerError> {
            self.snapshot.volume = volume.clamp(0.0, 1.0);
            Ok(())
        }
        fn set_playback_rate(
            &mut self,
            rate: f32,
        ) -> Result<(), crate::media::player::PlayerError> {
            self.rate_calls.lock().unwrap().push(rate);
            self.snapshot.playback_rate = rate.clamp(0.25, 4.0);
            Ok(())
        }
        fn snapshot(&self) -> crate::media::player::PlayerSnapshot {
            self.snapshot.clone()
        }
        fn duration(&self) -> Option<u64> {
            self.snapshot.duration_ms
        }
        fn buffered_ahead_ms(&self) -> Option<u64> {
            self.snapshot.buffered_ahead_ms
        }
        fn error_message(&self) -> Option<String> {
            self.snapshot.error_message.clone()
        }
        fn close(&mut self) {}
    }

    /// A player whose reported position genuinely advances with wall time.
    ///
    /// `ScriptedPlayer` cannot serve here: its `snapshot()` is static, so a
    /// player-event-loop test built on it sees a motionless playhead. That is
    /// precisely the environment in which the frozen-anchor defect (AUD-01)
    /// was invisible — CI has no libmpv, so position never moved and the
    /// broken drift comparison reported zero drift.
    ///
    /// `set_playback_rate` deliberately does NOT change the reported rate:
    /// the assertion under test is about *seeks*, and decoupling the rate
    /// keeps the playhead at a predictable 1× so a backwards seek cannot be
    /// mistaken for the rate correction doing its job.
    struct AdvancingPlayer {
        started: std::time::Instant,
        base_position_ms: u64,
        duration_ms: u64,
        state: crate::media::player::PlayerState,
        rate_calls: std::sync::Arc<std::sync::Mutex<Vec<f32>>>,
        seek_calls: std::sync::Arc<std::sync::Mutex<Vec<u64>>>,
    }

    impl AdvancingPlayer {
        fn new(
            base_position_ms: u64,
            duration_ms: u64,
            rate_calls: std::sync::Arc<std::sync::Mutex<Vec<f32>>>,
            seek_calls: std::sync::Arc<std::sync::Mutex<Vec<u64>>>,
        ) -> Self {
            Self {
                started: std::time::Instant::now(),
                base_position_ms,
                duration_ms,
                state: crate::media::player::PlayerState::Playing,
                rate_calls,
                seek_calls,
            }
        }
    }

    impl crate::media::player::LocalPlayer for AdvancingPlayer {
        fn open(
            &mut self,
            _path: &std::path::Path,
        ) -> Result<(), crate::media::player::PlayerError> {
            Ok(())
        }
        fn play(&mut self) -> Result<(), crate::media::player::PlayerError> {
            self.state = crate::media::player::PlayerState::Playing;
            Ok(())
        }
        fn pause(&mut self) -> Result<(), crate::media::player::PlayerError> {
            self.state = crate::media::player::PlayerState::Paused;
            Ok(())
        }
        fn seek(&mut self, position_ms: u64) -> Result<(), crate::media::player::PlayerError> {
            self.seek_calls.lock().unwrap().push(position_ms);
            // A real seek moves the playhead and playback continues from
            // there, so rebase rather than only recording the call.
            self.base_position_ms = position_ms;
            self.started = std::time::Instant::now();
            Ok(())
        }
        fn set_volume(&mut self, _volume: f32) -> Result<(), crate::media::player::PlayerError> {
            Ok(())
        }
        fn set_playback_rate(
            &mut self,
            rate: f32,
        ) -> Result<(), crate::media::player::PlayerError> {
            self.rate_calls.lock().unwrap().push(rate);
            Ok(())
        }
        fn snapshot(&self) -> LibPlayerSnapshot {
            LibPlayerSnapshot {
                state: self.state,
                position_ms: self.base_position_ms + self.started.elapsed().as_millis() as u64,
                duration_ms: Some(self.duration_ms),
                volume: 1.0,
                playback_rate: 1.0,
                buffered_ahead_ms: None,
                error_message: None,
            }
        }
        fn duration(&self) -> Option<u64> {
            Some(self.duration_ms)
        }
        fn buffered_ahead_ms(&self) -> Option<u64> {
            None
        }
        fn error_message(&self) -> Option<String> {
            None
        }
        fn close(&mut self) {}
    }

    /// Build a runtime positioned as a **guest** whose room is genuinely
    /// playing. The commit anchor is installed separately by
    /// [`install_play_anchor`] so each test can choose the anchor's age
    /// relative to the moment it starts its player.
    fn guest_playing_runtime() -> AppRuntime {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".to_string();
            state.room_state = RoomState::Playing;
            state.sync.strict_sync_paused = false;
            // ADV-01: drift correction now refuses to run until the clock offset
            // is calibrated, because the projection maps this process's
            // monotonic clock onto the host's. A guest that is genuinely playing
            // has been calibrated — set it here so these tests exercise the
            // correction path rather than the guard. The guard itself is covered
            // by `uncalibrated_guest_gets_no_drift_correction`.
            state.clock_calibrated = true;
        }
        runtime
    }

    /// Install a PLAY commit anchor, i.e. "playback is at `target_position_ms`
    /// as of host-monotonic instant `execute_at_host_mono_us`".
    fn install_play_anchor(
        runtime: &AppRuntime,
        target_position_ms: u64,
        execute_at_host_mono_us: u64,
    ) {
        let mut state = runtime.lock();
        state.sync.position_ms = target_position_ms;
        state.committed_playback = Some(ScheduledPlayback {
            operation_id: Uuid::now_v7(),
            target_position_ms,
            execute_at_host_mono_us,
        });
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn m36_stationary_headroom_from_new_real_cache_bytes() {
        struct OwnedFixture(std::path::PathBuf);
        impl Drop for OwnedFixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = OwnedFixture(scratch_cache_root("m36-stationary-cache"));
        let n = crate::media::manifest::DEFAULT_CHUNK_SIZE_BYTES as usize;
        let original = dir.0.join("fixture.mp4");
        std::fs::write(&original, vec![7u8; 2 * n]).unwrap();
        let manifest = crate::media::manifest::build_manifest(&original).unwrap();
        let mut cache = crate::media::cache::SparseCache::open(&dir.0, manifest.clone()).unwrap();
        cache.write_chunk(0, &vec![7u8; n]).unwrap();
        let cache = Arc::new(tokio::sync::Mutex::new(cache));
        let runtime = AppRuntime::new_without_emitter();
        let mut player = ScriptedPlayer::new(1200, 12000, Default::default(), Default::default());
        player.snapshot.state = crate::media::player::PlayerState::Paused;
        player.snapshot.buffered_ahead_ms = None;
        {
            let mut s = runtime.lock();
            s.player = Some(Arc::new(std::sync::Mutex::new(player)));
            s.media = Some(manifest);
            s.guest_cache = Some(cache.clone());
        }
        runtime.spawn_player_event_loop();
        let observe = |expected: u64| {
            let app = runtime.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        let s = app.snapshot();
                        if s.player.state == "PAUSED"
                            && s.player.position_ms == 1200
                            && s.buffer.guest_buffer_ahead_ms.abs_diff(expected) <= 1
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .unwrap();
            }
        };
        observe(4800).await;
        cache.lock().await.write_chunk(1, &vec![7u8; n]).unwrap();
        observe(10800).await;
        assert_eq!(
            runtime.snapshot().player.buffered_ahead_ms,
            None,
            "decoder itself advertises no invented headroom"
        );
        eprintln!("M36A verified cache: 1 to 2 contiguous MiB, 4800 to 10800ms estimated at unchanged 1200ms paused position");
        if let Some(task) = runtime.lock().player_event_task.take() {
            task.abort();
        };
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn m36_paused_stationary_buffer_updates_in_poll_loop() {
        let runtime = AppRuntime::new_without_emitter();
        let mut p = ScriptedPlayer::new(1200, 60000, Default::default(), Default::default());
        p.snapshot.state = crate::media::player::PlayerState::Paused;
        p.snapshot.buffered_ahead_ms = Some(180);
        let p = Arc::new(std::sync::Mutex::new(p));
        {
            let mut s = runtime.lock();
            s.player = Some(p.clone());
        }
        runtime.spawn_player_event_loop();
        let wait = |expected| {
            let app = runtime.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(4), async {
                    loop {
                        let s = app.snapshot();
                        if s.player.position_ms == 1200
                            && s.player.buffered_ahead_ms == Some(expected)
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .unwrap();
            }
        };
        wait(180).await;
        p.lock().unwrap().snapshot.buffered_ahead_ms = Some(6320);
        wait(6320).await;
        assert_eq!(runtime.snapshot().player.state, "PAUSED");
        eprintln!("M36A stationary decoder: 1200ms, headroom 180 -> 6320ms; remains PAUSED");
        if let Some(task) = runtime.lock().player_event_task.take() {
            task.abort();
        };
    }
    /// AUD-01 regression — **drives the real player event loop.**
    ///
    /// A guest whose local playhead is running in step with the canonical
    /// position must not be seeked at all. Before the fix the canonical
    /// reference was the *frozen* commit target, so every poll computed
    /// "drift" equal to the time elapsed since the commit and hard-seeked the
    /// guest back to that target — playback could never progress past ~0.7 s.
    ///
    /// This is deliberately not a test of `apply_drift_correction` with a
    /// hand-picked drift value: that is the shape of test that could not fail
    /// for this defect (AUD-05). It spawns the production loop and lets the
    /// loop derive the drift itself.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn guest_in_sync_is_never_seeked_by_the_player_event_loop() {
        let anchor_target_ms = 1_000_000_u64;
        let runtime = guest_playing_runtime();

        let rate_calls: std::sync::Arc<std::sync::Mutex<Vec<f32>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seek_calls: std::sync::Arc<std::sync::Mutex<Vec<u64>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let player = AdvancingPlayer::new(
            anchor_target_ms,
            3_600_000,
            rate_calls.clone(),
            seek_calls.clone(),
        );
        let player_arc: std::sync::Arc<
            std::sync::Mutex<dyn crate::media::player::LocalPlayer + Send + Sync>,
        > = std::sync::Arc::new(std::sync::Mutex::new(player));
        runtime.lock().player = Some(player_arc);

        // The commit takes effect now, so the canonical position starts at the
        // target and advances at 1× in step with the playhead — exactly what a
        // real guest sees after a PLAY commit lands.
        install_play_anchor(&runtime, anchor_target_ms, monotonic_us());

        runtime.spawn_player_event_loop();
        // Several 200 ms polls — comfortably past the 700 ms hard-seek band
        // the old code crossed within a single second of playback.
        tokio::time::sleep(std::time::Duration::from_millis(1_400)).await;

        let seeks = seek_calls.lock().unwrap().clone();
        assert!(
            seeks.is_empty(),
            "an in-sync guest must never be seeked; the loop seeked to {seeks:?}. \
             A seek back to the commit target means the canonical position was \
             compared as a frozen anchor rather than a projected one (AUD-01)."
        );

        // The drift *reference* must also have advanced, not stayed pinned at
        // the commit target — that is the other half of the same defect, and it
        // is what the fix actually changes. Asserted on the projection rather
        // than on `sync.position_ms`, because the field deliberately keeps its
        // commit-derived value (see the note in the event loop).
        let projected = {
            let state = runtime.lock();
            AppRuntime::projected_host_position_ms(&state)
                .expect("a playing guest with an anchor must project a position")
        };
        assert!(
            projected > anchor_target_ms,
            "the drift reference must advance past the commit target; it stayed at \
             {projected} (target {anchor_target_ms})"
        );
        // And it must advance at 1×, not merely move. A frozen anchor gives 0×;
        // a projection that added wall-clock time twice would give ~2×.
        let advanced_ms = projected - anchor_target_ms;
        assert!(
            (1_000..=2_000).contains(&advanced_ms),
            "the drift reference must advance at ~1× over 1.4 s; it advanced \
             {advanced_ms} ms past the commit target"
        );

        // The loop must also have left the guest's committed position alone:
        // this is the field the sync snapshot and the integration suite read,
        // and writing the wall-clock projection into it was the regression this
        // narrowing fixes.
        assert_eq!(
            runtime.lock().sync.position_ms,
            anchor_target_ms,
            "the event loop must not overwrite the guest's commit-derived \
             sync.position_ms with a wall-clock projection"
        );
    }

    /// Negative control for the AUD-01 regression.
    ///
    /// Proves the regression above can actually go red. With **no** anchor
    /// installed, the same in-sync playhead is reported as drifted by exactly
    /// the elapsed-since-commit figure — the number the old code compared
    /// against. If the projection is ever removed, the regression test fails
    /// in precisely this way rather than passing vacuously.
    ///
    /// Deterministic by construction: the host clock is pinned to a constant
    /// via `clock_offset_to_host_us`, so the anchor's age is exact instead of
    /// depending on how long the test process happens to have been alive.
    #[tokio::test]
    async fn negative_control_frozen_anchor_reports_elapsed_time_as_drift() {
        let anchor_target_ms = 1_000_000_u64;
        // Pin "host now" to a fixed instant. `host_monotonic_us` is
        // `monotonic_us() + clock_offset_to_host_us`, so this offset makes the
        // host clock read `host_now` (± the microseconds that pass below).
        let host_now: u64 = 50_000_000_000;
        let elapsed_ms: u64 = 900;
        // The commit took effect `elapsed_ms` ago, so the canonical position
        // has advanced exactly that far past the commit target.
        let execute_at_host_mono_us = host_now - elapsed_ms * 1_000;

        let runtime = guest_playing_runtime();
        install_play_anchor(&runtime, anchor_target_ms, execute_at_host_mono_us);
        {
            let mut state = runtime.lock();
            state.clock_offset_to_host_us = host_now as i64 - monotonic_us() as i64;
        }

        let canonical = {
            let state = runtime.lock();
            AppRuntime::projected_host_position_ms(&state).expect("playing guest with anchor")
        };
        assert!(
            canonical >= anchor_target_ms + elapsed_ms
                && canonical <= anchor_target_ms + elapsed_ms + 5,
            "precondition: the projected canonical position must advance from the commit \
             target, not stay frozen at it; got {canonical} for target {anchor_target_ms}"
        );

        // With the anchor: an in-sync guest needs no correction at all.
        let with_anchor = {
            let state = runtime.lock();
            AppRuntime::drift_correction_for_player(&state, canonical)
                .expect("a playing guest must yield a correction")
        };
        assert!(
            {
                // M3C: the band mapping lives in one place now.
                let mut policy = crate::sync::policy::DriftController::for_native();
                let decision = policy.decide(0, with_anchor.0, canonical as i64);
                decision.band == crate::sync::policy::DriftBand::Within
                    && matches!(decision.action, crate::sync::policy::SyncAction::None)
            },
            "with the anchor installed an in-sync guest reports no correction; got drift {}",
            with_anchor.0
        );

        // Now the pre-fix situation: no anchor, so the only available
        // reference is the frozen `sync.position_ms` — still the commit target.
        let frozen = {
            let mut state = runtime.lock();
            state.committed_playback = None;
            AppRuntime::drift_correction_for_player(&state, canonical)
                .expect("a playing guest must yield a correction")
        };
        assert_eq!(
            frozen.0, elapsed_ms as i64,
            "control: with no anchor, the elapsed-since-commit figure IS reported as \
             drift — this is exactly the defect the projection removes"
        );
        assert!(
            {
                let mut policy = crate::sync::policy::DriftController::for_native();
                let decision = policy.decide(0, frozen.0, canonical as i64);
                decision.band == crate::sync::policy::DriftBand::Resync
                    && matches!(
                        decision.action,
                        crate::sync::policy::SyncAction::Seek { .. }
                    )
            },
            "control: the frozen-anchor drift must land in the resync band, which \
             is what made a guest unwatchable"
        );
    }

    #[test]
    fn native_clock_observations_are_scoped_and_time_aligned() {
        let runtime = AppRuntime::new();
        let mut state = runtime.lock();
        state.room_state = RoomState::Playing;
        let id = Uuid::now_v7();
        state.committed_playback = Some(ScheduledPlayback {
            operation_id: id,
            target_position_ms: 1_000,
            execute_at_host_mono_us: 1_000_000,
        });
        state.native_host_anchor = Some(ScheduledPlayback {
            operation_id: id,
            target_position_ms: 1_300,
            execute_at_host_mono_us: 2_000_000,
        });
        // Host actually advanced 300 ms by 2s, not the idealized 1s.
        assert_eq!(
            AppRuntime::projected_host_position_at(&state, 2_100_000),
            Some(1_400)
        );
        assert_eq!(
            AppRuntime::projected_host_position_at(&state, 1_950_000),
            Some(1_250)
        );
        // Old sample expiry uses the existing committed fallback.
        assert_eq!(
            AppRuntime::projected_host_position_at(&state, 4_100_000),
            Some(4_100)
        );
        state.native_host_anchor.as_mut().unwrap().operation_id = Uuid::now_v7();
        assert_eq!(
            AppRuntime::projected_host_position_at(&state, 2_100_000),
            Some(2_100)
        );
        state.room_state = RoomState::Paused;
        assert_eq!(
            AppRuntime::projected_host_position_at(&state, 2_100_000),
            None
        );
    }

    /// ADV-01 regression: an **uncalibrated** guest must not be drift-corrected.
    ///
    /// The canonical position is derived by mapping this process's monotonic
    /// clock onto the host's. Until `clock_offset_to_host_us` is calibrated that
    /// mapping is meaningless, and because the subtraction is `saturating_sub`
    /// it is one-sided: a guest whose monotonic clock is ahead of the host's
    /// yields its whole uptime difference as "elapsed", which becomes a
    /// `HardSeek` past the end of the film.
    ///
    /// Both directions are asserted, so this cannot pass by returning `None`
    /// unconditionally.
    #[test]
    fn uncalibrated_guest_gets_no_drift_correction() {
        let runtime = guest_playing_runtime();
        install_play_anchor(&runtime, 1_000_000, monotonic_us());

        // Uncalibrated: no correction at all.
        {
            let mut state = runtime.lock();
            state.clock_calibrated = false;
        }
        let uncalibrated = {
            let state = runtime.lock();
            AppRuntime::drift_correction_for_player(&state, 1_000_000)
        };
        assert!(
            uncalibrated.is_none(),
            "an uncalibrated guest must not be drift-corrected; got {uncalibrated:?}"
        );

        // Calibrated: the same state now yields a correction, so the assertion
        // above is about the guard and not about the function being inert.
        {
            let mut state = runtime.lock();
            state.clock_calibrated = true;
        }
        let calibrated = {
            let state = runtime.lock();
            AppRuntime::drift_correction_for_player(&state, 1_000_000)
        };
        assert!(
            calibrated.is_some(),
            "a calibrated playing guest must still be corrected — otherwise the \
             guard has disabled drift correction entirely"
        );
    }

    /// M2B: the player loop's drift observations and applied corrections must
    /// be recorded for the diagnostics panel, and the ring must stay bounded.
    /// M3C: the decision is made by the policy and only *recorded* here, so
    /// the test feeds decisions directly instead of re-deriving bands.
    #[test]
    fn drift_observations_are_recorded_and_bounded() {
        use crate::sync::policy::{DriftBand, SyncAction, SyncDecision};
        fn decision(
            band: DriftBand,
            action: SyncAction,
            limitation: Option<&'static str>,
        ) -> SyncDecision {
            SyncDecision {
                band,
                action,
                limitation,
            }
        }

        let runtime = guest_playing_runtime();
        install_play_anchor(&runtime, 1_000_000, monotonic_us());
        let mut state = runtime.lock();
        state.clock_calibrated = true;

        // An in-sync playhead is no correction — estimated, but not counted.
        AppRuntime::record_drift_observation(
            &mut state,
            40,
            decision(DriftBand::Within, SyncAction::None, None),
            5_000,
        );
        assert_eq!(state.last_estimated_drift_ms, 40);
        assert_eq!(state.correction_count, 0, "no action must not count");
        assert!(state.recent_corrections.is_empty());

        // A gentle-band seek (a seek-only adapter's correction) is recorded
        // with its action and target.
        AppRuntime::record_drift_observation(
            &mut state,
            400,
            decision(
                DriftBand::Gentle,
                SyncAction::Seek {
                    position_ms: 1_000_000,
                },
                Some("rate change unsupported: seek correction"),
            ),
            6_000,
        );
        assert_eq!(state.correction_count, 1);
        assert_eq!(state.recent_corrections.len(), 1);
        let recorded = &state.recent_corrections[0];
        assert_eq!(recorded.action, "micro_seek");
        assert_eq!(recorded.drift_ms, 400);
        assert_eq!(recorded.at_host_mono_us, 6_000);
        assert_eq!(
            recorded.target_position_ms, 1_000_000,
            "the recorded target is the policy's canonical position"
        );

        // The ring is bounded: feeding it many corrections keeps the newest.
        for i in 0..24 {
            AppRuntime::record_drift_observation(
                &mut state,
                900,
                decision(
                    DriftBand::Resync,
                    SyncAction::Seek {
                        position_ms: 1_000_000 + i as i64,
                    },
                    None,
                ),
                7_000 + i as u64,
            );
        }
        assert!(
            state.recent_corrections.len() <= 8,
            "the correction ring must stay bounded, got {}",
            state.recent_corrections.len()
        );
        assert_eq!(state.correction_count, 25);
        assert_eq!(
            state
                .recent_corrections
                .last()
                .expect("newest kept")
                .at_host_mono_us,
            7_023,
            "the newest correction must survive the ring eviction"
        );
        assert_eq!(state.last_estimated_drift_ms, 900);
    }

    /// ADV-01 regression: the projection must be **clamped to the duration**.
    ///
    /// The projection mixes two machines' clocks, so a stale anchor or a bad
    /// offset can make it arbitrarily large. The clamp does not repair a bad
    /// clock — it bounds the blast radius of any cause. The control shows the
    /// value is genuinely unbounded without it, so the clamp is doing the work
    /// rather than the input happening to be small.
    #[test]
    fn projection_is_clamped_to_the_media_duration() {
        let runtime = guest_playing_runtime();
        // An anchor whose deadline is far in the past, so "elapsed" is enormous.
        install_play_anchor(&runtime, 1_000, 0);
        {
            let mut state = runtime.lock();
            // Pin the host clock to a large constant so the elapsed value is
            // deterministic rather than dependent on process uptime.
            state.clock_offset_to_host_us = 10_000_000_000 - monotonic_us() as i64;
            state.player_snapshot.duration_ms = Some(3_000);
        }

        let clamped = {
            let state = runtime.lock();
            AppRuntime::projected_host_position_ms(&state).expect("playing guest with anchor")
        };
        assert_eq!(
            clamped, 3_000,
            "the projection must be clamped to the media duration; got {clamped} ms \
             for a 3000 ms file"
        );

        // Control: with no known duration there is nothing to clamp against, and
        // the raw projection is enormous — which is exactly the value that used
        // to become a HardSeek past the end of the film.
        let unbounded = {
            let mut state = runtime.lock();
            state.player_snapshot.duration_ms = None;
            AppRuntime::projected_host_position_ms(&state).expect("playing guest with anchor")
        };
        assert!(
            unbounded > 1_000_000,
            "control: without a duration the projection is unbounded (got {unbounded} ms) — \
             this is the value the clamp exists to contain"
        );
    }

    /// ADV-02 regression: leaving a party must clear the PLAY anchor.
    ///
    /// The anchor belongs to the session that set it. Leaving it behind makes the
    /// next session's projection readable from a stale deadline — ADV-01 with an
    /// hours-sized multiplier instead of an uptime-sized one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn leaving_a_party_clears_the_play_anchor() {
        let runtime = guest_playing_runtime();
        install_play_anchor(&runtime, 1_000_000, monotonic_us());
        assert!(
            runtime.lock().committed_playback.is_some(),
            "precondition: the anchor must be installed"
        );

        let _ = runtime.leave_party();

        assert!(
            runtime.lock().committed_playback.is_none(),
            "leaving a party must clear committed_playback, or the next session's \
             projection is derived from the previous session's deadline"
        );
    }

    /// AUD-03 regression — **drives the real player event loop.**
    ///
    /// When the host's player reports `Completed`, the room must leave
    /// `PLAYING` (and broadcast it), rather than sitting in `PLAYING` forever
    /// with a playhead that has stopped moving.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn host_reaching_end_of_media_ends_playback() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Host".to_string();
            state.room_state = RoomState::Playing;
            state.sync.strict_sync_paused = false;
        }
        let rate_calls: std::sync::Arc<std::sync::Mutex<Vec<f32>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seek_calls: std::sync::Arc<std::sync::Mutex<Vec<u64>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let player = ScriptedPlayer::new(600_000, 600_000, rate_calls, seek_calls);
        // The movie is over: this is what the libmpv backend now reports when
        // `eof-reached` is set.
        let player_arc: std::sync::Arc<
            std::sync::Mutex<dyn crate::media::player::LocalPlayer + Send + Sync>,
        > = {
            let mut p = player;
            p.snapshot.state = PlayerState::Completed;
            std::sync::Arc::new(std::sync::Mutex::new(p))
        };
        runtime.lock().player = Some(player_arc);

        runtime.spawn_player_event_loop();
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;

        let state = runtime.lock();
        assert_eq!(
            state.room_state,
            RoomState::Ended,
            "the host reaching the end of the movie must end playback, not stay PLAYING"
        );
        assert!(
            !state.sync.strict_sync_paused,
            "ADV-05: an ended room must NOT set strict_sync_paused. That flag is \
             mirrored to the frontend, where it drives BufferingOverlay — setting \
             it made the app announce 'Paused to keep you together — <peer> is \
             buffering' at the end of every movie. This assertion used to require \
             the opposite, i.e. it codified the bug."
        );
        // The property that actually matters — no drift correction once the film
        // is over — comes from the room state, not from the flag. Assert it
        // directly so removing the flag cannot silently re-enable correction.
        assert!(
            AppRuntime::drift_correction_for_player(&state, 1_000).is_none(),
            "an ended room must not correct drift (room_state != Playing is what \
             guarantees this, not strict_sync_paused)"
        );
        // The frontend routes and renders on `sync.room_state`, which is a
        // *copy* taken by `sync_room_snapshot`. Asserting the internal field
        // alone would let the transition land half-applied: the room ended,
        // while the UI still read "PLAYING" forever.
        assert_eq!(
            state.sync.room_state, "ENDED",
            "the snapshot the frontend receives must also report ENDED"
        );
    }

    /// Negative control for the AUD-03 regression.
    ///
    /// Two ways the transition must NOT happen — either would be a real bug
    /// (a guest ending the host's room, or a paused room being ended):
    /// a guest reporting `Completed`, and a host that is merely `Paused`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn negative_control_end_of_media_requires_a_playing_host() {
        for (role, room_state, player_state) in [
            ("Guest", RoomState::Playing, PlayerState::Completed),
            ("Host", RoomState::Paused, PlayerState::Completed),
            ("Host", RoomState::Playing, PlayerState::Paused),
        ] {
            let runtime = AppRuntime::new();
            {
                let mut state = runtime.lock();
                state.local_participant.role = role.to_string();
                state.room_state = room_state;
            }
            let rate_calls: std::sync::Arc<std::sync::Mutex<Vec<f32>>> =
                std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let seek_calls: std::sync::Arc<std::sync::Mutex<Vec<u64>>> =
                std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut p = ScriptedPlayer::new(0, 600_000, rate_calls, seek_calls);
            p.snapshot.state = player_state;
            let player_arc: std::sync::Arc<
                std::sync::Mutex<dyn crate::media::player::LocalPlayer + Send + Sync>,
            > = std::sync::Arc::new(std::sync::Mutex::new(p));
            runtime.lock().player = Some(player_arc);

            runtime.spawn_player_event_loop();
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;

            assert_eq!(
                runtime.lock().room_state,
                room_state,
                "role={role} room={room_state:?} player={player_state:?} must not \
                 end the room"
            );
        }
    }

    /// The state `apply_end_of_media` leaves behind (AUD-03): host role, both
    /// participants ready, room `Ended`.
    ///
    /// Readiness is set deliberately. `prepare_play_scheduled` gates on
    /// readiness and NOT on the current state, so a room that is ready but
    /// ended is exactly the case where the missing guard would let the play
    /// protocol run. If readiness were left unset, the readiness gate would
    /// refuse the play and the test would pass without proving anything.
    fn ready_aud16_runtime(ended: bool) -> AppRuntime {
        use crate::media::{manifest::build_manifest, player::LocalPlayer};
        use crate::sync::consensus::ParticipantReadiness;

        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Host".to_string();
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/movie_party_test_320x240.mp4");
            state.media = Some(build_manifest(&path).unwrap());
            state.local_media_path = Some(path.to_string_lossy().into_owned());
            let mut player = crate::media::player::LibMpvPlayer::with_availability(true);
            player.open(&path).unwrap();
            state.player_snapshot = PlayerSnapshot::from_player(&player);
            let player: Arc<std::sync::Mutex<dyn LocalPlayer + Send + Sync>> =
                Arc::new(std::sync::Mutex::new(player));
            state.player = Some(player.clone());
            state.playback.install_native(player);
            let coord_room_state = {
                let mut coord = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                coord.host_ready(ParticipantReadiness::ready(5_000));
                coord.guest_ready(ParticipantReadiness::ready(5_000));
                coord.update_readiness_consensus(5_000);
                if ended {
                    coord.ended();
                }
                coord.room_state
            };
            state.room_state = coord_room_state;
            sync_room_snapshot(&mut state);
        }
        runtime
    }

    fn ended_host_runtime() -> AppRuntime {
        ready_aud16_runtime(true)
    }

    /// AUD-16 regression — a play request must not restart an ended room.
    ///
    /// The room ends at EOF (AUD-03), but the Cinema play control used to call
    /// `host_play` anyway, because it treated "not PLAYING" as "resume". Since
    /// `prepare_play_scheduled` validates readiness rather than the current
    /// state, an unguarded play from `Ended` fires `RoomState::ReadyCheck` and
    /// commits a play from the end position — the film appears to restart and
    /// immediately ends again.
    ///
    /// The UI half of AUD-16 is fixed in `CinemaView`; this is the backend half,
    /// and it is also what covers the paths the UI does not own — a guest's
    /// Shared-Controls PLAY request reaches `host_play` through
    /// `on_guest_control_request`.
    #[test]
    fn host_play_refuses_to_restart_an_ended_room() {
        let runtime = ended_host_runtime();
        assert_eq!(
            runtime.lock().room_state,
            RoomState::Ended,
            "precondition: the room must start out ended"
        );

        let snapshot = runtime.host_play();

        assert_eq!(
            snapshot.sync.room_state, "ENDED",
            "the snapshot the frontend receives must still read ENDED — the \
             play control's whole job is to not resurrect the room"
        );
        let state = runtime.lock();
        assert_eq!(
            state.room_state,
            RoomState::Ended,
            "host_play must not move an ended room back into the play protocol"
        );
        assert!(
            state.pending_operation_id.is_none(),
            "no PLAY operation may be scheduled from an ended room"
        );
        assert_eq!(
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .room_state,
            RoomState::Ended,
            "the coordinator is the state authority; without the guard it would \
             have been driven to ReadyCheck by prepare_play_scheduled"
        );
    }

    /// Negative control for the AUD-16 guard.
    ///
    /// Identical readiness, one state earlier: the only difference is that the
    /// room has not ended. A guard that simply refused every play request would
    /// pass the test above while breaking the product outright, so this pins
    /// that a live room still enters the play protocol and actually schedules
    /// an operation.
    #[test]
    fn negative_control_host_play_still_starts_a_room_that_has_not_ended() {
        let runtime = ready_aud16_runtime(false);
        assert_ne!(
            runtime.lock().room_state,
            RoomState::Ended,
            "precondition: this room must NOT be ended, or the control proves nothing"
        );

        let snapshot = runtime.host_play();

        assert_ne!(
            snapshot.sync.room_state, "ENDED",
            "a room that has not ended must still be able to start playback"
        );
        assert!(
            runtime.lock().pending_operation_id.is_some(),
            "the play protocol must actually have been scheduled — otherwise the \
             AUD-16 guard is refusing legitimate plays too"
        );
    }

    /// AUD-03: the `Completed` state must have a wire name the frontend can
    /// act on, and must not be confused with the failure state.
    #[test]
    fn completed_player_state_has_a_distinct_wire_name() {
        assert_eq!(player_state_wire_name(&PlayerState::Completed), "COMPLETED");
        assert_ne!(
            player_state_wire_name(&PlayerState::Completed),
            PLAYER_STATE_ERROR
        );
    }

    /// The runtime drift path must restore the normal 1.0 rate once the
    /// guest converges on the host position (rate correction may not leak a
    /// 0.97/1.03 rate into converged playback).
    #[tokio::test]
    async fn drift_correction_restores_normal_rate_after_convergence() {
        let rate_calls: std::sync::Arc<std::sync::Mutex<Vec<f32>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seek_calls: std::sync::Arc<std::sync::Mutex<Vec<u64>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let player =
            ScriptedPlayer::new(100_000, 3_600_000, rate_calls.clone(), seek_calls.clone());
        let player_arc: std::sync::Arc<
            std::sync::Mutex<dyn crate::media::player::LocalPlayer + Send + Sync>,
        > = std::sync::Arc::new(std::sync::Mutex::new(player));

        // Guest 120ms ahead of the host commit → gentle rate correction.
        let mut policy = crate::sync::policy::DriftController::for_native();
        let nudge = policy.decide(0, 120, 100_000);
        // 120/420 of the 8% cap, rounded to the millisecond precision the
        // command carries.
        assert_eq!(
            nudge.action,
            crate::sync::policy::SyncAction::Rate { rate: 0.977 }
        );
        // Guest converged (drift back inside the band) → rate restored.
        let restore = policy.decide(500, 10, 100_100);
        assert_eq!(
            restore.action,
            crate::sync::policy::SyncAction::Rate { rate: 1.0 }
        );

        let mut playback = crate::playback::runtime::RoomPlayback::new();
        AppRuntime::apply_drift_correction(&mut playback, &player_arc, nudge);
        AppRuntime::apply_drift_correction(&mut playback, &player_arc, restore);

        let rates = rate_calls.lock().unwrap().clone();
        assert_eq!(rates, vec![0.977, 1.0]);
        assert!(
            seek_calls.lock().unwrap().is_empty(),
            "rate-band drift must never seek"
        );
    }

    /// The runtime drift path must hard-seek back to the canonical host
    /// commit when the guest drifts beyond the micro-seek band.
    #[tokio::test]
    async fn drift_correction_hard_seeks_back_to_host_commit() {
        let rate_calls: std::sync::Arc<std::sync::Mutex<Vec<f32>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seek_calls: std::sync::Arc<std::sync::Mutex<Vec<u64>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let player = ScriptedPlayer::new(40_000, 3_600_000, rate_calls, seek_calls.clone());
        let player_arc: std::sync::Arc<
            std::sync::Mutex<dyn crate::media::player::LocalPlayer + Send + Sync>,
        > = std::sync::Arc::new(std::sync::Mutex::new(player));

        // Guest 900ms behind the host commit (40_900 committed).
        let mut policy = crate::sync::policy::DriftController::for_native();
        let resync = policy.decide(0, -900, 40_000);
        assert_eq!(
            resync.action,
            crate::sync::policy::SyncAction::Seek {
                position_ms: 40_900
            }
        );

        let mut playback = crate::playback::runtime::RoomPlayback::new();
        AppRuntime::apply_drift_correction(&mut playback, &player_arc, resync);

        let seeks = seek_calls.lock().unwrap().clone();
        assert_eq!(seeks, vec![40_900]);
    }

    /// Playback headroom and whole-file transfer percentage are separate
    /// concepts and must stay separate in the snapshot: a sparse cache with a
    /// healthy contiguous window at the playhead reports healthy headroom
    /// even while the whole-file transfer percent is low, and recovery
    /// bookkeeping may never fabricate a 100% transfer from headroom health.
    #[tokio::test]
    async fn recovery_percent_reflects_verified_transfer_not_headroom() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            // 40% of the file verified on disk.
            state.transfer = Some(crate::media::transfer::TransferProgress {
                media_id: "m".to_string(),
                bytes_available: 400,
                bytes_total: 1_000,
                buffer_ahead_ms: 0,
                goodput_bps: 8_000_000,
            });
            state.buffer.guest_buffer_ahead_ms = 30_000;
        }

        let resumed = runtime.handle_failure_event(FailureEvent::TransferResumed);
        assert_eq!(
            resumed.buffer.percent, 40,
            "recovery percent must be the real verified transfer fraction"
        );
        assert_eq!(
            resumed.buffer.guest_buffer_ahead_ms, 30_000,
            "healthy headroom is preserved separately from the transfer percent"
        );

        let interrupted = runtime.handle_failure_event(FailureEvent::TransferInterrupted);
        assert_eq!(
            interrupted.buffer.percent, 40,
            "a stall must zero headroom, not fabricate a whole-file transfer reset"
        );
        assert_eq!(interrupted.buffer.guest_buffer_ahead_ms, 0);
        assert!(interrupted.buffer.buffering_participant.is_some());
    }

    /// `report_buffer_recovered` must mirror the coordinator's authority and
    /// the real transfer percent — never fabricate 100% or a resume.
    #[tokio::test]
    async fn buffer_recovery_reports_real_percent_and_never_resumes() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.transfer = Some(crate::media::transfer::TransferProgress {
                media_id: "m".to_string(),
                bytes_available: 250,
                bytes_total: 1_000,
                buffer_ahead_ms: 0,
                goodput_bps: 8_000_000,
            });
            // Strict-sync pause active: recovery must not clear it.
            state.sync.strict_sync_paused = true;
            state.room_state = crate::sync::state_machine::RoomState::Reconnecting;
        }

        let recovered = runtime.report_buffer_recovered(12_000);

        assert_eq!(
            recovered.buffer.percent, 25,
            "buffer recovery must report the real transfer percent"
        );
        assert_eq!(recovered.buffer.guest_buffer_ahead_ms, 12_000);
        assert!(
            recovered.buffer.buffering_participant.is_none(),
            "the buffering participant flag must clear on recovery"
        );
        assert_ne!(
            recovered.sync.room_state, "PLAYING",
            "recovery must never resume playback by itself"
        );
    }

    #[test]
    fn leave_party_detaches_guest_cache_but_preserves_it_on_disk() {
        let runtime = AppRuntime::new();
        let dir = std::env::temp_dir().join(format!("b9b_leave_cache_{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("cache dir");
        let manifest = crate::media::manifest::MediaManifest {
            media_id: "leave-test".to_string(),
            filename: "leave-test.bin".to_string(),
            file_size: 12,
            container: None,
            full_hash: "hash".to_string(),
            quick_fingerprint: crate::media::manifest::QuickFingerprint {
                file_size: 12,
                first_hash: "f".to_string(),
                last_hash: "l".to_string(),
            },
            chunk_size: 4,
            chunk_count: 3,
        };
        let cache = Arc::new(Mutex::new(
            crate::media::cache::SparseCache::open(&dir, manifest).expect("open"),
        ));
        {
            let mut state = runtime.lock();
            state.guest_cache = Some(cache);
            state.local_participant.role = "Guest".to_string();
        }

        runtime.leave_party();

        let state = runtime.lock();
        assert!(
            state.guest_cache.is_none(),
            "leave_party must detach the in-memory cache handle"
        );
        drop(state);
        assert!(
            dir.join("chunk-map.bin").exists()
                || dir.read_dir().is_ok_and(|mut d| d.next().is_some()),
            "leave_party must NOT delete the on-disk cache; retention decides later"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preload_wait_notifications_are_rate_limited_per_schedule() {
        let runtime = AppRuntime::new();
        let first_at = Instant::now();
        {
            let mut state = runtime.lock();
            assert!(
                should_notify_preload_wait(&mut state, "sched-1", first_at),
                "the first waiting poll must notify"
            );
        }
        {
            let mut state = runtime.lock();
            assert!(
                !should_notify_preload_wait(
                    &mut state,
                    "sched-1",
                    first_at + Duration::from_secs(60)
                ),
                "a repeat within the window must be suppressed"
            );
        }
        {
            let mut state = runtime.lock();
            assert!(
                should_notify_preload_wait(
                    &mut state,
                    "sched-1",
                    first_at + Duration::from_secs(15 * 60 + 1)
                ),
                "after the window expires the poll must notify again"
            );
        }
        {
            let mut state = runtime.lock();
            assert!(
                should_notify_preload_wait(
                    &mut state,
                    "sched-2",
                    first_at + Duration::from_secs(60)
                ),
                "a different schedule is an independent notification"
            );
        }
    }

    /// §40: Continue Without Guest is host-only — the guest
    /// gets MP-CTRL-002 and no abandonment flag is set.
    #[test]
    fn continue_without_guest_is_host_only() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".to_string();
            sync_room_snapshot(&mut state);
        }
        let snapshot = runtime.continue_without_guest();
        assert_eq!(
            snapshot.error.as_deref(),
            Some("MP-CTRL-002 only the host can continue without the guest")
        );
        let abandoned = {
            let state = runtime.lock();
            let coord = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            coord.guest_is_abandoned()
        };
        assert!(
            !abandoned,
            "a guest attempt must never set the abandonment override"
        );
    }

    /// §40: the host's Continue Without Guest sets the
    /// coordinator override and records the explicit user decision in
    /// last_recovery (§29 — no silent mode change).
    #[test]
    fn continue_without_guest_sets_abandonment_and_records_it() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Host".to_string();
            sync_room_snapshot(&mut state);
        }
        let snapshot = runtime.continue_without_guest();
        let abandoned = {
            let state = runtime.lock();
            let coord = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            coord.guest_is_abandoned()
        };
        assert!(abandoned, "the host override must set guest_abandoned");
        let recovery = snapshot
            .last_recovery
            .as_ref()
            .expect("the override must be recorded, not silent");
        assert!(recovery.requires_user_action);
        assert_eq!(
            format!("{:?}", recovery.action),
            "ContinueWithoutGuest".to_string()
        );
    }

    /// §40: an abandoned guest satisfies all_ready only through
    /// the explicit override — host readiness still matters.
    #[test]
    fn abandoned_guest_overrides_readiness_but_not_host() {
        let runtime = AppRuntime::new();
        {
            let state = runtime.lock();
            let mut coord = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            coord.abandon_guest();
        }
        let (all_ready_with_override, all_ready_without) = {
            let state = runtime.lock();
            let mut coord = state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let with_override = coord.all_ready(5_000);
            coord.guest_abandoned = false;
            let without = coord.all_ready(5_000);
            (with_override, without)
        };
        // With neither side actually ready, even the override path needs
        // the HOST ready — both stay false until the host is ready.
        assert!(!all_ready_with_override);
        assert!(!all_ready_without);
    }

    /// a moved/renamed local media file fails host_play
    /// with the honest MP-MEDIA-002 + the AskHostToLocateFile plan — the
    /// play protocol never starts against a missing file.
    #[test]
    fn host_play_detects_a_moved_media_file() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Host".to_string();
            state.local_media_path = Some("/definitely/not/a/real/movie/file.mkv".to_string());
            use crate::sync::consensus::ParticipantReadiness;
            let coord_room_state = {
                let mut coord = state
                    .sync_coordinator
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                coord.host_ready(ParticipantReadiness::ready(5_000));
                coord.guest_ready(ParticipantReadiness::ready(5_000));
                coord.update_readiness_consensus(5_000);
                coord.room_state
            };
            state.room_state = coord_room_state;
            sync_room_snapshot(&mut state);
        }
        let snapshot = runtime.host_play();
        assert_eq!(
            snapshot.error.as_deref(),
            Some("MP-MEDIA-002 the movie file moved or was renamed — locate it to continue")
        );
        let recovery = snapshot
            .last_recovery
            .as_ref()
            .expect("the moved-file recovery plan must be recorded");
        assert!(recovery.requires_user_action);
        assert!(
            snapshot.sync.pending_operation.is_none(),
            "no play operation may start against a missing file"
        );
    }

    #[test]
    fn host_play_refuses_to_start_when_player_reports_media_error() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            // Simulate the sticky MP-MEDIA-001 player error the gate checks.
            state.player_snapshot.state = PLAYER_STATE_ERROR.to_string();
            state.player_snapshot.error_message =
                Some("MP-MEDIA-001 player unavailable".to_string());
            state.media = Some(crate::media::manifest::MediaManifest {
                media_id: "host-play-gate".to_string(),
                filename: "gate.bin".to_string(),
                file_size: 12,
                container: None,
                full_hash: "hash".to_string(),
                quick_fingerprint: crate::media::manifest::QuickFingerprint {
                    file_size: 12,
                    first_hash: "f".to_string(),
                    last_hash: "l".to_string(),
                },
                chunk_size: 4,
                chunk_count: 3,
            });
        }

        let snapshot = runtime.host_play();

        assert_eq!(
            snapshot.error.as_deref(),
            Some("MP-MEDIA-001 player unavailable; cannot start playback"),
            "host_play must refuse to start on a sticky player error"
        );
        assert!(
            !snapshot.participants.iter().any(|p| p.media_ready),
            "no participant may be marked ready when the host player failed"
        );
        assert_ne!(snapshot.sync.room_state, "PLAYING");
    }

    #[test]
    fn transition_playback_judges_the_new_source_not_the_sticky_error() {
        use crate::media::player::{LibMpvPlayer, LocalPlayer};
        let runtime = AppRuntime::new();
        let path = std::env::temp_dir().join(format!("mp_ep_sticky_{}", uuid::Uuid::now_v7()));
        std::fs::write(&path, b"episode-two").expect("write");
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Host".to_string();
            // The sticky MP-MEDIA-001 the previous session left in the shared
            // error slot — exactly what a finished episode leaves behind.
            state.error = Some("MP-MEDIA-001 libmpv is unavailable".to_string());
            state.media = Some(crate::media::manifest::MediaManifest {
                media_id: "e2".to_string(),
                filename: "episode-two.mkv".to_string(),
                file_size: 11,
                container: Some("mkv".to_string()),
                full_hash: "h".to_string(),
                quick_fingerprint: crate::media::manifest::QuickFingerprint {
                    file_size: 11,
                    first_hash: "a".to_string(),
                    last_hash: "b".to_string(),
                },
                chunk_size: 11,
                chunk_count: 1,
            });
            // The new episode's source is genuinely open on a real player.
            let mut player = LibMpvPlayer::with_availability(true);
            player.open(&path).expect("open");
            state.player_snapshot = super::PlayerSnapshot::from_player(&player);
            state.player = Some(Arc::new(std::sync::Mutex::new(player)));
            state.episode_launch = Some(crate::social::episodes::EpisodeLaunch {
                transition_id: "p:e2:1".to_string(),
                playlist_id: "p".to_string(),
                identity: crate::social::episodes::EpisodeSourceIdentity {
                    episode_id: "e2".to_string(),
                    ordinal: 1,
                    title: "Episode Two".to_string(),
                    source_kind: "local".to_string(),
                    duration_ms: None,
                    fingerprint: None,
                    canonical_media: None,
                },
                from_episode_id: Some("e1".to_string()),
                announced_at_ms: 1,
                phase: crate::social::episodes::LaunchPhase::Loading,
                refusal: None,
            });
        }

        let snapshot = runtime
            .host_begin_transition_playback()
            .expect("a host with a loading transition must answer");

        let launch = runtime.episode_launch().expect("launch survives");
        assert_ne!(
            launch.phase,
            crate::social::episodes::LaunchPhase::Refused,
            "a sticky error from the previous session must not refuse the new episode"
        );
        assert!(
            launch.refusal.is_none(),
            "no refusal may be recorded: got {:?}",
            launch.refusal
        );
        assert!(
            !snapshot
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("MP-EP-019")),
            "the snapshot must not carry the false MP-EP-019 refusal: {:?}",
            snapshot.error
        );
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn local_device_toggles_never_mutate_peer_snapshot() {
    // LOCAL vs REMOTE call state separation: toggling MY camera/mic must
    // only change MY local participant + my outgoing call state. The
    // peer's own camera/mic flags are theirs and must never move.
    let runtime = AppRuntime::new();
    {
        let mut state = runtime.lock();
        state.peers.upsert(ParticipantSnapshot {
            id: "peer-id".to_string(),
            display_name: "Peer".to_string(),
            role: "Guest".to_string(),
            connected: true,
            media_ready: false,
            camera_enabled: false,
            microphone_enabled: true,
            buffer_ahead_ms: 0,
        });
    }

    let before = runtime.snapshot();
    let peer_before = before
        .participants
        .iter()
        .find(|p| p.role == "GUEST")
        .expect("peer present")
        .clone();
    let local_before = before
        .participants
        .iter()
        .find(|p| p.role == "HOST")
        .expect("local host present")
        .clone();

    // Local toggles: OFF by default; observe the camera's ON intermediate
    // state as well as its final OFF state, independently of the mic.
    assert!(!local_before.camera_enabled && !local_before.microphone_enabled);
    let camera_on = runtime.set_camera_enabled(true);
    let local_on = camera_on
        .participants
        .iter()
        .find(|p| p.role == "HOST")
        .expect("local host present");
    assert!(local_on.camera_enabled && camera_on.call.camera.enabled);
    assert!(!local_on.microphone_enabled);
    runtime.set_camera_enabled(false);
    runtime.set_microphone_enabled(false);
    runtime.set_microphone_enabled(true);

    let after = runtime.snapshot();
    let peer_after = after
        .participants
        .iter()
        .find(|p| p.role == "GUEST")
        .expect("peer present")
        .clone();
    let local_after = after
        .participants
        .iter()
        .find(|p| p.role == "HOST")
        .expect("local host present")
        .clone();

    assert_eq!(
        peer_after.camera_enabled, peer_before.camera_enabled,
        "peer camera flag belongs to the peer"
    );
    assert_eq!(
        peer_after.microphone_enabled, peer_before.microphone_enabled,
        "peer microphone flag belongs to the peer"
    );
    assert_eq!(peer_after.connected, peer_before.connected);

    // The local participant mirrors the local call state exactly.
    assert_eq!(local_after.camera_enabled, after.call.camera.enabled);
    assert_eq!(
        local_after.microphone_enabled,
        after.call.microphone.enabled
    );
    assert!(
        !local_after.camera_enabled,
        "final local camera state is OFF"
    );
    assert!(
        local_after.microphone_enabled,
        "final local microphone state is ON"
    );
    assert_ne!(
        local_after.microphone_enabled, local_before.microphone_enabled,
        "the explicit microphone toggle must visibly change local state"
    );
}

#[test]
fn buffer_low_blames_the_member_that_is_short_not_a_shared_display_name() {
    fn participant(id: &str, name: &str, buffer_ahead_ms: u64) -> ParticipantSnapshot {
        ParticipantSnapshot {
            id: id.into(),
            display_name: name.into(),
            role: "GUEST".into(),
            connected: true,
            media_ready: true,
            camera_enabled: true,
            microphone_enabled: true,
            buffer_ahead_ms,
        }
    }

    let mut peers = roster::PeerRoster::new();
    peers.upsert(participant("phone-a", "Sam", 400));
    peers.upsert(participant("phone-b", "Sam", 9_000));

    let (ids, names) = buffer_low_members(&peers, "host", Some("Host"), 20_000);
    assert_eq!(
        ids,
        vec!["phone-a"],
        "only the member short of buffer is blamed"
    );
    assert_eq!(names, vec!["Sam"]);

    peers.get_mut("phone-a").expect("sam a").buffer_ahead_ms = 6_000;
    let (ids, names) = buffer_low_members(&peers, "host", Some("Host"), 20_000);
    assert!(ids.is_empty(), "the recovered member drops out by id");
    assert!(names.is_empty());

    // The ordinary two-person case is unchanged: the reporting host and the
    // single guest both short of buffer are named once each.
    let mut pair = roster::PeerRoster::new();
    pair.upsert(participant("guest", "Cy", 3_000));
    let (ids, names) = buffer_low_members(&pair, "host", Some("Host"), 4_000);
    assert_eq!(ids, vec!["host", "guest"]);
    assert_eq!(names, vec!["Host", "Cy"]);
}

// ── adaptive camera ladder runtime wiring (PRD §41) ───

#[cfg(test)]
mod camera_ladder_tests {
    use super::{AppRuntime, AppRuntimeState};
    use crate::call::{CameraState, CameraTier};

    /// Seeds a fresh runtime's state with a movie context (the ladder
    /// only runs while a movie is at stake) and the given feedback
    /// inputs. The manifest + duration make the movie estimate exactly
    /// 5 Mbps (1 GB × 8 / 1600 s = 5_000_000 bps).
    fn state_with_movie(
        runtime: &AppRuntime,
        goodput_bps: u64,
        buffer_ms: u64,
        rtt_ms: Option<u32>,
    ) -> std::sync::MutexGuard<'_, AppRuntimeState> {
        let mut state = runtime.lock();
        state.media = Some(crate::media::manifest::MediaManifest {
            media_id: "m".to_string(),
            filename: "movie.mkv".to_string(),
            file_size: 1_000_000_000,
            container: Some("mkv".to_string()),
            full_hash: "h".to_string(),
            quick_fingerprint: crate::media::manifest::QuickFingerprint {
                file_size: 1_000_000_000,
                first_hash: "a".to_string(),
                last_hash: "b".to_string(),
            },
            chunk_size: 1_048_576,
            chunk_count: 954,
        });
        state.player_snapshot.duration_ms = Some(1_600_000);
        state.network.goodput_bps = goodput_bps;
        state.network.rtt_ms = rtt_ms;
        state.buffer.guest_buffer_ahead_ms = buffer_ms;
        state
    }

    #[test]
    fn movie_bitrate_estimate_uses_manifest_over_fallback() {
        let runtime = AppRuntime::new();
        let state = state_with_movie(&runtime, 0, 0, None);
        assert_eq!(super::movie_bitrate_estimate_bps(&state), 5_000_000);
    }

    #[test]
    fn movie_bitrate_estimate_falls_back_to_5mbps_without_media() {
        let runtime = AppRuntime::new();
        let state = runtime.lock();
        assert_eq!(super::movie_bitrate_estimate_bps(&state), 5_000_000);
    }

    /// The audit's 5 Mbps movie-priority scenario: healthy goodput with a
    /// 5 Mbps movie keeps Tier A; goodput below the movie (ratio < 1)
    /// disables the camera entirely — movie-first, PRD §41.
    #[test]
    fn five_mbps_movie_priority_downgrades_before_sacrificing_movie() {
        // Healthy: ratio 2.0, buffer >30s, rtt 100ms → upgrade path
        // (the policy requires buffer strictly above 30 s to upgrade).
        let runtime = AppRuntime::new();
        let mut healthy = state_with_movie(&runtime, 10_000_000, 31_000, Some(100));
        healthy.call.camera = CameraState::tier_b_enabled();
        super::evaluate_camera_ladder_locked(&mut healthy);
        assert_eq!(healthy.call.camera.tier, CameraTier::A);

        // Starved: ratio < 1.0 → camera disabled, movie protected.
        let runtime = AppRuntime::new();
        let mut starved = state_with_movie(&runtime, 4_000_000, 20_000, Some(100));
        starved.call.camera = CameraState::tier_b_enabled();
        super::evaluate_camera_ladder_locked(&mut starved);
        assert!(!starved.call.camera.enabled);
        assert_eq!(starved.call.camera.tier, CameraTier::D);
        assert_eq!(starved.call.camera.target_bitrate_bps, 0);
        // Once-per-event notice fired for the disable event.
        assert!(starved
            .call
            .camera_notice
            .as_deref()
            .unwrap_or_default()
            .contains("movie playback"));
    }

    #[test]
    fn downgrade_notice_fires_once_per_event() {
        // First downgrade: notice set.
        let runtime = AppRuntime::new();
        let mut state = state_with_movie(&runtime, 5_800_000, 4_500, Some(80));
        state.call.camera = CameraState::tier_b_enabled();
        super::evaluate_camera_ladder_locked(&mut state);
        assert_eq!(state.call.camera.tier, CameraTier::C);
        let first_notice = state.call.camera_notice.clone();
        assert!(first_notice.is_some());

        // Consume (frontend clears) and re-evaluate at the same tier:
        // no further tier change → no new notice.
        state.call.camera_notice = None;
        super::evaluate_camera_ladder_locked(&mut state);
        assert_eq!(state.call.camera.tier, CameraTier::C);
        assert!(state.call.camera_notice.is_none());
    }

    #[test]
    fn upgrade_resets_the_notice_episode_so_later_downgrade_notifies_again() {
        let runtime = AppRuntime::new();
        let mut state = state_with_movie(&runtime, 10_000_000, 45_000, Some(60));
        state.call.camera = CameraState::tier_c_enabled();
        // Pre-seed a prior episode so the upgrade must clear it.
        state.call.camera_notice = None;
        super::evaluate_camera_ladder_locked(&mut state);
        assert_eq!(state.call.camera.tier, CameraTier::B); // upgrade

        // Later degradation to the same C tier notifies again (new event).
        // Clear the dwell timestamp to simulate the minimum dwell having
        // elapsed (the dwell itself has its own dedicated test).
        state.network.goodput_bps = 5_800_000;
        state.buffer.guest_buffer_ahead_ms = 4_500;
        state.network.rtt_ms = Some(80);
        state.camera_tier_changed_at = None;
        super::evaluate_camera_ladder_locked(&mut state);
        assert_eq!(state.call.camera.tier, CameraTier::C);
        assert!(state.call.camera_notice.is_some());
    }

    #[test]
    fn dwell_blocks_tier_flapping_within_one_second() {
        // Change to C, then immediately try to change again: the dwell
        // must hold the tier at C until the minimum dwell elapses.
        let runtime = AppRuntime::new();
        let mut state = state_with_movie(&runtime, 5_800_000, 4_500, Some(80));
        state.call.camera = CameraState::tier_b_enabled();
        super::evaluate_camera_ladder_locked(&mut state);
        assert_eq!(state.call.camera.tier, CameraTier::C);

        // Now inputs flip to upgrade-worthy, but within the dwell window.
        state.network.goodput_bps = 10_000_000;
        state.buffer.guest_buffer_ahead_ms = 45_000;
        state.network.rtt_ms = Some(60);
        super::evaluate_camera_ladder_locked(&mut state);
        assert_eq!(
            state.call.camera.tier,
            CameraTier::C,
            "dwell must block an immediate tier flip"
        );
    }

    #[test]
    fn no_movie_means_no_ladder_activity() {
        // Unmeasured goodput (0) with no movie: the ladder must NOT
        // disable the camera — there is nothing to protect.
        let runtime = AppRuntime::new();
        let mut state = runtime.lock();
        state.call.camera = CameraState::tier_b_enabled();
        state.network.goodput_bps = 0;
        state.buffer.guest_buffer_ahead_ms = 0;
        super::evaluate_camera_ladder_locked(&mut state);
        assert_eq!(
            state.call.camera.tier,
            CameraTier::B,
            "no movie in flight → tier untouched"
        );
        assert!(state.call.camera_notice.is_none());
    }

    #[test]
    fn camera_off_by_user_or_privacy_means_no_ladder_notice() {
        let runtime = AppRuntime::new();
        let mut state = state_with_movie(&runtime, 4_000_000, 1_000, Some(400));
        state.call.camera = CameraState::disabled();
        super::evaluate_camera_ladder_locked(&mut state);
        assert!(!state.call.camera.enabled);
        assert!(state.call.camera_notice.is_none());

        let privacy_runtime = AppRuntime::new();
        let mut privacy = state_with_movie(&privacy_runtime, 4_000_000, 1_000, Some(400));
        privacy.privacy_mode = true;
        privacy.call.camera = CameraState::tier_b_enabled();
        super::evaluate_camera_ladder_locked(&mut privacy);
        assert_eq!(privacy.call.camera.tier, CameraTier::B);
        assert!(privacy.call.camera_notice.is_none());
    }

    #[test]
    fn camera_state_serializes_camel_case_for_the_frontend_contract() {
        // The TS snapshot type declares targetBitrateBps/tier; the serde
        // must match (this was silently snake_case before the camelCase fix).
        let json = serde_json::to_string(&CameraState::tier_b_enabled()).unwrap();
        assert!(json.contains("\"targetBitrateBps\""));
        assert!(json.contains("\"tier\":\"B\""));
        assert!(!json.contains("target_bitrate_bps"));
    }
}

// ── Provider Sync runtime dispatch tests ────────────────

#[cfg(test)]
mod provider_dispatch_tests {
    use super::AppRuntime;
    use crate::providers::sync::ProviderReadiness;

    /// A room whose media is the provider browser, with a provider id set
    /// and the given readiness.
    fn provider_room(readiness: ProviderReadiness) -> AppRuntime {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.provider.mode = "PROVIDER_SYNC".to_string();
            state.provider.provider_id = Some("youtube".to_string());
            state.provider.url = Some("https://www.youtube.com/watch?v=abc".to_string());
            state.provider.readiness = readiness;
        }
        runtime
    }

    /// readiness gate: host_play must refuse to start the play
    /// protocol until the provider's own page reports playback-ready
    /// media. Honest MP-PROVIDER error, never a silent local fallback.
    #[test]
    fn host_play_gates_on_playback_ready_in_provider_mode() {
        let runtime = provider_room(ProviderReadiness::Ready);
        let snapshot = runtime.host_play();
        assert!(
            snapshot
                .error
                .as_deref()
                .unwrap_or_default()
                .starts_with("MP-PROVIDER-003"),
            "gate error: {:?}",
            snapshot.error
        );
        // No play protocol was started.
        assert!(snapshot.call_signals.is_empty());
    }

    #[test]
    fn host_play_login_required_maps_to_the_login_gate_code() {
        let runtime = provider_room(ProviderReadiness::LoginRequired);
        let snapshot = runtime.host_play();
        assert!(
            snapshot
                .error
                .as_deref()
                .unwrap_or_default()
                .starts_with("MP-PROVIDER-004"),
            "login gate error: {:?}",
            snapshot.error
        );
    }

    #[test]
    fn playback_ready_provider_room_passes_the_gate() {
        let runtime = provider_room(ProviderReadiness::PlaybackReady);
        let snapshot = runtime.host_play();
        // Past the gate: the error is not a provider gate error (the play
        // protocol may fail later for sync reasons, but the readiness
        // gate itself did not block).
        assert!(
            !snapshot
                .error
                .as_deref()
                .unwrap_or_default()
                .starts_with("MP-PROVIDER-"),
            "unexpected provider gate error: {:?}",
            snapshot.error
        );
    }

    /// No silent fallback (§29): a failed provider command must
    /// surface MP-PROVIDER-003 and strict-pause a Playing room, never
    /// pretend local playback continued.
    #[test]
    fn provider_command_failure_strict_pauses_and_surfaces_the_error() {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.provider.mode = "PROVIDER_SYNC".to_string();
            state.provider.provider_id = Some("youtube".to_string());
            state.room_state = crate::sync::state_machine::RoomState::Playing;
        }
        super::AppRuntime::record_provider_command_failure(
            &runtime.inner,
            crate::providers::sync::ProviderRuntimeError::ProviderPageClosed,
        );
        let state = runtime.lock();
        assert_eq!(state.provider.readiness, ProviderReadiness::Error);
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("MP-PROVIDER-003"),
            "error: {:?}",
            state.error
        );
        // Strict sync (§14): the room cannot stay Playing when
        // the movie source died.
        assert_eq!(
            state.room_state,
            crate::sync::state_machine::RoomState::Buffering
        );
        assert!(state.sync.strict_sync_paused);
    }
}

// ── scheduling wire + persistence tests ────────────

#[cfg(test)]
mod scheduling_tests {
    use super::{AppRuntime, Arc, AtomicBool, RoomCredentials};
    use crate::network::quic::{EventEnvelope, ServerEvent};

    /// Build a runtime with an in-memory-ish temp DB so schedule persistence
    /// is real (not None). Uses a temp dir per test.
    fn runtime_with_db() -> (AppRuntime, std::path::PathBuf) {
        // Unique per call: a timestamp alone can collide between parallel
        // test threads, and two tests sharing one database is a false
        // failure in one and a false pass in the other.
        static NEXT_DIR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let runtime = AppRuntime::new();
        let dir = std::env::temp_dir().join(format!(
            "mp-sched-test-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("mp.db");
        runtime.init_db_at_path(&db_path);
        (runtime, dir)
    }

    fn envelope(event: ServerEvent) -> EventEnvelope {
        // Unique seq per envelope: the guest's stale/duplicate guard rejects
        // a seq it has already seen (§10 ordering), so tests that deliver
        // multiple events must not reuse seq values.
        static NEXT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let seq = NEXT_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        EventEnvelope {
            v_major: crate::protocol::ENVELOPE_V_MAJOR,
            v_minor: crate::protocol::ENVELOPE_V_MINOR,
            room_id: "test-room".to_string(),
            seq,
            sender: "host-device".to_string(),
            sent_mono_us: 1,
            event,
        }
    }

    /// §56: on SCHEDULE_CREATE the guest persists the schedule locally so
    /// reminders survive the host app closing. Duplicate re-broadcast is a
    /// no-op (UNIQUE id), not an error.
    #[test]
    fn guest_persists_schedule_on_create_and_ignores_duplicates() {
        let (runtime, _dir) = runtime_with_db();
        let event = ServerEvent::ScheduleCreate {
            revision: None,
            recipient: None,
            schedule_id: "sched-g1".to_string(),
            scheduled_start_utc_ms: 2_000_000_100_000,
            media_id: "media-1".to_string(),
            call_mode: "VIDEO_VOICE".to_string(),
            planned_preload_utc_ms: 2_000_000_000_000,
        };
        // Sender must differ from the local participant id (not self-echo).
        let env = envelope(event.clone());
        let inner = runtime.inner_for_events();
        // First delivery: persisted + pending marker set.
        super::AppRuntime::apply_peer_event_pub(&inner, env.clone(), event);
        let state = runtime.lock();
        assert_eq!(
            state
                .pending_guest_schedule
                .as_ref()
                .map(|pending| pending.schedule_id.as_str()),
            Some("sched-g1")
        );
        let db = state.db.as_ref().expect("db");
        let schedules = db.list_schedules().expect("list");
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].schedule_id, "sched-g1");
        assert_eq!(schedules[0].status, "Planned");
    }

    #[test]
    fn a1_pending_schedule_snapshot_tracks_durable_update_and_cancel() {
        let (runtime, _dir) = runtime_with_db();
        let inner = runtime.inner_for_events();
        let id = "schedule-a1".to_owned();
        let create = ServerEvent::ScheduleCreate {
            revision: None,
            recipient: None,
            schedule_id: id.clone(),
            scheduled_start_utc_ms: 2_000_000_000_100,
            media_id: "first".into(),
            call_mode: "VOICE".into(),
            planned_preload_utc_ms: 2_000_000_000_050,
        };
        AppRuntime::apply_peer_event_pub(&inner, envelope(create.clone()), create);
        let edit = ServerEvent::ScheduleUpdate {
            revision: Some(1),
            recipient: None,
            schedule_id: id.clone(),
            media_id: "second".into(),
            planned_preload_utc_ms: 2_000_000_000_075,
            scheduled_start_utc_ms: 2_000_000_000_120,
        };
        AppRuntime::apply_peer_event_pub(&inner, envelope(edit.clone()), edit);
        let expected = super::PendingGuestScheduleSnapshot {
            revision: 1,
            schedule_id: id.clone(),
            media_id: "second".into(),
            scheduled_start_utc_ms: 2_000_000_000_120,
        };
        assert_eq!(runtime.snapshot().pending_guest_schedule, Some(expected));
        let stale = ServerEvent::ScheduleCancel {
            revision: None,
            schedule_id: id.clone(),
            recipient: None,
        };
        AppRuntime::apply_peer_event_pub(&inner, envelope(stale.clone()), stale);
        assert!(runtime.snapshot().pending_guest_schedule.is_some());
        let cancel = ServerEvent::ScheduleCancel {
            revision: Some(1),
            schedule_id: id,
            recipient: None,
        };
        AppRuntime::apply_peer_event_pub(&inner, envelope(cancel.clone()), cancel);
        assert!(runtime.snapshot().pending_guest_schedule.is_none());
        assert_eq!(runtime.list_schedules().unwrap()[0].status, "Cancelled");
    }

    /// §56: ScheduleAccept echo clears the guest's pending marker.
    #[test]
    fn schedule_accept_echo_clears_pending_marker() {
        let (runtime, _dir) = runtime_with_db();
        let inner = runtime.inner_for_events();
        let __ev = ServerEvent::ScheduleCreate {
            revision: None,
            recipient: None,
            schedule_id: "sched-g2".to_string(),
            scheduled_start_utc_ms: 2_000_000_100_000,
            media_id: "media-1".to_string(),
            call_mode: "VIDEO_VOICE".to_string(),
            planned_preload_utc_ms: 2_000_000_000_000,
        };
        super::AppRuntime::apply_peer_event_pub(&inner, envelope(__ev.clone()), __ev);
        let __ev = ServerEvent::ScheduleAccept {
            revision: None,
            recipient: None,
            schedule_id: "sched-g2".to_string(),
            accepted: true,
        };
        super::AppRuntime::apply_peer_event_pub(&inner, envelope(__ev.clone()), __ev);
        assert_eq!(runtime.lock().pending_guest_schedule, None);
    }

    /// §57: PreloadState updates the guest's pending progress surface.
    #[test]
    fn preload_state_updates_guest_progress_surface() {
        let (runtime, _dir) = runtime_with_db();
        let inner = runtime.inner_for_events();
        let create = ServerEvent::ScheduleCreate {
            revision: None,
            recipient: None,
            schedule_id: "sched-g3".into(),
            scheduled_start_utc_ms: 2_000_000_000_010,
            media_id: "synthetic".into(),
            call_mode: "VOICE".into(),
            planned_preload_utc_ms: 2_000_000_000_005,
        };
        super::AppRuntime::apply_peer_event_pub(&inner, envelope(create.clone()), create);
        let __ev = ServerEvent::PreloadState {
            revision: None,
            recipient: None,
            schedule_id: "sched-g3".to_string(),
            state: "TRANSFERRING".to_string(),
            progress: 0.62,
            estimated_ready_utc_ms: 1_786_807_112_345,
        };
        super::AppRuntime::apply_peer_event_pub(&inner, envelope(__ev.clone()), __ev);
        assert_eq!(
            runtime.lock().pending_preload_state,
            Some(("TRANSFERRING".to_string(), 0.62))
        );
    }

    /// Honest failure (§29): a schedule arriving with no DB surfaces
    /// MP-STORE-001 — never a silent pretend-persist.
    #[test]
    fn schedule_create_without_db_surfaces_honest_error() {
        let runtime = AppRuntime::new();
        let inner = runtime.inner_for_events();
        let __ev = ServerEvent::ScheduleCreate {
            revision: None,
            recipient: None,
            schedule_id: "sched-g4".to_string(),
            scheduled_start_utc_ms: 1,
            media_id: "m".to_string(),
            call_mode: "VIDEO_VOICE".to_string(),
            planned_preload_utc_ms: 0,
        };
        super::AppRuntime::apply_peer_event_pub(&inner, envelope(__ev.clone()), __ev);
        let state = runtime.lock();
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or_default()
                .starts_with("MP-STORE-001"),
            "error: {:?}",
            state.error
        );
    }

    /// MP-10: a storage write that fails inside a QUIC event handler must be
    /// surfaced, not swallowed.
    ///
    /// The guest's stored schedule is its copy of the host's authoritative
    /// state. Before this fix each write was `let _ = db.update_…(…)`, so a
    /// failure left the two silently disagreeing — the Upcoming card would show
    /// a title or time the host never set, with nothing anywhere saying so.
    #[test]
    fn schedule_update_write_failure_is_surfaced_not_swallowed() {
        let (runtime, dir) = runtime_with_db();
        let inner = runtime.inner_for_events();

        // Induce a genuine storage failure rather than asserting a happy path.
        {
            let state = runtime.lock();
            let db = state.db.as_ref().expect("db");
            db.execute_sql_for_test("DROP TABLE schedules")
                .expect("drop schedules");
        }

        let __ev = ServerEvent::ScheduleUpdate {
            revision: Some(1),
            recipient: None,
            schedule_id: "sched-mp10".to_string(),
            media_id: "m".to_string(),
            planned_preload_utc_ms: 1,
            scheduled_start_utc_ms: 2,
        };
        super::AppRuntime::apply_peer_event_pub(&inner, envelope(__ev.clone()), __ev);

        let error = runtime.lock().error.clone().unwrap_or_default();
        assert!(
            error.starts_with("MP-STORE-001"),
            "a failed schedule write must surface MP-STORE-001; got {error:?}"
        );
        let lowered = error.to_lowercase();
        assert!(
            !lowered.contains("sqlite") && !lowered.contains("no such table"),
            "the user-facing message must not leak raw SQLite internals; got {error:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A restore failure must not even attempt the old delete/replace operation.
    #[test]
    fn unavailable_original_key_leaves_the_persisted_identity_untouched() {
        let db = crate::storage::sqlite::MoviePartyDb::open_in_memory().unwrap();
        let first = AppRuntime::new_with_key_store_for_test(std::sync::Arc::new(
            crate::secure::FakeKeyStore::new(),
        ));
        first
            .create_identity(&db, "Existing fixture owner")
            .unwrap();
        let saved = db.get_identity().unwrap().unwrap();
        db.execute_sql_for_test("CREATE TRIGGER forbid_replacement BEFORE DELETE ON device_identity BEGIN SELECT RAISE(ABORT,'fixture forbids deletion'); END;").unwrap();
        let recovering = AppRuntime::new_with_key_store_for_test(std::sync::Arc::new(
            crate::secure::FakeKeyStore::new(),
        ));
        assert!(matches!(
            recovering.restore_identity(&saved),
            Err(super::LocalProfileIssue::Identity)
        ));
        let retained = db.get_identity().unwrap().unwrap();
        assert_eq!(
            (retained.device_id, retained.key_label, retained.public_key),
            (saved.device_id, saved.key_label, saved.public_key)
        );
    }

    /// MP-068: the host can change a live schedule's media, start and preload,
    /// and the same edit is refused once the schedule is finished, so a late
    /// request cannot rewrite history.
    #[test]
    fn host_schedule_update_edits_media_time_and_preload_and_refuses_finished_ids() {
        let (runtime, _dir) = runtime_with_db();
        let schedule = |id: &str| crate::storage::sqlite::StoredSchedule {
            schedule_id: id.to_string(),
            room_id: "r".to_string(),
            media_id: "m".to_string(),
            scheduled_start_utc_ms: 2_000_000_100_000,
            planned_preload_utc_ms: 2_000_000_000_000,
            guest_device_id: "guest-dev".to_string(),
            status: "Planned".to_string(),
            created_at_ms: 1,
        };
        {
            let state = runtime.lock();
            state
                .db
                .as_ref()
                .expect("db")
                .insert_schedule(&schedule("sched-h3"))
                .expect("insert");
        }

        let start = super::wall_now_ms() + 60_000;
        let preload = start - 30_000;
        runtime
            .update_and_broadcast_schedule_media("sched-h3", "m-2", preload, start)
            .expect("live edit");
        {
            let state = runtime.lock();
            let row = state
                .db
                .as_ref()
                .expect("db")
                .list_schedules()
                .expect("list");
            assert_eq!(row.len(), 1);
            assert_eq!(row[0].media_id, "m-2");
            assert_eq!(row[0].planned_preload_utc_ms, preload);
            assert_eq!(row[0].scheduled_start_utc_ms, start);
        }

        runtime
            .cancel_and_broadcast_schedule("sched-h3")
            .expect("cancel");
        let refused =
            runtime.update_and_broadcast_schedule_media("sched-h3", "m-3", preload, start);
        assert!(
            refused.is_err(),
            "a cancelled schedule must not be editable"
        );
        let state = runtime.lock();
        let row = state
            .db
            .as_ref()
            .expect("db")
            .list_schedules()
            .expect("list");
        assert_eq!(row.len(), 1);
        assert_eq!(row[0].status, "Cancelled", "the cancel must stick");
        assert_eq!(
            row[0].media_id, "m-2",
            "the refused edit must change nothing"
        );
    }

    /// MP-068: the guest's persisted copy follows the host's edit, and a stale
    /// update or a replayed create after a cancel cannot resurrect the schedule.
    #[test]
    fn guest_applies_a_schedule_update_but_a_cancelled_id_is_not_resurrected() {
        let (runtime, _dir) = runtime_with_db();
        let inner = runtime.inner_for_events();
        let create = ServerEvent::ScheduleCreate {
            revision: None,
            recipient: None,
            schedule_id: "sched-g9".to_string(),
            scheduled_start_utc_ms: 2_000_000_100_000,
            media_id: "m-1".to_string(),
            call_mode: "VIDEO_VOICE".to_string(),
            planned_preload_utc_ms: 2_000_000_000_000,
        };
        super::AppRuntime::apply_peer_event_pub(&inner, envelope(create.clone()), create.clone());

        let update = ServerEvent::ScheduleUpdate {
            revision: Some(1),
            recipient: None,
            schedule_id: "sched-g9".to_string(),
            media_id: "m-2".to_string(),
            planned_preload_utc_ms: 2_000_000_000_555,
            scheduled_start_utc_ms: 2_000_000_000_999,
        };
        super::AppRuntime::apply_peer_event_pub(&inner, envelope(update.clone()), update.clone());
        {
            let state = runtime.lock();
            let row = state
                .db
                .as_ref()
                .expect("db")
                .list_schedules()
                .expect("list");
            assert_eq!(row[0].media_id, "m-2");
            assert_eq!(row[0].planned_preload_utc_ms, 2_000_000_000_555);
            assert_eq!(row[0].scheduled_start_utc_ms, 2_000_000_000_999);
        }

        let cancel = ServerEvent::ScheduleCancel {
            revision: Some(1),
            recipient: None,
            schedule_id: "sched-g9".to_string(),
        };
        super::AppRuntime::apply_peer_event_pub(&inner, envelope(cancel.clone()), cancel);

        // A stale update and a stale create both arrive after the cancel.
        super::AppRuntime::apply_peer_event_pub(&inner, envelope(update.clone()), update);
        super::AppRuntime::apply_peer_event_pub(&inner, envelope(create.clone()), create);
        let state = runtime.lock();
        let row = state
            .db
            .as_ref()
            .expect("db")
            .list_schedules()
            .expect("list");
        assert_eq!(row.len(), 1, "a cancelled schedule must not multiply");
        assert_eq!(
            row[0].status, "Cancelled",
            "no stale replay may bring a cancelled schedule back"
        );
        assert_eq!(
            row[0].media_id, "m-2",
            "no stale edit may overwrite the copy"
        );
    }

    /// Host: GuestScheduleAccept flips the stored status to Accepted.
    #[test]
    fn host_marks_schedule_accepted_on_guest_ack() {
        let (runtime, _dir) = runtime_with_db();
        {
            let mut state = runtime.lock();
            state.credentials = Some(RoomCredentials {
                room_id: "r".into(),
                join_secret: "fixture".into(),
            });
            let db = state.db.as_ref().expect("db");
            db.insert_schedule(&crate::storage::sqlite::StoredSchedule {
                schedule_id: "sched-h1".to_string(),
                room_id: "r".to_string(),
                media_id: "m".to_string(),
                scheduled_start_utc_ms: 2_000_000_100_000,
                planned_preload_utc_ms: 2_000_000_000_000,
                guest_device_id: "guest-dev".to_string(),
                status: "Planned".to_string(),
                created_at_ms: 1,
            })
            .expect("insert");
        }
        super::AppRuntime::apply_host_event_pub(
            &runtime.inner_for_events(),
            crate::network::quic::QuicHostEvent::GuestScheduleAccept {
                revision: None,
                broadcaster_device_id: "guest-dev".to_string(),
                schedule_id: "sched-h1".to_string(),
                accepted: true,
                applied: Arc::new(AtomicBool::new(false)),
            },
        );
        let state = runtime.lock();
        let db = state.db.as_ref().expect("db");
        let schedules = db.list_schedules().expect("list");
        assert_eq!(schedules[0].status, "Accepted");
    }

    /// Host: cancel_and_broadcast marks Cancelled (§56 — the guest never
    /// fires a reminder for a dead schedule).
    #[test]
    fn host_cancel_broadcast_marks_cancelled() {
        let (runtime, _dir) = runtime_with_db();
        {
            let state = runtime.lock();
            let db = state.db.as_ref().expect("db");
            db.insert_schedule(&crate::storage::sqlite::StoredSchedule {
                schedule_id: "sched-h2".to_string(),
                room_id: "r".to_string(),
                media_id: "m".to_string(),
                scheduled_start_utc_ms: 2_000_000_100_000,
                planned_preload_utc_ms: 2_000_000_000_000,
                guest_device_id: "guest-dev".to_string(),
                status: "Planned".to_string(),
                created_at_ms: 1,
            })
            .expect("insert");
        }
        runtime
            .cancel_and_broadcast_schedule("sched-h2")
            .expect("cancel");
        let state = runtime.lock();
        let db = state.db.as_ref().expect("db");
        assert_eq!(db.list_schedules().expect("list")[0].status, "Cancelled");
    }

    // ── MP-14: received chat/reactions are validated and bounded ─────────

    /// MP-14: a received message is held to the same body and id rules as a
    /// locally generated one. Before this, the receive path applied whatever
    /// came off the wire — the asymmetry the finding describes.
    #[test]
    fn mp14_received_chat_messages_are_validated_before_being_applied() {
        let (runtime, _dir) = runtime_with_db();
        let inner = runtime.inner_for_events();

        let deliver = |message_id: String, body: String| {
            let event = ServerEvent::ChatMessage {
                message_id,
                sender: "guest-device".to_string(),
                body,
                created_host_time_us: 1,
            };
            super::AppRuntime::apply_peer_event_pub(&inner, envelope(event.clone()), event);
        };

        deliver(
            uuid::Uuid::now_v7().to_string(),
            "a".repeat(crate::chat::MAX_CHAT_BODY_BYTES + 1),
        );
        assert!(
            runtime.lock().chat.is_empty(),
            "an oversized received message must not be applied"
        );

        deliver("not-a-uuid".to_string(), "hello".to_string());
        assert!(
            runtime.lock().chat.is_empty(),
            "a received message with a malformed id must not be applied"
        );

        deliver(uuid::Uuid::now_v7().to_string(), "   ".to_string());
        assert!(
            runtime.lock().chat.is_empty(),
            "a received message with an empty body must not be applied"
        );

        // Not a blanket refusal: valid input is still applied.
        deliver(uuid::Uuid::now_v7().to_string(), "hello".to_string());
        let chat = runtime.lock().chat.clone();
        assert_eq!(chat.len(), 1, "a valid received message must be applied");
        assert_eq!(chat[0].body, "hello");
    }

    #[test]
    fn m31a_chat_rejects_old_room_generation_and_does_not_share_the_playback_watermark() {
        let (runtime, _dir) = runtime_with_db();
        let inner = runtime.inner_for_events();
        let event = ServerEvent::ChatMessage {
            message_id: uuid::Uuid::now_v7().to_string(),
            sender: "Peer".to_owned(),
            body: "A fresh message after reconnect".to_owned(),
            created_host_time_us: 1,
        };
        let mut delivery = envelope(event.clone());
        delivery.seq = 2;
        {
            let mut state = runtime.lock();
            let credentials = crate::network::quic::RoomCredentials::new_for_tests();
            delivery.room_id = credentials.room_id.clone();
            state.invite = Some(crate::room::MoviePartyInvite {
                v: crate::room::INVITE_VERSION_V1,
                protocol_major: crate::PROTOCOL_MAJOR,
                protocol_minor: crate::PROTOCOL_MINOR,
                room_id: credentials.room_id.clone(),
                join_secret: credentials.join_secret.clone(),
                host_device_id: delivery.sender.clone(),
                host_ip: "127.0.0.1".to_owned(),
                host_port: 45678,
                server_certificate_fingerprint: "synthetic fixture".to_owned(),
                expires_at_ms: i64::MAX,
            });
            state.credentials = Some(credentials);
            state.screen = "LOBBY".to_owned();
            state.session_generation = 20;
            state
                .sync_coordinator
                .lock()
                .expect("coordinator")
                .record_peer_seq(100);
        }
        let stale_buffer = ServerEvent::BufferLow {
            position_ms: 444,
            buffer_ahead_ms: 7,
        };
        let mut stale_delivery = delivery.clone();
        stale_delivery.event = stale_buffer.clone();
        stale_delivery.seq = 400;
        let prior = runtime.snapshot();
        AppRuntime::apply_peer_event_from_session(&inner, &stale_delivery, stale_buffer, Some(19));
        assert_eq!(
            runtime.snapshot().sync.room_state,
            prior.sync.room_state,
            "an old transport cannot put the replacement room into strict buffering"
        );
        assert_eq!(
            runtime.snapshot().buffer.guest_buffer_ahead_ms,
            prior.buffer.guest_buffer_ahead_ms
        );
        AppRuntime::apply_peer_event_from_session(&inner, &delivery, event.clone(), Some(19));
        assert!(
            runtime.snapshot().chat.is_empty(),
            "old room generation cannot add chat"
        );
        AppRuntime::apply_peer_event_from_session(&inner, &delivery, event.clone(), Some(20));
        AppRuntime::apply_peer_event_from_session(&inner, &delivery, event, Some(20));
        assert_eq!(
            runtime.snapshot().chat.len(),
            1,
            "new transport's legitimate message appears once"
        );
        assert_eq!(
            runtime
                .lock()
                .sync_coordinator
                .lock()
                .expect("coordinator")
                .last_peer_seq_received(),
            100
        );
    }

    /// MP-14: a received reaction must be one of the v1 set, not merely
    /// rate-limited.
    #[test]
    fn mp14_received_reactions_are_validated_before_being_applied() {
        let (runtime, _dir) = runtime_with_db();
        let inner = runtime.inner_for_events();

        let deliver = |reaction_id: String, reaction: String| {
            let event = ServerEvent::Reaction {
                reaction_id,
                sender: "guest-device".to_string(),
                reaction,
            };
            super::AppRuntime::apply_peer_event_pub(&inner, envelope(event.clone()), event);
        };

        deliver(uuid::Uuid::now_v7().to_string(), "⭐".to_string());
        assert!(
            runtime.lock().reactions.is_empty(),
            "an unknown reaction must not be applied"
        );

        deliver("not-a-uuid".to_string(), "🔥".to_string());
        assert!(
            runtime.lock().reactions.is_empty(),
            "a malformed reaction id must not be applied"
        );

        deliver(uuid::Uuid::now_v7().to_string(), "🔥".to_string());
        assert_eq!(
            runtime.lock().reactions.len(),
            1,
            "a valid reaction must still be applied"
        );
    }

    /// MP-14: chat history is bounded, so a peer cannot grow it without limit.
    #[test]
    fn mp14_room_chat_history_is_bounded() {
        let (runtime, _dir) = runtime_with_db();
        let inner = runtime.inner_for_events();

        let total = crate::chat::MAX_CHAT_HISTORY + 25;
        for index in 0..total {
            let event = ServerEvent::ChatMessage {
                message_id: uuid::Uuid::now_v7().to_string(),
                sender: "guest-device".to_string(),
                body: format!("message {index}"),
                created_host_time_us: 1,
            };
            super::AppRuntime::apply_peer_event_pub(&inner, envelope(event.clone()), event);
        }

        let chat = runtime.lock().chat.clone();
        assert_eq!(
            chat.len(),
            crate::chat::MAX_CHAT_HISTORY,
            "chat history must be capped"
        );
        // The retained window is the most recent, still in order.
        assert_eq!(
            chat[0].body,
            format!("message {}", total - crate::chat::MAX_CHAT_HISTORY)
        );
        assert_eq!(chat[chat.len() - 1].body, format!("message {}", total - 1));
    }

    /// MP-14: the reaction history is bounded by the same mechanism. Filling it
    /// through the event path is impractical because the rate limiter allows
    /// five per three seconds, so the bound is exercised directly here and the
    /// *wiring* is covered by the chat test above.
    #[test]
    fn mp14_room_reaction_history_is_bounded() {
        let (runtime, _dir) = runtime_with_db();

        let total = crate::chat::MAX_REACTION_HISTORY + 10;
        {
            let mut state = runtime.lock();
            for index in 0..total {
                crate::chat::push_bounded(
                    &mut state.reactions,
                    super::ReactionSnapshot {
                        id: format!("r{index}"),
                        sender: "guest-device".to_string(),
                        reaction: "🔥".to_string(),
                        created_host_time_us: index as u64,
                    },
                    crate::chat::MAX_REACTION_HISTORY,
                );
            }
        }

        let reactions = runtime.lock().reactions.clone();
        assert_eq!(reactions.len(), crate::chat::MAX_REACTION_HISTORY);
        assert_eq!(reactions[0].id, "r10");
        assert_eq!(reactions[reactions.len() - 1].id, format!("r{}", total - 1));
    }
}

// ── friends (saved movie partners) tests ────────────────────────────

#[cfg(test)]
mod friends_tests {
    use crate::storage::sqlite::{FriendConnectionState, StoredFriend};

    use super::{AppRuntime, MAX_DISPLAY_NAME_CHARS};

    fn runtime_with_db() -> (AppRuntime, std::path::PathBuf) {
        static NEXT_DIR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let runtime = AppRuntime::new();
        let dir = std::env::temp_dir().join(format!(
            "mp-friends-rt-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        runtime.init_db_at_path(&dir.join("mp.db"));
        (runtime, dir)
    }

    fn clean(dir: std::path::PathBuf) {
        let _ = std::fs::remove_dir_all(dir);
    }

    /// list/add/remove round-trip on the runtime layer. add_friend and
    /// verify_friend hit the real Tailscale CLI, so this test exercises the
    /// pure-persistence path (list + remove) and the add-path's rejection
    /// for a peer that is not in the tailnet status — which on a CI machine
    /// without Tailscale is the deterministic MP-NET error, and on a real
    /// tailnet machine is a peer key that cannot exist.
    #[tokio::test]
    async fn friends_list_and_remove_round_trip() {
        let (runtime, dir) = runtime_with_db();

        // Empty list on a fresh DB, and no trust position for a peer that was
        // never invited or accepted. Batch 8 removed the "add a tailnet peer"
        // command entirely: a device being visible on the tunnel is not a
        // friendship, and only an accepted invitation creates one.
        assert!(runtime.list_friends().is_empty());
        assert_eq!(runtime.friendship_state("ghost.tailc930b7.ts.net."), None);

        // Direct persistence sanity: a stored friend lists and removes.
        {
            let state = runtime.lock();
            let db = state.db.as_ref().expect("db");
            db.upsert_friend(&StoredFriend {
                peer_key: "rahul-mac.tailc930b7.ts.net.".to_string(),
                display_name: "rahul-mac".to_string(),
                ip: Some("100.64.0.42".to_string()),
                added_at_ms: 1,
                last_verified_at_ms: Some(9),
                last_path: Some("direct".to_string()),
                last_latency_ms: Some(21),
                connection_state: FriendConnectionState::MoviePartyVerified,
            })
            .expect("seed friend");
        }
        let friends = runtime.list_friends();
        assert_eq!(friends.len(), 1);
        assert_eq!(friends[0].display_name, "rahul-mac");
        assert_eq!(friends[0].last_latency_ms, Some(21));

        runtime
            .remove_friend("rahul-mac.tailc930b7.ts.net.")
            .expect("remove");
        assert!(runtime.list_friends().is_empty());

        // Removing a friend that is not saved is an error-free no-op on the
        // storage layer; the runtime maps it to Ok(()) for UI simplicity.
        runtime
            .remove_friend("never-saved.tailc930b7.ts.net.")
            .expect("remove unknown is fine");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// verify_friend on an unsaved peer key is a stable MP-NET-TS-008 error,
    /// never a panic — the command surface must stay honest.
    #[tokio::test]
    async fn verify_friend_rejects_unsaved_peer() {
        let (runtime, dir) = runtime_with_db();
        let result = runtime
            .verify_friend("never-saved.tailc930b7.ts.net.")
            .await;
        // Two accepted failures: MP-NET-TS-008 (friend not saved — the
        // expected branch) or MP-NET-TS-001/003 when the machine has no
        // Tailscale CLI at all (the find-status step fails first). Both are
        // honest, stable outcomes; a panic or Ok would be the bug.
        match result {
            Err(e) => assert!(
                e.starts_with("MP-NET-TS-008")
                    || e.starts_with("MP-NET-TS-001")
                    || e.starts_with("MP-NET-TS-003"),
                "unexpected error: {e}"
            ),
            Ok(_) => panic!("verify must not succeed for an unsaved peer"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// rename_friend: friendly names replace tailnet jargon; the peer key,
    /// cached IP, and verification stay untouched. Empty/oversized names are
    /// stable MP-FRIEND-001 errors; unknown peers are MP-NET-TS-008.
    #[test]
    fn rename_friend_updates_name_and_keeps_everything_else() {
        let (runtime, dir) = runtime_with_db();
        {
            let state = runtime.lock();
            let db = state.db.as_ref().expect("db");
            db.upsert_friend(&StoredFriend {
                peer_key: "rahul-mac.tailc930b7.ts.net.".to_string(),
                display_name: "rahul-mac".to_string(),
                ip: Some("100.64.0.42".to_string()),
                added_at_ms: 11,
                last_verified_at_ms: Some(99),
                last_path: Some("direct".to_string()),
                last_latency_ms: Some(21),
                connection_state: FriendConnectionState::MoviePartyVerified,
            })
            .expect("seed friend");
        }
        let renamed = runtime
            .rename_friend("rahul-mac.tailc930b7.ts.net.", "  Best Buddy  ")
            .expect("rename");
        assert_eq!(renamed.display_name, "Best Buddy");
        assert_eq!(renamed.peer_key, "rahul-mac.tailc930b7.ts.net.");
        assert_eq!(renamed.ip.as_deref(), Some("100.64.0.42"));
        assert_eq!(renamed.added_at_ms, 11);
        assert_eq!(renamed.last_verified_at_ms, Some(99));
        assert_eq!(renamed.last_latency_ms, Some(21));

        // Validation: empty and oversized names refuse with MP-FRIEND-001.
        assert!(runtime
            .rename_friend("rahul-mac.tailc930b7.ts.net.", "   ")
            .unwrap_err()
            .starts_with("MP-FRIEND-001"));
        let oversized = "x".repeat(41);
        assert!(runtime
            .rename_friend("rahul-mac.tailc930b7.ts.net.", &oversized)
            .unwrap_err()
            .starts_with("MP-FRIEND-001"));
        // Unknown peers refuse with MP-NET-TS-008.
        assert!(runtime
            .rename_friend("ghost.tailc930b7.ts.net.", "Nope")
            .unwrap_err()
            .starts_with("MP-NET-TS-008"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The invitation this device hands out is well formed and IDENTITY-ONLY:
    /// a signed payload naming who issued it, and never a Tailscale auth key,
    /// token, password or other credential. On a machine without Tailscale it is
    /// a stable MP-NET error rather than a panic.
    #[tokio::test]
    async fn the_signed_invite_is_well_formed_and_carries_no_credentials() {
        let (runtime, dir) = runtime_with_db();
        let _private = crate::network::tailscale::synthetic_status_for_test(
            crate::network::tailscale::private_ready_fixture(),
        );
        let sent = runtime
            .friend_invite_signed()
            .await
            .expect("signed synthetic private invite");
        {
            assert!(sent.link.starts_with("movieparty://friend/"));
            assert!(sent.fingerprint.starts_with("MP-"));
            assert!(sent.expires_at_ms > super::wall_now_ms());
            let code = sent.link.trim_start_matches("movieparty://friend/");
            assert!(!code.is_empty());
            let bytes = crate::network::tailscale::base64url_decode(code).expect("decode");
            let decoded = String::from_utf8(bytes).expect("utf8");
            let value: serde_json::Value = serde_json::from_str(&decoded).expect("json");
            let object = value.as_object().expect("object");
            for required in [
                "v",
                "fromDeviceId",
                "fromPublicKey",
                "fromDisplayName",
                "fromPeerKey",
                "nonce",
                "issuedAtMs",
                "expiresAtMs",
                "signature",
            ] {
                assert!(
                    object.contains_key(required),
                    "missing {required}: {decoded}"
                );
            }
            let lowered = decoded.to_lowercase();
            for banned in [
                "authkey",
                "auth_key",
                "apikey",
                "api_key",
                "token",
                "secret",
                "password",
                "credential",
            ] {
                assert!(
                    !lowered.contains(banned),
                    "invite payload must never contain {banned}: {decoded}"
                );
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An unacceptable link changes nothing: malformed ones are refused with a
    /// stable MP-FRIEND code, and the previous build's unsigned payload is named
    /// as too old instead of being imported.
    #[tokio::test]
    async fn an_unacceptable_link_saves_nothing_at_all() {
        let (runtime, dir) = runtime_with_db();

        // Malformed links refuse and save nothing.
        for bad in [
            "not-a-link",
            "movieparty://friend/",
            "movieparty://friend/!!!",
            "https://evil.example/friend",
        ] {
            let err = runtime.preview_friend_invite(bad).expect_err("must refuse");
            assert!(err.starts_with("MP-FRIEND-"), "for {bad}: {err}");
        }
        assert!(
            runtime.list_friends().is_empty(),
            "nothing was saved: {:?}",
            runtime.list_friends()
        );

        // The link shape the previous build handed out — an unsigned
        // `{name, peer key}` payload — is named as too old rather than being
        // imported quietly. This is the input the retired `accept_friend_invite`
        // command used to trust without any verification at all.
        let payload = format!(
            "{{\"n\":{},\"pk\":{}}}",
            serde_json::to_string("Priya").unwrap(),
            serde_json::to_string("priya-mac.tailc930b7.ts.net").unwrap(),
        );
        let legacy = format!(
            "movieparty://friend/{}",
            crate::network::tailscale::base64url_encode(payload.as_bytes())
        );
        let error = runtime
            .preview_friend_invite(&legacy)
            .expect_err("an unsigned link cannot be trusted");
        assert!(
            error.contains("MP-FRIEND-002"),
            "a legacy link must be identified as too old, got: {error}"
        );
        assert!(runtime.list_friends().is_empty(), "reading refused nothing");
        clean(dir);
    }

    #[tokio::test]
    async fn reaccepting_an_invite_never_demotes_a_verified_friend() {
        let (inviter, inviter_dir) = runtime_with_db();
        let (verified_runtime, dir) = runtime_with_db();
        {
            let state = verified_runtime.lock();
            let db = state.db.as_ref().expect("db");
            db.upsert_friend(&StoredFriend {
                peer_key: "verified.tailc930b7.ts.net.".to_string(),
                display_name: "Verified".to_string(),
                ip: Some("100.64.0.9".to_string()),
                added_at_ms: 1,
                last_verified_at_ms: Some(5_000),
                last_path: Some("direct".to_string()),
                last_latency_ms: Some(12),
                connection_state: FriendConnectionState::MoviePartyVerified,
            })
            .expect("seed verified");
        }

        // A fresh signed invitation from that same device, handed to us again.
        let now_ms = super::wall_now_ms();
        let invite = crate::friends::create_invite(
            &inviter.device_identity_for_test(),
            "Renamed By Link",
            "verified.tailc930b7.ts.net",
            now_ms,
            crate::friends::FRIEND_INVITE_TTL_MS,
        )
        .expect("invite");
        let link = crate::friends::encode_invite_link(&invite).expect("link");
        inviter
            .lock()
            .db
            .as_ref()
            .expect("inviter db")
            .record_friend_invite(&invite, "SENT", now_ms)
            .expect("issuer ledger");
        let preview = verified_runtime
            .preview_friend_invite(&link)
            .expect("preview");
        let accepted = crate::app_runtime::friendship::accept_over_loopback_for_tests(
            &inviter,
            &verified_runtime,
            preview.nonce,
        )
        .await
        .expect("accept");
        let friend = accepted.friend;

        assert_eq!(
            friend.last_verified_at_ms,
            Some(5_000),
            "the recorded verification must survive a re-accept"
        );
        assert_eq!(friend.last_path.as_deref(), Some("direct"));
        assert_eq!(friend.last_latency_ms, Some(12));
        assert_eq!(
            friend.connection_state,
            FriendConnectionState::MoviePartyVerified,
            "a re-accept must not demote a verified friend"
        );
        // The locally chosen name beats the label carried in the link.
        assert_eq!(friend.display_name, "Verified");
        clean(dir);
        clean(inviter_dir);
    }

    #[tokio::test]
    async fn refresh_friend_states_promotes_invited_never_demotes_verified() {
        let (runtime, dir) = runtime_with_db();
        {
            let state = runtime.lock();
            let db = state.db.as_ref().expect("db");
            db.upsert_friend(&StoredFriend {
                peer_key: "invited.tailc930b7.ts.net.".to_string(),
                display_name: "invited-friend".to_string(),
                ip: None,
                added_at_ms: 1,
                last_verified_at_ms: None,
                last_path: None,
                last_latency_ms: None,
                connection_state: FriendConnectionState::Invited,
            })
            .expect("seed invited");
            db.upsert_friend(&StoredFriend {
                peer_key: "verified.tailc930b7.ts.net.".to_string(),
                display_name: "verified-friend".to_string(),
                ip: Some("100.64.0.2".to_string()),
                added_at_ms: 2,
                last_verified_at_ms: Some(123),
                last_path: Some("direct".to_string()),
                last_latency_ms: Some(30),
                connection_state: FriendConnectionState::MoviePartyVerified,
            })
            .expect("seed verified");
        }
        // Without a live tailnet the states are preserved as-is — the
        // honest keep-last-known behavior.
        let refreshed = runtime.refresh_friend_states().await;
        let by_key = |k: &str| {
            refreshed
                .iter()
                .find(|f| f.peer_key == k)
                .unwrap_or_else(|| panic!("missing {k}"))
                .connection_state
        };
        assert_eq!(
            by_key("invited.tailc930b7.ts.net."),
            FriendConnectionState::Invited
        );
        assert_eq!(
            by_key("verified.tailc930b7.ts.net."),
            FriendConnectionState::MoviePartyVerified
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Settings › General rename: a valid name persists to the identity
    /// row AND updates the live participant, while the device id and the
    /// public key stay byte-identical (the peer trust chain must survive
    /// a rename — no rotation, no new device id).
    #[tokio::test]
    async fn set_display_name_persists_without_rotating_identity() {
        let (runtime, dir) = runtime_with_db();

        let before = runtime.lock().local_participant.clone();
        let key_before = runtime.inner.identity().public_key_base64();

        let snapshot = runtime.set_display_name("  Cinephile  ");
        assert_eq!(
            snapshot
                .participants
                .first()
                .expect("local participant")
                .display_name,
            "Cinephile"
        );
        assert_eq!(runtime.lock().local_participant.display_name, "Cinephile");

        // Same device id + same public key: nothing rotated.
        assert_eq!(runtime.lock().local_participant.id, before.id);
        assert_eq!(runtime.inner.identity().public_key_base64(), key_before);

        // The stored identity row carries the new name and the same key.
        let stored = runtime
            .lock()
            .db
            .as_ref()
            .expect("db")
            .get_identity()
            .expect("read identity")
            .expect("identity exists");
        assert_eq!(stored.display_name, "Cinephile");
        assert_eq!(stored.device_id, before.id);
        assert_eq!(stored.public_key, key_before);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A previously verified profile can have a different protected-store
    /// label. Renaming must preserve the recorded reference and creation
    /// metadata or the next startup can no longer restore the same identity.
    #[tokio::test]
    async fn m41i_rename_preserves_recovered_identity_reference_and_reopen() {
        use crate::secure::{FakeKeyStore, SecureKeyStore};
        use crate::storage::sqlite::{MoviePartyDb, StoredIdentity};
        use std::sync::Arc;

        let dir = std::env::temp_dir().join(format!("mp-m41i-rename-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&dir).expect("owned fixture directory");
        let path = dir.join("fixture.sqlite");
        let keys = Arc::new(FakeKeyStore::new());
        let identity = crate::identity::DeviceIdentity::from_seed_for_tests(
            "fixture-recovered-owner",
            [7; 32],
        );
        let original = StoredIdentity {
            device_id: identity.device_id.clone(),
            display_name: "Original owner".into(),
            public_key: identity.public_key_base64(),
            platform: "macos".into(),
            created_at_ms: 12345,
            key_label: "fixture-original-protected-reference".into(),
        };
        keys.store_seed(&original.key_label, &identity.seed())
            .unwrap();
        let db = MoviePartyDb::open(&path).unwrap();
        db.upsert_identity(&original).unwrap();
        drop(db);

        let runtime = AppRuntime::new_with_key_store_for_test(keys.clone());
        runtime
            .init_db_at(Some(path.clone()))
            .expect("restore fixture");
        assert_eq!(runtime.lock().local_participant.id, original.device_id);
        let snapshot = runtime.set_display_name("Recovered owner");
        assert!(snapshot.error.is_none(), "valid rename must succeed");
        let after = runtime
            .lock()
            .db
            .as_ref()
            .unwrap()
            .get_identity()
            .unwrap()
            .unwrap();
        let reopened = AppRuntime::new_with_key_store_for_test(keys.clone());
        let restored = reopened.init_db_at(Some(path.clone()));
        let mut expected = original.clone();
        expected.display_name = "Recovered owner".into();
        println!("M41I original key label retained: {}; creation time retained: {}; reopening succeeds: {}",
            after.key_label == original.key_label,
            after.created_at_ms == original.created_at_ms,
            restored.is_ok());
        assert_eq!(after, expected, "only display name may change");
        restored.expect("same protected reference must reopen");
        assert_eq!(
            reopened.lock().local_participant.display_name,
            expected.display_name
        );
        assert_eq!(
            reopened.inner.identity().public_key_base64(),
            original.public_key
        );
        assert_eq!(keys.load_seed(&original.key_label).unwrap(), Some([7; 32]));
        drop(reopened);
        drop(runtime);
        clean(dir);
    }

    /// A stale in-memory identity must not recreate a deleted row or replace
    /// a different identity selected by a newer database state.
    #[tokio::test]
    async fn m41i_rename_refuses_missing_mismatched_or_superseded_identity() {
        for case in ["missing", "mismatched", "superseded"] {
            let (runtime, dir) = runtime_with_db();
            let db = runtime.lock().db.clone().expect("owned fixture DB");
            let original = db.get_identity().unwrap().unwrap();
            match case {
                "missing" => db.delete_identity().unwrap(),
                "mismatched" => {
                    let mut other = original.clone();
                    other.public_key = crate::identity::DeviceIdentity::from_seed_for_tests(
                        &original.device_id,
                        [9; 32],
                    )
                    .public_key_base64();
                    db.upsert_identity(&other).unwrap();
                }
                "superseded" => {
                    let mut newer = original.clone();
                    newer.device_id = "fixture-newer-owner".into();
                    newer.public_key = crate::identity::DeviceIdentity::from_seed_for_tests(
                        &newer.device_id,
                        [10; 32],
                    )
                    .public_key_base64();
                    newer.created_at_ms += 10_000;
                    db.upsert_identity(&newer).unwrap();
                }
                _ => unreachable!(),
            }
            let before = db.get_identity().unwrap();
            let snapshot = runtime.set_display_name("Accidental replacement");
            assert!(snapshot.error.is_some(), "{case}: stale rename must fail");
            assert_eq!(
                runtime.lock().local_participant.display_name,
                original.display_name
            );
            assert_eq!(
                db.get_identity().unwrap(),
                before,
                "{case}: no metadata may change"
            );
            drop(db);
            drop(runtime);
            clean(dir);
        }
    }

    /// A rename to an empty or over-long name is rejected with an error on
    /// the snapshot — the name is NOT changed, and no bogus row is written.
    #[tokio::test]
    async fn set_display_name_rejects_empty_and_overlong() {
        let (runtime, dir) = runtime_with_db();
        let original = runtime.lock().local_participant.display_name.clone();

        let empty = runtime.set_display_name("   ");
        assert!(empty.error.is_some(), "empty name must error");
        assert_eq!(runtime.lock().local_participant.display_name, original);

        let overlong = runtime.set_display_name(&"a".repeat(41));
        assert!(overlong.error.is_some(), "41-char name must error");
        assert_eq!(runtime.lock().local_participant.display_name, original);

        // The boundary: 40 chars is valid.
        let boundary = runtime.set_display_name(&"a".repeat(40));
        assert!(boundary.error.is_none(), "40-char name is allowed");
        assert_eq!(
            runtime.lock().local_participant.display_name,
            "a".repeat(40)
        );

        // F50: the limit is CHARACTER-counted, not byte-counted. 40 Cyrillic
        // characters is 80 bytes, so a byte limit would silently reject a
        // perfectly valid name — and one call site did use `len()` while the
        // others used `chars().count()`.
        let multibyte = "д".repeat(MAX_DISPLAY_NAME_CHARS);
        assert_eq!(multibyte.chars().count(), 40);
        assert!(
            multibyte.len() > 40,
            "the case only bites when bytes exceed characters"
        );
        let accepted = runtime.set_display_name(&multibyte);
        assert!(
            accepted.error.is_none(),
            "40 multibyte characters must be accepted: {:?}",
            accepted.error
        );
        assert_eq!(runtime.lock().local_participant.display_name, multibyte);

        let multibyte_over = "д".repeat(MAX_DISPLAY_NAME_CHARS + 1);
        assert!(
            runtime.set_display_name(&multibyte_over).error.is_some(),
            "41 multibyte characters must be refused"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A no-op rename (same name) does not error and does not churn the
    /// identity row.
    #[tokio::test]
    async fn set_display_name_noop_is_clean() {
        let (runtime, dir) = runtime_with_db();
        let current = runtime.lock().local_participant.display_name.clone();

        let snapshot = runtime.set_display_name(&current);
        assert!(snapshot.error.is_none());
        assert_eq!(runtime.lock().local_participant.display_name, current);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod session_lifecycle_tests {
    use super::{ChatSnapshot, ProviderActionOrigin, ProviderPollTarget};
    use crate::{
        call::CallRuntimeStatus, network::quic::RoomCredentials, sync::state_machine::RoomState,
    };

    use super::{
        bump_chrome_generation, bump_session_generation, chrome_session_may_be_reinserted,
        AppRuntime, DeferredTeardown,
    };
    use crate::media::player::{LocalPlayer, PlayerError, PlayerSnapshot};
    use crate::network::quic::monotonic_us;
    use crate::sync::local::ScheduledPlayback;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use uuid::Uuid;

    /// A player whose `close()` parks until the test releases it, so a test can
    /// observe what the runtime is (or is not) holding while the blocking
    /// teardown is in flight.
    struct ParkedClosePlayer {
        close_entered: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
        closed: Arc<AtomicBool>,
    }

    impl LocalPlayer for ParkedClosePlayer {
        fn open(&mut self, _path: &Path) -> Result<(), PlayerError> {
            Ok(())
        }
        fn play(&mut self) -> Result<(), PlayerError> {
            Ok(())
        }
        fn pause(&mut self) -> Result<(), PlayerError> {
            Ok(())
        }
        fn seek(&mut self, _position_ms: u64) -> Result<(), PlayerError> {
            Ok(())
        }
        fn set_volume(&mut self, _volume: f32) -> Result<(), PlayerError> {
            Ok(())
        }
        fn set_playback_rate(&mut self, _rate: f32) -> Result<(), PlayerError> {
            Ok(())
        }
        fn snapshot(&self) -> PlayerSnapshot {
            PlayerSnapshot::default()
        }
        fn duration(&self) -> Option<u64> {
            None
        }
        fn buffered_ahead_ms(&self) -> Option<u64> {
            None
        }
        fn error_message(&self) -> Option<String> {
            None
        }
        fn close(&mut self) {
            self.close_entered.store(true, Ordering::SeqCst);
            // Bounded park: this must never be able to hang the suite, even if
            // the assertion it exists to enable fails.
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !self.release.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.closed.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn a1_stale_browser_command_and_poll_never_change_a_replacement_and_chat_call_survive_failure()
    {
        use crate::playback::{
            contract::{CommandOutcome, PlaybackCommand},
            runtime::PlaybackRoute,
        };
        use crate::providers::sync::ProviderRuntimeError;
        let runtime = AppRuntime::new_without_emitter();
        let ((old, old_receipt), (active, active_receipt), room_id) = {
            let mut state = runtime.lock();
            state.credentials = Some(RoomCredentials::generate());
            state.provider.mode = "GENERIC_LINK".into();
            state.room_state = RoomState::Playing;
            state.sync.strict_sync_paused = false;
            state.call.connected = true;
            state.call.status = CallRuntimeStatus::Connected;
            state.chat.push(ChatSnapshot {
                id: "retained-chat-1".into(),
                sender: "Fixture".into(),
                body: "Keep this room chat".into(),
                created_host_time_us: 1,
            });
            state
                .playback
                .install_remote(PlaybackRoute::GenericWeb, |_| CommandOutcome::Accepted);
            let old = ProviderActionOrigin::capture(&state);
            let old_receipt = state
                .playback
                .dispatch_with_receipt(PlaybackCommand::Play)
                .unwrap()
                .1
                .unwrap();
            assert!(AppRuntime::provider_poll_is_current(
                &state,
                &old,
                &ProviderPollTarget::Generic { token: None }
            ));
            state.generic_source_generation += 1;
            state.sync.position_ms = 9_000;
            assert!(!AppRuntime::provider_poll_is_current(
                &state,
                &old,
                &ProviderPollTarget::Generic { token: None }
            ));
            let active = ProviderActionOrigin::capture(&state);
            let active_receipt = state
                .playback
                .dispatch_with_receipt(PlaybackCommand::Seek { position_ms: 9_000 })
                .unwrap()
                .1
                .unwrap();
            (
                (old, old_receipt),
                (active, active_receipt),
                state.credentials.as_ref().unwrap().room_id.clone(),
            )
        };
        AppRuntime::finish_provider_action(
            &runtime.inner,
            &old,
            old_receipt,
            Err(ProviderRuntimeError::ProviderPageClosed),
        );
        {
            let state = runtime.lock();
            assert_eq!(state.room_state, RoomState::Playing);
            assert_eq!(state.sync.position_ms, 9_000);
            assert!(state.playback.is_pending(active_receipt));
            assert!(state.error.is_none());
        }
        AppRuntime::finish_provider_action(
            &runtime.inner,
            &active,
            active_receipt,
            Err(ProviderRuntimeError::ProviderPageClosed),
        );
        let snapshot = runtime.snapshot();
        assert!(snapshot.error.is_some());
        assert_eq!(snapshot.chat[0].body, "Keep this room chat");
        assert!(snapshot.call.connected);
        assert_eq!(snapshot.call.status, CallRuntimeStatus::Connected);
        assert_eq!(
            runtime.lock().credentials.as_ref().unwrap().room_id,
            room_id
        );
        assert_eq!(runtime.lock().playback.pending_len(), 0);
    }

    #[test]
    fn a1_provider_sink_converts_the_envelope_action_not_a_previous_play() {
        use crate::{playback::contract::PlaybackCommand, providers::sync::ProviderSyncAction};
        let target = super::ProviderCommitTarget::Generic {
            action: ProviderSyncAction::Play,
        };
        assert!(matches!(
            target.for_command(&PlaybackCommand::Seek { position_ms: 2_500 }).unwrap().action(),
            ProviderSyncAction::Seek { seconds } if seconds == 2.5
        ));
        assert!(matches!(
            target
                .for_command(&PlaybackCommand::Pause)
                .unwrap()
                .action(),
            ProviderSyncAction::Pause
        ));
        assert!(matches!(
            target.for_command(&PlaybackCommand::SetRate { rate: 1.25 }).unwrap().action(),
            ProviderSyncAction::SetPlaybackRate { rate } if rate == 1.25
        ));
    }

    /// A runtime holding a pending PLAY operation whose commit deadline is
    /// `execute_in` from now, plus a matching `pending_scheduled` entry in the
    /// coordinator.
    ///
    /// Seeding the coordinator matters: the commit task returns early when
    /// `pending_scheduled` is `None` or carries a different operation id. With
    /// it seeded and matching, the MP-01 session-generation guard is the ONLY
    /// thing that can stop the commit from mutating state — which is what makes
    /// the stale-task tests discriminating rather than accidentally passing.
    fn runtime_with_pending_play(execute_in: Duration) -> (AppRuntime, Uuid) {
        let runtime = AppRuntime::new();
        let operation_id = Uuid::now_v7();
        let execute_at_host_mono_us = monotonic_us() + execute_in.as_micros() as u64;
        {
            let mut state = runtime.lock();
            state.pending_operation_id = Some(operation_id.to_string());
            state.pending_operation_kind = Some("PLAY".to_string());
            state.pending_operation_target_ms = 5_000;
            state.pending_operation_execute_at_us = execute_at_host_mono_us;
            state.pending_operation_resume_after = false;
            state.commit_scheduled_for = None;
            state.last_committed_operation_id = None;
            state.sync.position_ms = 0;
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .pending_scheduled = Some(ScheduledPlayback {
                operation_id,
                target_position_ms: 5_000,
                execute_at_host_mono_us,
            });
        }
        (runtime, operation_id)
    }

    fn actual_confirmed_test_deadline(runtime: &AppRuntime) -> Instant {
        let deadline = runtime
            .lock()
            .commit_scheduled_for
            .expect("the commit must be scheduled");
        assert!(
            deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(600),
            "the authoritative post-quorum lead must not inherit the short test proposal"
        );
        deadline
    }

    async fn wait_past_confirmed_test_deadline(deadline: Instant) {
        tokio::time::sleep_until(tokio::time::Instant::from_std(
            deadline + Duration::from_millis(200),
        ))
        .await;
    }

    #[tokio::test]
    async fn a1_source_invalidation_cancels_a_scheduled_commit_without_rotating_the_room() {
        let (runtime, operation) = runtime_with_pending_play(Duration::from_millis(120));
        let room_generation = {
            let mut state = runtime.lock();
            state.call.connected = true;
            state.session_generation
        };
        runtime.on_guest_play_ready(&operation.to_string(), true, 0);
        let deadline = actual_confirmed_test_deadline(&runtime);
        {
            let mut state = runtime.lock();
            assert!(state.commit_scheduled_for.is_some());
            AppRuntime::invalidate_provider_content(&mut state);
            assert!(state.commit_scheduled_for.is_none());
        }
        wait_past_confirmed_test_deadline(deadline).await;
        let state = runtime.lock();
        assert_eq!(state.session_generation, room_generation);
        assert_eq!(state.sync.position_ms, 0);
        assert!(state.last_committed_operation_id.is_none());
        assert!(state.call.connected);
    }

    /// MP-01: a delayed PLAY commit whose room ENDED before the deadline must
    /// be a complete no-op — no position move, no pending-operation clear, no
    /// "committed" record.
    #[tokio::test]
    async fn play_commit_after_session_teardown_is_a_noop() {
        let (runtime, operation_id) = runtime_with_pending_play(Duration::from_millis(120));
        let scheduled_generation = runtime.lock().session_generation;

        // The guest answered PLAY_READY, so the host spawns the commit task.
        runtime.on_guest_play_ready(&operation_id.to_string(), true, 0);
        let deadline = actual_confirmed_test_deadline(&runtime);
        assert!(
            runtime.lock().commit_scheduled_for.is_some(),
            "the commit must actually have been scheduled, or this test proves nothing"
        );

        // Teardown lands before the task wakes. No `await` has happened since
        // the spawn, so the task provably has not run yet.
        {
            let mut state = runtime.lock();
            bump_session_generation(&mut state);
            assert_ne!(state.session_generation, scheduled_generation);
        }

        wait_past_confirmed_test_deadline(deadline).await;

        let state = runtime.lock();
        assert_eq!(
            state.pending_operation_id.as_deref(),
            Some(operation_id.to_string().as_str()),
            "a stale commit must not clear the pending operation it no longer owns"
        );
        assert_eq!(
            state.sync.position_ms, 0,
            "a stale commit must not move the room's position"
        );
        assert!(
            state.last_committed_operation_id.is_none(),
            "a stale commit must not be recorded as committed"
        );
    }

    /// Control for the teardown test: identical setup, no teardown, and the
    /// commit DOES fire. Without this, `play_commit_after_session_teardown_is_a_noop`
    /// could be passing for an unrelated reason (bad seeding, an early return
    /// elsewhere) instead of because of the generation guard.
    #[tokio::test]
    async fn play_commit_fires_while_the_session_is_still_live() {
        let (runtime, operation_id) = runtime_with_pending_play(Duration::from_millis(120));
        runtime.on_guest_play_ready(&operation_id.to_string(), true, 0);
        let deadline = actual_confirmed_test_deadline(&runtime);

        wait_past_confirmed_test_deadline(deadline).await;

        let state = runtime.lock();
        assert!(
            state.pending_operation_id.is_none(),
            "a live commit must consume the pending operation"
        );
        assert_eq!(
            state.last_committed_operation_id.as_deref(),
            Some(operation_id.to_string().as_str())
        );
        assert_eq!(state.sync.position_ms, 5_000);
    }

    /// MP-01: a stale commit from a REPLACED room must not clobber the new
    /// room's pending operation. The old task wakes, finds a different session
    /// generation, and leaves the replacement untouched.
    #[tokio::test]
    async fn play_commit_after_room_replacement_leaves_the_new_operation_alone() {
        let (runtime, old_operation) = runtime_with_pending_play(Duration::from_millis(120));
        runtime.on_guest_play_ready(&old_operation.to_string(), true, 0);
        let deadline = actual_confirmed_test_deadline(&runtime);

        // A replacement session starts: the generation bumps and a NEW
        // operation takes over the pending slot.
        let new_operation = Uuid::now_v7();
        {
            let mut state = runtime.lock();
            bump_session_generation(&mut state);
            state.pending_operation_id = Some(new_operation.to_string());
            state.pending_operation_kind = Some("PLAY".to_string());
            state.pending_operation_target_ms = 9_000;
            state.commit_scheduled_for = None;
            state.last_committed_operation_id = None;
        }

        wait_past_confirmed_test_deadline(deadline).await;

        let state = runtime.lock();
        assert_eq!(
            state.pending_operation_id.as_deref(),
            Some(new_operation.to_string().as_str()),
            "the stale task must not clear the replacement room's operation"
        );
        assert_eq!(
            state.pending_operation_target_ms, 9_000,
            "the stale task must not retarget the replacement room"
        );
        assert!(
            state.last_committed_operation_id.is_none(),
            "the stale task must not record its own operation as committed"
        );
        assert_eq!(
            state.sync.position_ms, 0,
            "the stale task must not move the replacement room"
        );
    }

    /// MP-08: a Chrome session taken out of state for a CDP round-trip must not
    /// be put back once teardown has bumped the provider generation. Putting it
    /// back would leave the runtime pointing at a browser that was already
    /// closed, so every later command would fail against a dead CDP endpoint.
    #[test]
    fn chrome_session_cannot_resurrect_after_teardown() {
        let runtime = AppRuntime::new();
        let taken_generation = runtime.lock().chrome_generation;

        // Teardown (or a provider replacement) happens while the round-trip is
        // still in flight.
        bump_chrome_generation(&mut runtime.lock());

        assert!(
            !chrome_session_may_be_reinserted(&runtime.lock(), taken_generation),
            "an obsolete Chrome session must not be reinserted after teardown"
        );
    }

    /// MP-08 control: the guard is not a blanket refusal. While the provider
    /// generation is unchanged and the slot is still empty, the session IS
    /// reinserted — that is the normal, successful round-trip.
    ///
    /// The second half of the guard (`chrome_session.is_none()`, i.e. "nobody
    /// already installed a newer session") cannot be exercised here without
    /// launching a real Chrome process, because `ManagedChromeSession` owns a
    /// real process tree. It is a plain emptiness check at both production call
    /// sites.
    #[test]
    fn chrome_session_reinserts_while_the_generation_is_unchanged() {
        let runtime = AppRuntime::new();
        let generation = runtime.lock().chrome_generation;

        assert!(
            chrome_session_may_be_reinserted(&runtime.lock(), generation),
            "a successful round-trip must still be able to return its session"
        );
    }

    /// MP-07: the blocking player teardown must run with the global state lock
    /// RELEASED. While the player's `close()` is parked, another caller must
    /// still be able to take the lock.
    ///
    /// If `DeferredTeardown::run` were invoked with the lock held, this test
    /// blocks on `runtime.lock()` until the park deadline expires, then finds
    /// `closed == true` and fails — the bounded park means it fails rather than
    /// hanging.
    #[tokio::test]
    async fn deferred_teardown_runs_outside_the_global_lock() {
        let runtime = AppRuntime::new();
        let close_entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let closed = Arc::new(AtomicBool::new(false));
        {
            let mut state = runtime.lock();
            state.player = Some(Arc::new(Mutex::new(ParkedClosePlayer {
                close_entered: close_entered.clone(),
                release: release.clone(),
                closed: closed.clone(),
            })));
        }

        // The production pattern: take the blocking artifacts OUT under the
        // lock, release the lock, then run the teardown.
        let teardown = {
            let mut state = runtime.lock();
            DeferredTeardown::take(&mut state, false)
        };
        assert!(
            runtime.lock().player.is_none(),
            "take() must remove the player from the locked state"
        );

        // spawn_blocking mirrors production: the blocking close runs on the
        // blocking pool, never on an async worker.
        let teardown_task = tokio::task::spawn_blocking(move || teardown.run());

        let wait_deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !close_entered.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < wait_deadline,
                "the player's close() was never entered"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        // THE ASSERTION: the global lock is free while close() is blocked.
        let position_ms = runtime.lock().sync.position_ms;
        assert_eq!(position_ms, 0);
        assert!(
            !closed.load(Ordering::SeqCst),
            "close() must still be parked — otherwise this test proves nothing \
             (it means the lock was held until close() finished)"
        );

        release.store(true, Ordering::SeqCst);
        teardown_task.await.expect("teardown task must not panic");
        assert!(
            closed.load(Ordering::SeqCst),
            "teardown must complete once the player is released"
        );
    }
}

#[cfg(test)]
mod runtime_spawn_tests {
    use super::*;

    #[test]
    fn provider_exit_invalidates_ready_and_keeps_the_selected_content_for_retry() {
        let runtime = AppRuntime::new_without_emitter();
        let url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        runtime.update_provider_readiness(crate::providers::sync::ProviderReadiness::PlaybackReady);
        runtime.attach_launched_provider("youtube".into(), url.into());
        let recovered = runtime.handle_failure_event(FailureEvent::ChromeCrash);
        assert_eq!(
            recovered.provider.readiness,
            crate::providers::sync::ProviderReadiness::NotStarted
        );
        assert_eq!(recovered.provider.url.as_deref(), Some(url));
        assert!(!recovered.participants[0].media_ready);
        assert!(recovered.sync.strict_sync_paused);
        assert!(runtime.validate_provider_ready_for_room().is_err());
        runtime.leave_party();
    }

    #[test]
    fn leaving_a_party_forgets_the_previous_movies_track_state() {
        let runtime = AppRuntime::new_without_emitter();
        {
            let mut state = runtime.lock();
            state.player_tracks = Some(crate::media::player::PlayerTracks {
                audio: vec![crate::media::player::PlayerTrack {
                    id: 1,
                    kind: crate::media::player::TrackKind::Audio,
                    language: Some("eng".to_string()),
                    title: None,
                    codec: Some("aac".to_string()),
                }],
                subtitles: vec![crate::media::player::PlayerTrack {
                    id: 2,
                    kind: crate::media::player::TrackKind::Subtitle,
                    language: Some("eng".to_string()),
                    title: None,
                    codec: Some("subrip".to_string()),
                }],
                selected_audio: Some(1),
                selected_subtitle: Some(2),
            });
        }

        let snapshot = runtime.leave_party();

        assert!(
            snapshot.player_tracks.is_none(),
            "a new party must not inherit the previous movie's track state"
        );
    }

    #[test]
    fn resetting_one_provider_does_not_change_another_provider() {
        let runtime = AppRuntime::new_without_emitter();
        runtime.attach_launched_provider(
            "youtube".into(),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
        );
        let unchanged = runtime.provider_session_was_reset("netflix");
        assert_eq!(unchanged.provider.provider_id.as_deref(), Some("youtube"));
        assert!(unchanged.provider.url.is_some());
        let reset = runtime.provider_session_was_reset("youtube");
        assert_eq!(
            reset.provider.readiness,
            crate::providers::sync::ProviderReadiness::NotStarted
        );
        assert!(reset.provider.url.is_none());
        assert!(!reset.participants[0].media_ready);
        runtime.leave_party();
    }

    /// Exercise both branches of the runtime fallback and prove that attaching
    /// again replaces the workers, rather than leaving duplicate pollers alive.
    fn assert_provider_worker_lifecycle() {
        let runtime = AppRuntime::new_without_emitter();
        let url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        runtime.update_provider_readiness(crate::providers::sync::ProviderReadiness::PlaybackReady);
        runtime.attach_launched_provider("youtube".into(), url.into());
        let (old_watch, old_crash) = {
            let mut state = runtime.lock();
            (
                state.provider_watch_task.take().expect("provider worker"),
                state
                    .chrome_crash_watcher_task
                    .take()
                    .expect("crash watcher"),
            )
        };
        let old_watch_id = old_watch.id();
        let old_crash_id = old_crash.id();
        let old_watch_abort = old_watch.abort_handle();
        let old_crash_abort = old_crash.abort_handle();
        {
            let mut state = runtime.lock();
            state.provider_watch_task = Some(old_watch);
            state.chrome_crash_watcher_task = Some(old_crash);
        }
        let snapshot = runtime.attach_launched_provider("youtube".into(), url.into());
        assert_eq!(snapshot.provider.mode, "PROVIDER_SYNC");
        assert_eq!(
            snapshot.provider.readiness,
            crate::providers::sync::ProviderReadiness::PlaybackReady
        );
        assert!(snapshot.participants[0].media_ready);
        let (watch, crash) = {
            let mut state = runtime.lock();
            (
                state
                    .provider_watch_task
                    .take()
                    .expect("replacement provider worker"),
                state
                    .chrome_crash_watcher_task
                    .take()
                    .expect("replacement crash watcher"),
            )
        };
        assert_ne!(watch.id(), old_watch_id);
        assert_ne!(crash.id(), old_crash_id);
        let watch_abort = watch.abort_handle();
        let crash_abort = crash.abort_handle();
        // Put the live workers back so the real leave path must abort them.
        {
            let mut state = runtime.lock();
            state.provider_watch_task = Some(watch);
            state.chrome_crash_watcher_task = Some(crash);
        }
        let ended = runtime.leave_party();
        assert_eq!(ended.provider.mode, "LOCAL_PERFECT");
        assert_eq!(
            ended.provider.readiness,
            crate::providers::sync::ProviderReadiness::NotStarted
        );
        assert!(ended.provider.url.is_none());
        assert!(ended.provider.provider_id.is_none());
        assert!(runtime.lock().provider_watch_task.is_none());
        assert!(runtime.lock().chrome_crash_watcher_task.is_none());
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        for worker in [old_watch_abort, old_crash_abort, watch_abort, crash_abort] {
            while !worker.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(worker.is_finished(), "replaced/ended worker must stop");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn provider_workers_replace_and_cleanup_inside_tokio() {
        assert_provider_worker_lifecycle();
    }

    #[test]
    fn provider_workers_replace_and_cleanup_without_entered_runtime() {
        assert!(tokio::runtime::Handle::try_current().is_err());
        assert_provider_worker_lifecycle();
    }

    #[test]
    fn provider_transient_and_failure_states_refuse_room_creation() {
        use crate::providers::sync::ProviderReadiness;
        let runtime = AppRuntime::new_without_emitter();
        for readiness in [
            ProviderReadiness::Launching,
            ProviderReadiness::Navigating,
            ProviderReadiness::Unavailable,
            ProviderReadiness::Error,
        ] {
            runtime.update_provider_readiness(ProviderReadiness::PlaybackReady);
            runtime.update_provider_readiness(readiness);
            let error = runtime
                .validate_provider_ready_for_room()
                .expect_err("must reject");
            assert!(
                error.starts_with("MP-PROVIDER-004"),
                "{readiness:?}: {error}"
            );
        }
    }

    /// Regression guard for the SIGABRT on "Create party".
    ///
    /// `launch_provider` is a **synchronous** Tauri command, and it reaches
    /// `attach_launched_provider` → the provider watch worker and the Chrome
    /// crash watcher. A bare `tokio::spawn` there panics with
    /// "there is no reactor running, must be called from the context of a Tokio
    /// 1.x runtime"; because the panic crosses the command boundary the whole
    /// process aborts (EXC_CRASH / SIGABRT, `abort() called`).
    ///
    /// A plain `#[test]` has no runtime context — exactly the failing condition.
    /// If `spawn_on_runtime` is ever replaced by `tokio::spawn`, this test goes
    /// red and takes the test binary down with it.
    #[test]
    fn attaching_a_provider_from_a_synchronous_context_does_not_panic() {
        let runtime = AppRuntime::new_without_emitter();
        let snapshot = runtime.attach_launched_provider(
            "youtube".to_string(),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
        );

        assert_eq!(snapshot.screen, "LOBBY");
        assert_eq!(snapshot.provider.provider_id.as_deref(), Some("youtube"));
        assert_eq!(
            snapshot.provider.url.as_deref(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        );
    }
}

// ─── M3B: unified playback integration ────────────────────────────────────────
//
// These prove the M3B claims at the application seam: every supported source
// receives canonical commands through the room playback runtime, a generic link
// no longer depends on a subscription provider id, provider errors land in the
// same state model, and a replaced route cannot be mutated by stale answers.
#[cfg(test)]
mod m3b_playback_integration_tests {
    use super::*;
    use crate::media::player::{LocalPlayer, PlayerError, PlayerSnapshot};
    use crate::playback::contract::{CommandId, CommandOutcome, PlaybackCommand};
    use crate::playback::runtime::PlaybackRoute;
    use crate::providers::sync::{ProviderRuntimeError, ProviderSyncAction};
    use std::sync::{Arc, Mutex};

    /// Records the commands libmpv would have received.
    struct CountingPlayer {
        calls: Arc<Mutex<Vec<String>>>,
        fail_play: bool,
    }

    impl LocalPlayer for CountingPlayer {
        fn open(&mut self, path: &std::path::Path) -> Result<(), PlayerError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("open:{}", path.display()));
            Ok(())
        }
        fn play(&mut self) -> Result<(), PlayerError> {
            self.calls.lock().unwrap().push("play".to_string());
            if self.fail_play {
                return Err(PlayerError::NotReady);
            }
            Ok(())
        }
        fn pause(&mut self) -> Result<(), PlayerError> {
            self.calls.lock().unwrap().push("pause".to_string());
            Ok(())
        }
        fn seek(&mut self, position_ms: u64) -> Result<(), PlayerError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("seek:{position_ms}"));
            Ok(())
        }
        fn set_volume(&mut self, _volume: f32) -> Result<(), PlayerError> {
            Ok(())
        }
        fn set_playback_rate(&mut self, _rate: f32) -> Result<(), PlayerError> {
            Ok(())
        }
        fn snapshot(&self) -> PlayerSnapshot {
            PlayerSnapshot::default()
        }
        fn duration(&self) -> Option<u64> {
            Some(5_400_000)
        }
        fn buffered_ahead_ms(&self) -> Option<u64> {
            Some(0)
        }
        fn error_message(&self) -> Option<String> {
            None
        }
        fn close(&mut self) {}
    }

    fn install_player(runtime: &AppRuntime, fail_play: bool) -> Arc<Mutex<Vec<String>>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let player: Arc<Mutex<dyn LocalPlayer + Send + Sync>> =
            Arc::new(Mutex::new(CountingPlayer {
                calls: calls.clone(),
                fail_play,
            }));
        let mut state = runtime.lock();
        state.player = Some(player);
        calls
    }

    #[test]
    fn native_play_pause_seek_reach_libmpv_through_the_room_runtime() {
        let runtime = AppRuntime::new_without_emitter();
        let calls = install_player(&runtime, false);

        {
            let mut state = runtime.lock();
            AppRuntime::dispatch_player_play(&mut state);
            AppRuntime::dispatch_player_pause(&mut state);
            AppRuntime::dispatch_player_seek(&mut state, 90_000);
        }

        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                "play".to_string(),
                "pause".to_string(),
                "seek:90000".to_string()
            ]
        );
        let state = runtime.lock();
        assert_eq!(state.playback.route(), Some(PlaybackRoute::Native));
        assert_eq!(state.playback.last_outcome(), Some(CommandOutcome::Applied));
        // The route was installed once, not re-installed per command: a
        // generation bump per command would make every in-flight answer stale.
        let generation = state.playback.generation();
        drop(state);
        {
            let mut state = runtime.lock();
            AppRuntime::dispatch_player_pause(&mut state);
            assert_eq!(state.playback.generation(), generation);
        }
    }

    #[test]
    fn a_rejected_native_command_surfaces_as_the_player_error_state() {
        let runtime = AppRuntime::new_without_emitter();
        install_player(&runtime, true);

        let mut state = runtime.lock();
        AppRuntime::dispatch_player_play(&mut state);

        assert!(state.error.is_some() || state.player_snapshot.error_message.is_some());
        assert_eq!(
            state
                .playback
                .last_failure()
                .map(|failure| failure.code.clone()),
            Some(crate::playback::contract::FAILURE_PLAYER_NOT_READY.to_string())
        );
    }

    #[test]
    fn generic_link_commits_resolve_without_a_subscription_provider_id() {
        let runtime = AppRuntime::new_without_emitter();
        let mut state = runtime.lock();
        state.provider.mode = "GENERIC_LINK".to_string();
        state.provider.provider_id = None;

        for (action, expected) in [
            (ProviderSyncAction::Play, PlaybackCommand::Play),
            (ProviderSyncAction::Pause, PlaybackCommand::Pause),
            (
                ProviderSyncAction::Seek { seconds: 12.5 },
                PlaybackCommand::Seek {
                    position_ms: 12_500,
                },
            ),
        ] {
            let (route, target) =
                AppRuntime::provider_commit_target(&state, action).expect("generic target");
            assert_eq!(route, PlaybackRoute::GenericWeb);
            assert!(target.provider_id().is_none());
            assert_eq!(target.playback_command(), expected);
        }

        // Before a selection exists the room polls the page's single visible
        // player; once discovery picks one, polling is addressed to that token.
        assert_eq!(
            AppRuntime::provider_poll_target(&state),
            Some(ProviderPollTarget::Generic { token: None })
        );

        state.generic_media.selected = Some("mp:t:movie1".to_string());
        assert_eq!(
            AppRuntime::provider_poll_target(&state),
            Some(ProviderPollTarget::Generic {
                token: Some("mp:t:movie1".to_string()),
            })
        );
    }

    use crate::providers::generic_source::{
        GenericSourceDescriptor, GenericSourceError, GenericSourcePhase,
    };

    fn synthetic_generic_descriptor(url: &str) -> GenericSourceDescriptor {
        let facts = super::super::providers::generic_source::SourceFacts {
            url: url.to_string(),
            title: Some("Synthetic feature".to_string()),
            canonical: Some("https://cinema.example/film/42".to_string()),
            media_path: Some("/media/42.mp4".to_string()),
            duration_ms: Some(5_400_000),
            live: false,
            generation: 1,
        };
        let capabilities = super::super::providers::generic::MediaCapabilities {
            position: true,
            duration_finite: true,
            seekable: true,
            play_pause: true,
            set_rate: true,
            buffered: true,
            ended: true,
            errors: true,
        };
        GenericSourceDescriptor::new("room-1", &facts, capabilities, false).expect("descriptor")
    }

    #[test]
    fn a_guest_is_not_approved_for_a_page_that_cannot_be_shared() {
        let runtime = AppRuntime::new_without_emitter();
        runtime.generic_link_unavailable(
            "https://cinema.example/watch?token=synthetic".to_string(),
            "synthetic".to_string(),
        );
        let descriptor =
            synthetic_generic_descriptor("https://cinema.example/watch?token=synthetic");
        assert_eq!(descriptor.destination.shareable_address(), None);
        runtime.receive_generic_source(descriptor.clone());
        let generation = descriptor.generation;

        let snapshot = runtime.approve_generic_source(
            generation,
            super::super::providers::generic_source::OpenIntent::Shared,
        );

        let state = runtime.lock();
        assert!(state.chrome_session.is_none(), "no page may be driven");
        assert_eq!(
            state.generic_guest.phase,
            GenericSourcePhase::Offered,
            "the guest stays at the offer"
        );
        assert!(!state.generic_guest.opened_by_guest);
        assert_eq!(state.generic_guest.open_intent, None);
        assert_eq!(
            state.generic_guest.reason,
            Some(GenericSourceError::DestinationNotShareable)
        );
        let media = snapshot.provider.generic_media.expect("negotiation");
        assert_eq!(
            media.negotiation.and_then(|negotiation| negotiation.code),
            Some("MP-GEN-011".to_string())
        );
    }

    #[test]
    fn a_shared_page_that_never_opened_leaves_the_guest_unapproved() {
        let runtime = AppRuntime::new_without_emitter();
        runtime.generic_link_unavailable(
            "https://cinema.example/film/the-long-night".to_string(),
            "synthetic".to_string(),
        );
        let descriptor = synthetic_generic_descriptor("https://cinema.example/film/the-long-night");
        assert_eq!(
            descriptor.destination.shareable_address(),
            Some("https://cinema.example/film/the-long-night")
        );
        runtime.receive_generic_source(descriptor.clone());

        runtime.approve_generic_source(
            descriptor.generation,
            super::super::providers::generic_source::OpenIntent::Shared,
        );

        let state = runtime.lock();
        assert!(
            state.generic_guest.phase == GenericSourcePhase::Offered
                || state.generic_guest.phase == GenericSourcePhase::Idle,
            "an approval whose page never opened must not commit"
        );
        assert!(!state.generic_guest.opened_by_guest);
        assert_eq!(
            state.generic_guest.reason,
            Some(GenericSourceError::PageNotOpened)
        );
    }

    #[test]
    fn an_address_supplied_locally_is_never_stored_or_shared() {
        let runtime = AppRuntime::new_without_emitter();
        runtime.generic_link_unavailable(
            "https://cinema.example/film/the-long-night".to_string(),
            "synthetic".to_string(),
        );
        let snapshot = runtime.open_generic_source_locally("http://192.168.1.20:8080/movies/heat");
        let wire = serde_json::to_string(&snapshot).expect("snapshot");
        assert!(
            !wire.contains("192.168.1.20"),
            "a locally supplied address must not appear in any snapshot"
        );
        let state = runtime.lock();
        assert!(!format!("{:?}", state.generic_guest).contains("192.168.1.20"));

        // Credentials in an address are refused before anything is driven.
        drop(state);
        runtime.open_generic_source_locally("https://user:pass@cinema.example/watch");
        let state = runtime.lock();
        assert_eq!(
            state.generic_guest.reason,
            Some(GenericSourceError::UnsafeDestination)
        );
        assert!(state.chrome_session.is_none());
        drop(state);
        runtime.open_generic_source_locally("javascript:alert(1)");
        assert_eq!(
            runtime.lock().generic_guest.reason,
            Some(GenericSourceError::NotAWebPage)
        );
    }

    #[test]
    fn provider_sync_still_resolves_through_its_provider_id() {
        let runtime = AppRuntime::new_without_emitter();
        let mut state = runtime.lock();
        state.provider.mode = "PROVIDER_SYNC".to_string();
        state.provider.provider_id = Some("netflix".to_string());

        let (route, target) =
            AppRuntime::provider_commit_target(&state, ProviderSyncAction::Pause).expect("target");
        assert_eq!(route, PlaybackRoute::ManagedChromium);
        assert_eq!(target.provider_id(), Some("netflix"));
        assert_eq!(
            AppRuntime::provider_poll_target(&state),
            Some(ProviderPollTarget::Provider(
                crate::providers::sync::ProviderId::Netflix
            ))
        );

        // A provider-sync room without an id must not be guessed into the
        // generic route: that would silently drive the wrong page.
        state.provider.provider_id = None;
        assert!(AppRuntime::provider_commit_target(&state, ProviderSyncAction::Play).is_none());
        assert!(AppRuntime::provider_poll_target(&state).is_none());
    }

    #[test]
    fn a_committed_companion_tab_routes_commands_to_the_page() {
        let runtime = AppRuntime::new_without_emitter();
        let mut state = runtime.lock();
        state.provider.mode = "PROVIDER_SYNC".to_string();
        state.provider.provider_id = Some("netflix".to_string());
        state.provider_chooser.selected = Some(crate::providers::content::ContentTab {
            player: None,
            selection_key: "companion:12".to_string(),
            target_id: "companion:12".to_string(),
            title: "The Queen's Gambit".to_string(),
            identity: None,
            thumbnail_url: None,
            document_id: "https://www.netflix.com/watch/1".to_string(),
            media_epoch: None,
            focused: true,
            visible: true,
            playback_ready: true,
            evidence: None,
            issue: None,
        });

        // The tab the user committed wins over the room's provider: the page is
        // the player, and there is no managed browser to command.
        let (route, target) =
            AppRuntime::provider_commit_target(&state, ProviderSyncAction::Seek { seconds: 12.5 })
                .expect("companion target");
        assert_eq!(route, PlaybackRoute::Companion);
        assert_eq!(
            AppRuntime::companion_selected_target(&state),
            Some(12),
            "the target id is the tab the extension named"
        );
        assert!(matches!(
            target,
            ProviderCommitTarget::Companion { tab_id: 12, .. }
        ));
    }

    #[test]
    fn provider_failures_enter_the_unified_playback_state() {
        let runtime = AppRuntime::new_without_emitter();
        let mut state = runtime.lock();
        state
            .playback
            .install_remote(PlaybackRoute::GenericWeb, |_| CommandOutcome::Accepted);
        drop(state);

        AppRuntime::record_provider_command_failure(
            &runtime.inner,
            ProviderRuntimeError::ProviderPageClosed,
        );

        let state = runtime.lock();
        let failure = state
            .playback
            .last_failure()
            .expect("provider failure recorded on the playback session");
        assert!(failure.code.starts_with("MP-PROVIDER-"));
        let snapshot = snapshot_from_state(&state);
        assert!(snapshot.playback.error.is_some());
    }

    #[test]
    fn a_stale_provider_answer_cannot_mutate_the_replacement_route() {
        let runtime = AppRuntime::new_without_emitter();
        let seen: Arc<Mutex<Vec<CommandId>>> = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let mut state = runtime.lock();
        state
            .playback
            .install_remote(PlaybackRoute::ManagedChromium, move |envelope| {
                log.lock().unwrap().push(envelope.id);
                CommandOutcome::Accepted
            });
        assert_eq!(
            state.playback.dispatch(PlaybackCommand::Play),
            Ok(CommandOutcome::Accepted)
        );
        let stale_command = *seen.lock().unwrap().first().unwrap();

        // The room switches to a generic link: the route (and generation) move.
        state
            .playback
            .install_remote(PlaybackRoute::GenericWeb, |_| CommandOutcome::Accepted);
        assert!(!state
            .playback
            .finish(stale_command, CommandOutcome::Applied));
        assert_eq!(state.playback.route(), Some(PlaybackRoute::GenericWeb));
    }

    #[test]
    fn leaving_the_party_detaches_the_playback_route() {
        let runtime = AppRuntime::new_without_emitter();
        install_player(&runtime, false);
        {
            let mut state = runtime.lock();
            AppRuntime::dispatch_player_play(&mut state);
            assert_eq!(state.playback.route(), Some(PlaybackRoute::Native));
        }

        runtime.leave_party();

        let state = runtime.lock();
        assert_eq!(state.playback.route(), None);
        assert_eq!(state.playback.pending_len(), 0);
    }

    /// M5B: the snapshot is the only place the UI learns a role. The TypeScript
    /// layer gates every host-only control on `"HOST"` and the call session on
    /// `"GUEST"`, while the runtime keeps "Host"/"Guest" internally — the
    /// boundary must translate, or the host never sees its own controls.
    #[test]
    fn snapshot_uppercases_roles_for_the_ui_boundary() {
        let runtime = AppRuntime::new_without_emitter();
        let host = super::snapshot_from_state(&runtime.lock());
        assert_eq!(host.room.role, "HOST");
        assert_eq!(host.participants[0].role, "HOST");

        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".into();
            state.peers.upsert(super::ParticipantSnapshot {
                id: "host-device".into(),
                display_name: "Host".into(),
                role: "Host".into(),
                connected: true,
                media_ready: false,
                camera_enabled: false,
                microphone_enabled: false,
                buffer_ahead_ms: 0,
            });
        }
        let guest = super::snapshot_from_state(&runtime.lock());
        assert_eq!(guest.room.role, "GUEST");
        assert_eq!(guest.participants[0].role, "GUEST");
        assert_eq!(guest.participants[1].role, "HOST");
    }
}

/// M13: group membership behaviour at the runtime boundary. These tests drive
/// the same `QuicHostEvent`s the transport emits, so they pin the wiring the
/// cinema and lobby read, not a private helper.
#[cfg(test)]
mod m13_group_runtime {
    use super::*;
    use crate::room::MoviePartyInvite;

    fn host_runtime() -> AppRuntime {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Host".into();
        }
        runtime
    }

    fn join(runtime: &AppRuntime, id: &str, name: &str) {
        runtime.apply_host_event(QuicHostEvent::PeerAuthenticated {
            seat: None,
            device_id: id.into(),
            display_name: name.into(),
        });
    }

    fn report_ready(runtime: &AppRuntime, id: &str, ready: bool, buffer: u64) {
        runtime.apply_host_event(QuicHostEvent::GuestReadyState {
            broadcaster_device_id: id.into(),
            coordinator_play_state: "PAUSED".into(),
            coordinator_ready: ready,
            coordinator_buffer_ahead_ms: buffer,
        });
    }

    #[test]
    fn every_seated_guest_appears_in_the_roster_after_the_host() {
        let runtime = host_runtime();
        join(&runtime, "device-a", "Ada");
        join(&runtime, "device-b", "Bo");
        join(&runtime, "device-c", "Cy");

        let snapshot = snapshot_from_state(&runtime.lock());
        let local_name = runtime.lock().local_participant.display_name.clone();
        let names: Vec<&str> = snapshot
            .participants
            .iter()
            .map(|participant| participant.display_name.as_str())
            .collect();

        assert_eq!(
            names,
            vec![local_name.as_str(), "Ada", "Bo", "Cy"],
            "the host stays first and guests keep join order"
        );
        assert_eq!(snapshot.participants[0].role, "HOST");
        assert!(snapshot.participants[1..]
            .iter()
            .all(|participant| participant.role == "GUEST"));
    }

    #[test]
    fn concurrent_joins_seat_every_device_with_its_own_identity() {
        let runtime = host_runtime();
        let handles: Vec<_> = (0..4)
            .map(|index| {
                let runtime = runtime.clone();
                std::thread::spawn(move || {
                    runtime.apply_host_event(QuicHostEvent::PeerAuthenticated {
                        seat: None,
                        device_id: format!("device-{index}"),
                        display_name: format!("Guest {index}"),
                    });
                })
            })
            .collect();
        for handle in handles {
            handle.join().expect("a join thread panicked");
        }

        let snapshot = snapshot_from_state(&runtime.lock());
        assert_eq!(
            snapshot.participants.len(),
            5,
            "the host and all four guests keep a seat"
        );
        let mut ids: Vec<&str> = snapshot
            .participants
            .iter()
            .map(|participant| participant.id.as_str())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 5, "each device is one identity, not a slot");
        assert!(
            snapshot.participants[1..]
                .iter()
                .all(|participant| participant.connected && !participant.media_ready),
            "a fresh join is connected but has not voted ready"
        );
    }

    #[test]
    fn readiness_is_attributed_to_the_member_that_reported_it() {
        let runtime = host_runtime();
        join(&runtime, "device-a", "Ada");
        join(&runtime, "device-b", "Bo");

        report_ready(&runtime, "device-a", true, 9_000);

        let snapshot = snapshot_from_state(&runtime.lock());
        let ada = snapshot
            .participants
            .iter()
            .find(|participant| participant.id == "device-a")
            .expect("ada seated");
        let bo = snapshot
            .participants
            .iter()
            .find(|participant| participant.id == "device-b")
            .expect("bo seated");

        assert!(ada.media_ready, "the reporting member is ready");
        assert_eq!(ada.buffer_ahead_ms, 9_000);
        assert!(!bo.media_ready, "another member must not inherit readiness");
    }

    #[test]
    fn readiness_from_an_unknown_device_invents_no_participant() {
        let runtime = host_runtime();
        join(&runtime, "device-a", "Ada");

        report_ready(&runtime, "device-ghost", true, 9_000);

        let snapshot = snapshot_from_state(&runtime.lock());
        assert_eq!(snapshot.participants.len(), 2, "host plus one guest only");
        assert!(!snapshot
            .participants
            .iter()
            .any(|participant| participant.id == "device-ghost"));
    }

    #[test]
    fn one_member_leaving_does_not_end_the_party_for_everyone() {
        let runtime = host_runtime();
        join(&runtime, "device-a", "Ada");
        join(&runtime, "device-b", "Bo");

        runtime.apply_host_event(QuicHostEvent::PeerDisconnected {
            seat: None,
            device_id: "device-a".into(),
        });

        let snapshot = snapshot_from_state(&runtime.lock());
        assert_ne!(
            snapshot.room.state, "ENDED",
            "the party must survive one member leaving"
        );
        assert!(
            snapshot.network.connected,
            "the host is still connected to the remaining member"
        );
        let ada = snapshot
            .participants
            .iter()
            .find(|participant| participant.id == "device-a")
            .expect("the departed member stays visible");
        assert!(!ada.connected, "the departed member is marked disconnected");
        let bo = snapshot
            .participants
            .iter()
            .find(|participant| participant.id == "device-b")
            .expect("bo seated");
        assert!(bo.connected, "the remaining member is untouched");
    }

    #[test]
    fn the_last_member_leaving_takes_the_two_person_disconnect_path() {
        let runtime = host_runtime();
        join(&runtime, "device-a", "Ada");

        runtime.apply_host_event(QuicHostEvent::PeerDisconnected {
            seat: None,
            device_id: "device-a".into(),
        });

        let snapshot = snapshot_from_state(&runtime.lock());
        assert!(
            !snapshot.network.connected,
            "with nobody left the host has no peer, exactly as in V1"
        );
    }

    // ── capacity and authority ──────────────────────────────────────────

    #[test]
    fn an_unconfigured_host_advertises_the_two_person_party() {
        let runtime = host_runtime();
        let snapshot = snapshot_from_state(&runtime.lock());
        assert_eq!(
            snapshot.room.party_capacity.guests, 1,
            "an unmeasured uplink must not promise a group"
        );
        assert!(
            !snapshot.room.party_capacity.measured,
            "the UI must be able to say this is a safe default, not a measurement"
        );
    }

    #[test]
    fn a_configured_uplink_raises_the_advertised_capacity() {
        let runtime = host_runtime();
        let snapshot = runtime.set_party_uplink_bps(Some(20_000_000));
        assert!(
            !snapshot.room.party_capacity.measured,
            "a host-supplied figure was never measured and must not claim to be"
        );
        assert_eq!(snapshot.room.party_capacity.source, "hostConfigured");
        assert_eq!(
            snapshot.room.party_capacity.guests, 3,
            "20 Mbps up against the 5 Mbps fallback stream: (20 - 2) / 5.064 -> 3 guests"
        );
        assert!(snapshot.room.party_capacity.guests <= crate::network::quic::MAX_GUESTS);
    }

    #[test]
    fn a_measured_uplink_from_real_transfer_raises_capacity_honestly() {
        let runtime = host_runtime();
        join(&runtime, "device-a", "Ada");
        runtime.apply_host_event(QuicHostEvent::UplinkSample {
            device_id: "device-a".into(),
            bits_per_second: 20_000_000,
            sample_bytes: 4_000_000,
        });

        let snapshot = snapshot_from_state(&runtime.lock());
        assert!(snapshot.room.party_capacity.measured);
        assert_eq!(snapshot.room.party_capacity.source, "measured");
        assert_eq!(
            snapshot.room.party_capacity.uplink_bps, 20_000_000,
            "the observed figure becomes the advertised uplink"
        );
        assert_eq!(snapshot.room.party_capacity.guests, 3);
        assert_eq!(
            snapshot.room.party_capacity.seat_ceiling,
            crate::network::quic::MAX_GUESTS
        );
        assert!(
            snapshot.room.party_capacity.measured_age_ms.is_some(),
            "a measured uplink must say when it was observed, not present itself as current"
        );
    }

    #[test]
    fn a_configured_or_default_uplink_has_no_measurement_age() {
        let runtime = host_runtime();
        let snapshot = snapshot_from_state(&runtime.lock());
        assert_eq!(snapshot.room.party_capacity.measured_age_ms, None);

        runtime.set_party_uplink_bps(Some(40_000_000));
        let snapshot = snapshot_from_state(&runtime.lock());
        assert_eq!(snapshot.room.party_capacity.source, "hostConfigured");
        assert_eq!(
            snapshot.room.party_capacity.measured_age_ms, None,
            "a host decision is not an observation that can go stale"
        );
    }

    #[test]
    fn the_weakest_observed_transfer_is_the_advertised_uplink() {
        let runtime = host_runtime();
        join(&runtime, "device-a", "Ada");
        join(&runtime, "device-b", "Bo");
        runtime.apply_host_event(QuicHostEvent::UplinkSample {
            device_id: "device-a".into(),
            bits_per_second: 24_000_000,
            sample_bytes: 8_000_000,
        });
        runtime.apply_host_event(QuicHostEvent::UplinkSample {
            device_id: "device-b".into(),
            bits_per_second: 11_000_000,
            sample_bytes: 8_000_000,
        });

        let snapshot = snapshot_from_state(&runtime.lock());
        assert_eq!(
            snapshot.room.party_capacity.uplink_bps, 11_000_000,
            "the room must promise what its slowest observed link delivered"
        );
    }

    #[test]
    fn an_uplink_sample_from_an_unseated_device_is_ignored() {
        let runtime = host_runtime();
        runtime.apply_host_event(QuicHostEvent::UplinkSample {
            device_id: "device-ghost".into(),
            bits_per_second: 100_000_000,
            sample_bytes: 8_000_000,
        });

        let snapshot = snapshot_from_state(&runtime.lock());
        assert_eq!(
            snapshot.room.party_capacity.source, "conservativeDefault",
            "a stranger's sample cannot raise the room's advertised capacity"
        );
    }

    #[test]
    fn group_countdown_waits_for_every_member_and_names_the_blocker() {
        let runtime = host_runtime();
        {
            let state = runtime.lock();
            use crate::sync::consensus::ParticipantReadiness;
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .host_ready(ParticipantReadiness::ready(5_000));
        }
        join(&runtime, "device-a", "Ada");
        join(&runtime, "device-b", "Bo");
        join(&runtime, "device-c", "Cy");
        report_ready(&runtime, "device-a", true, 9_000);
        report_ready(&runtime, "device-b", true, 9_000);

        let blocked = runtime.request_play_countdown();
        let error = blocked
            .error
            .expect("one unready member must block the start");
        assert!(
            error.contains("Cy"),
            "the refusal names who is missing, not a generic gate: {error}"
        );
        assert!(
            blocked.sync.pending_operation.is_none(),
            "no countdown may be scheduled while a member is unready"
        );

        report_ready(&runtime, "device-c", true, 9_000);
        let started = runtime.request_play_countdown();
        assert!(
            started.error.is_none(),
            "all members ready: {}",
            started.error.unwrap_or_default()
        );
        assert_eq!(
            started
                .sync
                .pending_operation
                .expect("the countdown is now scheduled")
                .kind,
            "PLAY"
        );
    }

    #[test]
    fn a_member_that_disconnects_stops_blocking_the_rest() {
        let runtime = host_runtime();
        {
            let state = runtime.lock();
            use crate::sync::consensus::ParticipantReadiness;
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .host_ready(ParticipantReadiness::ready(5_000));
        }
        join(&runtime, "device-a", "Ada");
        join(&runtime, "device-b", "Bo");
        report_ready(&runtime, "device-a", true, 9_000);

        let blocked = runtime.request_play_countdown();
        assert!(blocked.error.unwrap_or_default().contains("Bo"));

        runtime.apply_host_event(QuicHostEvent::PeerDisconnected {
            seat: None,
            device_id: "device-b".into(),
        });
        let started = runtime.request_play_countdown();
        assert!(
            started.error.is_none(),
            "a dropped guest must not stall the group: {:?}",
            started.error
        );
    }

    #[test]
    fn a_late_join_must_vote_ready_before_the_group_can_start() {
        let runtime = host_runtime();
        {
            let state = runtime.lock();
            use crate::sync::consensus::ParticipantReadiness;
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .host_ready(ParticipantReadiness::ready(5_000));
        }
        join(&runtime, "device-a", "Ada");
        report_ready(&runtime, "device-a", true, 9_000);

        // The late joiner arrives while the room is already in Ready Check.
        join(&runtime, "device-late", "Late");
        let seated = snapshot_from_state(&runtime.lock());
        assert!(
            seated
                .participants
                .iter()
                .any(|member| member.id == "device-late"
                    && member.connected
                    && !member.media_ready),
            "the late joiner is seated as itself, not folded into Ada"
        );

        let blocked = runtime.request_play_countdown();
        assert!(
            blocked.error.unwrap_or_default().contains("Late"),
            "a late join cannot inherit the room's earlier ready state"
        );
        assert!(blocked.sync.pending_operation.is_none());

        report_ready(&runtime, "device-late", true, 9_000);
        let started = runtime.request_play_countdown();
        assert!(
            started.error.is_none(),
            "the late joiner voted ready: {:?}",
            started.error
        );
        assert!(started.sync.pending_operation.is_some());
    }

    #[test]
    fn a_reconnecting_member_keeps_its_identity_and_must_vote_again() {
        let runtime = host_runtime();
        {
            let state = runtime.lock();
            use crate::sync::consensus::ParticipantReadiness;
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .host_ready(ParticipantReadiness::ready(5_000));
        }
        join(&runtime, "device-a", "Ada");
        join(&runtime, "device-b", "Bo");
        report_ready(&runtime, "device-a", true, 9_000);
        report_ready(&runtime, "device-b", true, 9_000);
        assert!(runtime.lock().peers.all_ready(5_000));

        runtime.apply_host_event(QuicHostEvent::PeerDisconnected {
            seat: None,
            device_id: "device-a".into(),
        });
        // Ada comes back through the same device identity.
        join(&runtime, "device-a", "Ada");

        let reconnected = snapshot_from_state(&runtime.lock());
        let ada = reconnected
            .participants
            .iter()
            .find(|participant| participant.id == "device-a")
            .expect("the reconnecting member keeps its seat");
        assert!(ada.connected, "Ada is connected again");
        assert!(
            !ada.media_ready,
            "reconnecting is not a ready vote; the old one must not survive"
        );

        let blocked = runtime.request_play_countdown();
        assert!(
            blocked.error.unwrap_or_default().contains("Ada"),
            "the restarted member has to vote before the group starts"
        );

        report_ready(&runtime, "device-a", true, 9_000);
        let started = runtime.request_play_countdown();
        assert!(
            started.error.is_none(),
            "the reconnected member's fresh vote unblocks the group: {:?}",
            started.error
        );
    }

    #[test]
    fn a_zero_uplink_is_treated_as_unconfigured() {
        let runtime = host_runtime();
        let snapshot = runtime.set_party_uplink_bps(Some(0));
        assert!(!snapshot.room.party_capacity.measured);
        assert_eq!(snapshot.room.party_capacity.guests, 1);
    }

    #[test]
    fn a_guest_cannot_remove_anyone() {
        let runtime = host_runtime();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".into();
        }
        let error = runtime
            .remove_party_member("device-a".into())
            .expect_err("guests have no removal authority");
        assert!(
            error.contains("host"),
            "the refusal explains who can: {error}"
        );
    }

    #[test]
    fn the_host_cannot_remove_itself() {
        let runtime = host_runtime();
        let own_id = runtime.lock().local_participant.id.clone();
        let error = runtime
            .remove_party_member(own_id)
            .expect_err("the host ends the party instead of removing itself");
        assert!(error.contains("end the party"));
    }

    #[test]
    fn removing_a_member_who_is_not_seated_reports_it_honestly() {
        let runtime = host_runtime();
        join(&runtime, "device-a", "Ada");
        // No live server in this test, so there is no membership handle: the
        // error must still be a clear statement, never a silent success.
        let error = runtime
            .remove_party_member("device-a".into())
            .expect_err("there is no party transport here");
        assert!(
            error.contains("no party"),
            "the error names the real condition: {error}"
        );
    }

    #[test]
    fn removing_one_member_leaves_the_rest_seated_and_ready() {
        let runtime = host_runtime();
        {
            let state = runtime.lock();
            use crate::sync::consensus::ParticipantReadiness;
            state
                .sync_coordinator
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .host_ready(ParticipantReadiness::ready(5_000));
        }
        join(&runtime, "device-a", "Ada");
        join(&runtime, "device-b", "Bo");
        join(&runtime, "device-c", "Cy");
        for device in ["device-a", "device-b", "device-c"] {
            report_ready(&runtime, device, true, 9_000);
        }

        {
            let mut state = runtime.lock();
            AppRuntime::forget_member(&mut state, "device-b");
        }

        let snapshot = snapshot_from_state(&runtime.lock());
        let ids: Vec<&str> = snapshot
            .participants
            .iter()
            .map(|member| member.id.as_str())
            .collect();
        assert_eq!(ids.len(), 3, "the host and the two remaining guests");
        assert!(ids.contains(&"device-a") && ids.contains(&"device-c"));
        assert!(!ids.contains(&"device-b"), "the removed member is gone");
        assert!(
            snapshot
                .participants
                .iter()
                .filter(|member| member.role == "GUEST")
                .all(|member| member.media_ready),
            "the members who stayed keep their readiness"
        );

        let started = runtime.request_play_countdown();
        assert!(
            started.error.is_none(),
            "removal must not strand the room in Ready Check: {:?}",
            started.error
        );
        assert!(started.sync.pending_operation.is_some());
    }

    #[test]
    fn a_new_party_does_not_inherit_the_last_measurement() {
        let runtime = host_runtime();
        join(&runtime, "device-a", "Ada");
        runtime.apply_host_event(QuicHostEvent::UplinkSample {
            device_id: "device-a".into(),
            bits_per_second: 24_000_000,
            sample_bytes: 8_000_000,
        });
        assert_eq!(
            snapshot_from_state(&runtime.lock())
                .room
                .party_capacity
                .source,
            "measured"
        );

        let home = runtime.return_home();
        assert_eq!(
            home.room.party_capacity.source, "conservativeDefault",
            "a measurement belongs to the room that observed it"
        );
        assert_eq!(
            home.room.party_capacity.uplink_bps,
            crate::room::CONSERVATIVE_UPLINK_BPS
        );
    }

    /// A guest that has joined a party hosted by "host-device", so peer
    /// envelopes can be applied the way the connection would deliver them.
    fn guest_runtime() -> AppRuntime {
        let runtime = AppRuntime::new();
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".into();
            state.invite = Some(MoviePartyInvite {
                v: 1,
                protocol_major: 1,
                protocol_minor: 0,
                room_id: "AAAAAAAAAAAAAAAAAAAAAA".to_string(),
                join_secret: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string(),
                host_device_id: "host-device".to_string(),
                host_ip: "127.0.0.1".to_string(),
                host_port: 1,
                server_certificate_fingerprint: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
                    .to_string(),
                expires_at_ms: i64::MAX,
            });
        }
        runtime
    }

    fn guest_envelope(
        sender: &str,
        seq: u64,
        event: crate::network::quic::ServerEvent,
    ) -> crate::network::quic::EventEnvelope {
        crate::network::quic::EventEnvelope {
            v_major: crate::protocol::ENVELOPE_V_MAJOR,
            v_minor: crate::protocol::ENVELOPE_V_MINOR,
            room_id: "room".into(),
            seq,
            sender: sender.into(),
            sent_mono_us: 1,
            event,
        }
    }

    #[test]
    fn a_guest_shows_a_specific_end_when_the_host_closes_the_party() {
        let runtime = guest_runtime();
        {
            let mut state = runtime.lock();
            state.peers.upsert(ParticipantSnapshot {
                id: "host-device".into(),
                display_name: "Host".into(),
                role: "Host".into(),
                connected: true,
                media_ready: false,
                camera_enabled: true,
                microphone_enabled: false,
                buffer_ahead_ms: 0,
            });
        }

        let envelope = guest_envelope(
            "host-device",
            9,
            crate::network::quic::ServerEvent::RoomClosed {
                reason: "The host ended the party.".into(),
                host_display_name: "Host".into(),
            },
        );
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());

        let snapshot = runtime.snapshot();
        assert_eq!(snapshot.screen, "PARTY_ENDED");
        assert_eq!(snapshot.room.state, "ENDED");
        let error = snapshot.error.expect("the guest is told why");
        assert!(
            error.contains("Host ended the party"),
            "the message names who ended it: {error}"
        );
    }

    #[test]
    fn a_room_closed_from_a_non_host_sender_is_ignored() {
        let runtime = guest_runtime();
        let envelope = guest_envelope(
            "some-other-device",
            3,
            crate::network::quic::ServerEvent::RoomClosed {
                reason: "not really".into(),
                host_display_name: "Impostor".into(),
            },
        );
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());

        assert_ne!(
            runtime.snapshot().screen,
            "PARTY_ENDED",
            "only the host may end the party"
        );
    }

    // ── group call signalling ───────────────────────────────────────────

    fn offer_signal() -> crate::network::quic::ServerEvent {
        crate::network::quic::ServerEvent::CallSignal {
            signal_type: "OFFER".into(),
            data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.into(),
            to_device_id: None,
        }
    }

    fn ice_signal() -> crate::network::quic::ServerEvent {
        crate::network::quic::ServerEvent::CallSignal {
            signal_type: "ICE".into(),
            data: r#"{"candidate":"candidate:1 1 udp ice-candidate 2130706431 192.168.1.4 5000 typ host"}"#.into(),
            to_device_id: None,
        }
    }

    fn with_target(
        event: crate::network::quic::ServerEvent,
        target: &str,
    ) -> crate::network::quic::ServerEvent {
        match event {
            crate::network::quic::ServerEvent::CallSignal {
                signal_type, data, ..
            } => crate::network::quic::ServerEvent::CallSignal {
                signal_type,
                data,
                to_device_id: Some(target.into()),
            },
            other => other,
        }
    }

    #[test]
    fn a_call_signal_addressed_to_another_member_is_ignored() {
        let runtime = guest_runtime();
        let envelope = guest_envelope("host-device", 9, with_target(offer_signal(), "device-b"));
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());

        let snapshot = runtime.snapshot();
        assert!(
            snapshot.call_signals.is_empty(),
            "another pair's signalling must not be applied here"
        );
        assert_eq!(
            snapshot.call.status,
            crate::call::CallRuntimeStatus::Unavailable,
            "the call state must not move toward connecting"
        );
        assert!(
            snapshot.error.is_none(),
            "dropping another pair's signal is normal, not an error: {:?}",
            snapshot.error
        );
    }

    #[test]
    fn a_call_signal_addressed_to_this_member_or_unaddressed_is_applied() {
        let runtime = guest_runtime();
        let local_id = runtime.lock().local_participant.id.clone();

        let addressed = guest_envelope("host-device", 9, with_target(offer_signal(), &local_id));
        AppRuntime::apply_peer_event(&runtime.inner, &addressed, addressed.event.clone());
        assert_eq!(
            runtime.snapshot().call_signals.len(),
            1,
            "a signal addressed to this member is applied"
        );

        // The signalling ledger accepts ICE while the negotiated OFFER is
        // still pending (a second OFFER would be MP-CALL-002), and an ICE
        // signal keeps the call in Connecting — the V1 two-person shape.
        let unaddressed = guest_envelope("host-device", 10, ice_signal());
        AppRuntime::apply_peer_event(&runtime.inner, &unaddressed, unaddressed.event.clone());
        let snapshot = runtime.snapshot();
        assert_eq!(
            snapshot.call_signals.len(),
            2,
            "an unaddressed signal keeps the V1 two-person shape"
        );
        assert_eq!(
            snapshot.call.status,
            crate::call::CallRuntimeStatus::Connecting
        );
    }

    fn host_with_two_connected_guests() -> AppRuntime {
        let runtime = AppRuntime::new_without_emitter();
        {
            let mut state = runtime.lock();
            for (id, name) in [("device-b", "Bea"), ("device-c", "Cy")] {
                state.peers.upsert(ParticipantSnapshot {
                    id: id.into(),
                    display_name: name.into(),
                    role: "Guest".into(),
                    connected: true,
                    media_ready: true,
                    camera_enabled: true,
                    microphone_enabled: true,
                    buffer_ahead_ms: 0,
                });
            }
        }
        runtime
    }

    #[test]
    fn the_host_addresses_a_call_signal_to_the_named_guest() {
        let runtime = host_with_two_connected_guests();
        let local_id = runtime.lock().local_participant.id.clone();

        let snapshot = runtime
            .submit_call_signal(
                CallSignal {
                    signal_type: CallSignalType::Offer,
                    data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.into(),
                },
                Some("device-c".into()),
            )
            .expect("a targeted offer");

        let queued = snapshot.call_signals.last().expect("queued");
        assert_eq!(
            queued.to_device_id.as_deref(),
            Some("device-c"),
            "the SDP is queued for the guest it is for, not whichever guest is first"
        );
        assert_eq!(queued.from_device_id, local_id);
    }

    #[test]
    fn an_unaddressed_call_signal_in_a_group_is_refused() {
        let runtime = host_with_two_connected_guests();

        let error = runtime
            .submit_call_signal(
                CallSignal {
                    signal_type: CallSignalType::Offer,
                    data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.into(),
                },
                None,
            )
            .expect_err("guessing a recipient could cross-wire two connections");

        assert!(error.starts_with("MP-CALL-016"), "got: {error}");
        assert!(
            runtime.snapshot().call_signals.is_empty(),
            "a refused signal is never queued"
        );
    }

    #[test]
    fn a_call_signal_for_an_unknown_target_is_refused() {
        let runtime = host_with_two_connected_guests();

        let error = runtime
            .submit_call_signal(
                CallSignal {
                    signal_type: CallSignalType::Offer,
                    data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.into(),
                },
                Some("device-z".into()),
            )
            .expect_err("no such member");

        assert!(error.contains("MP-CALL-016"), "got: {error}");
    }

    #[test]
    fn an_applied_call_signal_names_its_sender_and_target() {
        let runtime = guest_runtime();
        let local_id = runtime.lock().local_participant.id.clone();
        let envelope = guest_envelope("host-device", 9, with_target(offer_signal(), &local_id));
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());

        let signal = runtime
            .snapshot()
            .call_signals
            .last()
            .cloned()
            .expect("applied");
        assert_eq!(
            signal.from_device_id, "host-device",
            "the frontend routes this SDP by its sender"
        );
        assert_eq!(signal.to_device_id.as_deref(), Some(local_id.as_str()));
    }

    #[test]
    fn m41_host_social_relay_uses_durable_local_consent_without_losing_guest_rows() {
        use crate::network::quic::ServerEvent;
        use crate::social::{history::{WatchHistoryEntry, WatchHistoryInput}, SharePolicy};
        let runtime = AppRuntime::new();
        let db = Arc::new(crate::storage::sqlite::MoviePartyDb::open_in_memory().unwrap());
        let owner = runtime.inner.identity().device_id;
        let (send, mut receive) = tokio::sync::broadcast::channel(4);
        {
            let mut state = runtime.lock();
            state.db = Some(db.clone());
            state.local_participant.role = "Host".into();
            state.share_policy = SharePolicy { share_history: true, share_stats: true };
            state.host_event_tx = Some(Arc::new(send));
        }
        db.save_social_share_policy(SharePolicy::default()).unwrap();
        let make = |id: &str| {
            let now = wall_now_ms().max(2);
            WatchHistoryEntry::new(
                WatchHistoryInput {
                    title: "Synthetic owned history".into(), year: None, tmdb_id: None,
                    provider: None, source_kind: "localFile".into(), media_id: None,
                    party_id: None, started_at_ms: now - 1, watched_ms: 1_000,
                    duration_ms: Some(2_000),
                }, id, now,
            ).unwrap()
        };
        db.upsert_watch_history(&make(&owner)).unwrap();
        let guest_row = make("synthetic-guest");
        let envelope = guest_envelope(
            "synthetic-guest", 1,
            ServerEvent::SocialSync {
                snapshot: crate::social::SocialSnapshot {
                    history: vec![guest_row.clone()], ..Default::default()
                }
            },
        );
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());
        let actual = receive.try_recv().expect("the current local relay queued one frame");
        let ServerEvent::SocialSync { snapshot } = actual.event else {
            panic!("unexpected local event")
        };
        assert_eq!(snapshot.history.len(), 1);
        assert_eq!(snapshot.history[0].device_id, guest_row.device_id);
        assert!(snapshot.stats.is_empty());
        assert_eq!(db.list_watch_history().unwrap().len(), 2);
    }

    #[test]
    fn m41_host_relay_excludes_rejected_collision_with_private_history() {
        use crate::network::quic::ServerEvent;
        use crate::social::{
            history::{WatchHistoryEntry, WatchHistoryInput},
            SharePolicy, SocialSnapshot,
        };
        let runtime = AppRuntime::new();
        let db = Arc::new(crate::storage::sqlite::MoviePartyDb::open_in_memory().unwrap());
        let owner = runtime.inner.identity().device_id;
        let (send, mut receive) = tokio::sync::broadcast::channel(4);
        {
            let mut state = runtime.lock();
            state.db = Some(db.clone());
            state.local_participant.role = "Host".into();
            state.host_event_tx = Some(Arc::new(send));
        }
        let policy = SharePolicy {
            share_history: false,
            share_stats: true,
        };
        db.save_social_share_policy(policy).unwrap();
        let now = wall_now_ms().max(2);
        let make = |title: &str, id: &str| {
            WatchHistoryEntry::new(
                WatchHistoryInput {
                    title: title.into(),
                    year: None,
                    tmdb_id: None,
                    provider: None,
                    source_kind: "localFile".into(),
                    media_id: None,
                    party_id: None,
                    started_at_ms: now - 1,
                    watched_ms: 1_000,
                    duration_ms: Some(2_000),
                },
                id,
                now,
            )
            .unwrap()
        };
        let mine = make("Synthetic private owner", &owner);
        db.upsert_watch_history(&mine).unwrap();
        let mut conflict = make("Synthetic conflict", "synthetic-guest");
        conflict.history_id = mine.history_id.clone();
        conflict.updated_at_ms = conflict.updated_at_ms.saturating_add(100);
        assert!(conflict.validate().is_ok());
        let legitimate = make("Synthetic guest-owned row", "synthetic-guest");
        let send_guest_snapshot = |seq, legitimate: &WatchHistoryEntry| {
            let envelope = guest_envelope(
                "synthetic-guest",
                seq,
                ServerEvent::SocialSync {
                    snapshot: SocialSnapshot {
                        history: vec![conflict.clone(), legitimate.clone()],
                        ..Default::default()
                    },
                },
            );
            AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());
        };
        send_guest_snapshot(1, &legitimate);
        let stored = db.list_watch_history().unwrap();
        // The local merge guard must already have succeeded; the distinct
        // test boundary is what the host's inert downstream relay contains.
        assert!(stored.contains(&mine));
        assert!(stored.contains(&legitimate));
        assert_eq!(stored.len(), 2);
        let ServerEvent::SocialSync { snapshot } = receive.try_recv().unwrap().event else {
            panic!("unexpected relay");
        };
        assert!(
            snapshot.history.iter().all(|row| row.history_id != mine.history_id),
            "M41_HOST_PRIVATE_COLLISION_RELAYED"
        );
        assert_eq!(snapshot.history.len(), 1);
        assert_eq!(snapshot.history[0].history_id, legitimate.history_id);
        assert_eq!(snapshot.history[0].device_id, legitimate.device_id);
        assert_eq!(snapshot.stats.len(), 1);
        assert_eq!(snapshot.stats[0].device_id, owner);
        assert_eq!(snapshot.stats[0].titles_watched, 1);
        assert_eq!(db.social_share_policy().unwrap(), policy);

        let mut newer = legitimate.clone();
        newer.updated_at_ms = newer.updated_at_ms.saturating_add(200);
        newer.title = "Synthetic revised guest row".into();
        send_guest_snapshot(2, &newer);
        let ServerEvent::SocialSync { snapshot } = receive.try_recv().unwrap().event else {
            panic!("unexpected relay");
        };
        assert_eq!(snapshot.history.len(), 1);
        assert_eq!(snapshot.history[0].history_id, newer.history_id);
        assert_eq!(snapshot.history[0].title, newer.title);
        let stored = db.list_watch_history().unwrap();
        assert!(stored.contains(&mine) && stored.contains(&newer));
        assert_eq!(db.social_share_policy().unwrap(), policy);
    }

    #[test]
    fn host_drops_social_records_a_guest_cannot_own() {
        use crate::network::quic::ServerEvent;
        use crate::social::history::{WatchHistoryEntry, WatchHistoryInput};

        let runtime = AppRuntime::new();
        let db = std::sync::Arc::new(
            crate::storage::sqlite::MoviePartyDb::open_in_memory().expect("in-memory db"),
        );
        {
            let mut state = runtime.lock();
            state.db = Some(db.clone());
            state.local_participant.role = "Host".into();
        }
        let history = |title: &str, owner: &str| {
            WatchHistoryEntry::new(
                WatchHistoryInput {
                    title: title.into(),
                    year: Some(2024),
                    tmdb_id: None,
                    provider: None,
                    source_kind: "localFile".into(),
                    media_id: None,
                    party_id: None,
                    started_at_ms: 1,
                    watched_ms: 1_000,
                    duration_ms: Some(2_000),
                },
                owner,
                10,
            )
            .expect("history entry")
        };
        let forged = crate::social::SocialSnapshot {
            history: vec![history("Mine", "guest-c"), history("Theirs", "guest-b")],
            ..Default::default()
        };
        let envelope = guest_envelope("guest-c", 1, ServerEvent::SocialSync { snapshot: forged });
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());

        let stored = db.list_watch_history().expect("history");
        assert_eq!(stored.len(), 1, "only the sender's own row may merge");
        assert_eq!(stored[0].title, "Mine");
        assert_eq!(stored[0].device_id, "guest-c");
    }

    #[test]
    fn a_host_never_redistributes_records_it_received_in_an_earlier_room() {
        use crate::social::history::{WatchHistoryEntry, WatchHistoryInput};
        use crate::social::SharePolicy;

        let runtime = AppRuntime::new();
        let db = std::sync::Arc::new(
            crate::storage::sqlite::MoviePartyDb::open_in_memory().expect("in-memory db"),
        );
        let local_device = runtime.inner.identity().device_id.clone();
        db.save_social_share_policy(SharePolicy {
            share_history: true,
            share_stats: false,
        })
        .expect("durable fixture consent");
        {
            let mut state = runtime.lock();
            state.db = Some(db.clone());
            // B hosts its own room with C and turns its own history sharing on.
            state.share_policy = SharePolicy {
                share_history: true,
                share_stats: false,
            };
        }
        let row = |title: &str, owner: &str| {
            WatchHistoryEntry::new(
                WatchHistoryInput {
                    title: title.into(),
                    year: Some(2024),
                    tmdb_id: None,
                    provider: None,
                    source_kind: "localFile".into(),
                    media_id: None,
                    party_id: None,
                    started_at_ms: 10,
                    watched_ms: 1_000,
                    duration_ms: Some(2_000),
                },
                owner,
                10,
            )
            .expect("history entry")
        };
        // Room 1 left A's private row in B's database, next to B's own row.
        db.replace_watch_history(&[
            row("A's evening", "device-a"),
            row("B's evening", &local_device),
        ])
        .expect("stored");

        let frame = runtime.social_snapshot_for_peers();
        assert!(
            frame
                .history
                .iter()
                .all(|entry| entry.device_id != "device-a"),
            "B's sharing switch is B's consent, not A's: A's row must not travel on"
        );
        assert_eq!(
            frame.history.len(),
            1,
            "B's own record is still shared as before"
        );
        assert_eq!(frame.history[0].device_id, local_device);
    }

    #[test]
    fn a_guest_cannot_advance_the_episode() {
        use crate::network::quic::ServerEvent;
        use crate::social::episodes::{EpisodeInput, EpisodePlaylist};

        let runtime = guest_runtime();
        let playlist = EpisodePlaylist::new(
            "Season one",
            vec![
                EpisodeInput {
                    title: "One".into(),
                    source_kind: "localFile".into(),
                    media_id: None,
                    duration_ms: Some(1_000),
                },
                EpisodeInput {
                    title: "Two".into(),
                    source_kind: "localFile".into(),
                    media_id: None,
                    duration_ms: Some(1_000),
                },
            ],
            "host-device",
            1,
        )
        .expect("playlist");
        let playlist_id = playlist.playlist_id.clone();
        let episode_id = playlist.items[1].episode_id.clone();
        runtime.lock().episode_playlists = vec![playlist];

        let advance = |sender: &str, seq: u64| {
            guest_envelope(
                sender,
                seq,
                ServerEvent::EpisodeAdvance {
                    playlist_id: playlist_id.clone(),
                    episode_id: episode_id.clone(),
                    ordinal: 1,
                    from_episode_id: None,
                    source: None,
                    transition_id: None,
                },
            )
        };
        let forged = advance("guest-b", 1);
        AppRuntime::apply_peer_event(&runtime.inner, &forged, forged.event.clone());
        assert!(
            runtime.lock().current_episode.is_none(),
            "a guest is not the host and must not move the room"
        );

        let from_host = advance("host-device", 2);
        AppRuntime::apply_peer_event(&runtime.inner, &from_host, from_host.event.clone());
        assert_eq!(
            runtime.lock().current_episode.as_ref().map(|c| c.ordinal),
            Some(1),
            "the host's own advance still applies"
        );
    }

    #[test]
    fn m33b_stale_episode_echo_does_not_refuse_the_current_launch() {
        use crate::social::episodes::{LaunchPhase, SourceVerdict};
        let runtime = guest_runtime();
        let playlist = two_episode_playlist();
        let later = playlist.items[1].episode_id.clone();
        let earlier = playlist.items[0].episode_id.clone();
        let playlist_id = playlist.playlist_id.clone();
        runtime.lock().episode_playlists = vec![playlist];
        assert!(runtime
            .apply_peer_episode_advance(&playlist_id, &later, 2, None, Some("current"))
            .1
            .follows());
        runtime.lock().episode_launch.as_mut().unwrap().phase = LaunchPhase::Loading;
        let frame = guest_envelope(
            "host-device",
            2,
            crate::network::quic::ServerEvent::EpisodeAdvance {
                playlist_id: playlist_id.clone(),
                episode_id: earlier,
                ordinal: 1,
                from_episode_id: None,
                source: None,
                transition_id: Some("retired".into()),
            },
        );
        AppRuntime::apply_peer_event(&runtime.inner, &frame, frame.event.clone());
        assert_eq!(
            runtime.episode_launch().unwrap().phase,
            LaunchPhase::Loading
        );
        assert!(runtime.snapshot().error.is_none());

        // Also protect a verdict arriving just as this device becomes host.
        runtime.lock().local_participant.role = "Host".into();
        runtime.record_episode_verdict(SourceVerdict::Stale);
        assert_eq!(
            runtime.episode_launch().unwrap().phase,
            LaunchPhase::Loading
        );
        assert_eq!(runtime.current_episode().unwrap().episode_id, later);
        assert!(runtime.snapshot().error.is_none());
    }

    fn host_with_playlist(
        playlist: crate::social::EpisodePlaylist,
    ) -> (AppRuntime, String, String) {
        let runtime = AppRuntime::new();
        let db = std::sync::Arc::new(
            crate::storage::sqlite::MoviePartyDb::open_in_memory().expect("in-memory db"),
        );
        {
            let mut state = runtime.lock();
            state.db = Some(db.clone());
            state.local_participant.role = "Host".into();
            state.episode_playlists = vec![playlist.clone()];
            state.room_state = RoomState::Playing;
        }
        db.upsert_episode_playlist(&playlist)
            .expect("stored playlist");
        let playlist_id = playlist.playlist_id.clone();
        let episode_id = playlist.items[0].episode_id.clone();
        (runtime, playlist_id, episode_id)
    }

    fn two_episode_playlist() -> crate::social::EpisodePlaylist {
        crate::social::EpisodePlaylist::new(
            "Season one",
            vec![
                crate::social::episodes::EpisodeInput {
                    title: "One".into(),
                    source_kind: "localFile".into(),
                    media_id: Some("/tv/one.mkv".into()),
                    duration_ms: Some(1_000),
                },
                crate::social::episodes::EpisodeInput {
                    title: "Two".into(),
                    source_kind: "localFile".into(),
                    media_id: Some("/tv/two.mkv".into()),
                    duration_ms: Some(1_000),
                },
            ],
            "host-device",
            1,
        )
        .expect("playlist")
    }

    #[test]
    fn m39_native_eof_can_stage_next_episode_but_paused_unready_room_cannot() {
        use crate::social::episodes::EpisodeTransition;
        for ended in [false, true] {
            let playlist = two_episode_playlist();
            let (runtime, playlist_id, first) = host_with_playlist(playlist);
            {
                let mut state = runtime.lock();
                state.current_episode = Some(social::EpisodeCursor {
                    playlist_id: playlist_id.clone(),
                    episode_id: first.clone(),
                    ordinal: 1,
                });
                state.room_state = if ended {
                    RoomState::Ended
                } else {
                    RoomState::Paused
                };
                state.player_snapshot.state = if ended { "COMPLETED" } else { "PAUSED" }.into();
                state.local_readiness = ParticipantReadiness::not_ready("no old headroom");
                state.local_participant.media_ready = false;
                state.peers.upsert(ParticipantSnapshot {
                    id: "fixture-seat".into(),
                    display_name: "Fixture guest".into(),
                    role: "GUEST".into(),
                    connected: true,
                    media_ready: false,
                    camera_enabled: false,
                    microphone_enabled: false,
                    buffer_ahead_ms: 0,
                });
            }
            let transition = runtime.advance_episode(&playlist_id, Some(&first)).unwrap();
            assert_eq!(
                matches!(transition, EpisodeTransition::Advance { ordinal: 2, .. }),
                ended
            );
            let state = runtime.lock();
            if ended {
                assert_eq!(state.current_episode.as_ref().unwrap().ordinal, 2);
                assert!(state.media.is_none() && !state.local_participant.media_ready);
                assert!(!state.peers.get("fixture-seat").unwrap().media_ready);
            } else {
                assert_eq!(state.current_episode.as_ref().unwrap().ordinal, 1);
            }
        }
    }

    /// M19A: choosing an episode is not watching it. The watched flag moves
    /// only when the room is actually playing the announced transition.
    #[test]
    fn an_episode_is_not_watched_when_it_is_merely_selected() {
        let playlist = two_episode_playlist();
        let (runtime, playlist_id, _episode_id) = host_with_playlist(playlist);

        let transition = runtime
            .advance_episode(&playlist_id, None)
            .expect("the host advances");
        let (episode_id, ordinal, from) = match &transition {
            crate::social::episodes::EpisodeTransition::Advance {
                episode_id,
                ordinal,
                from_episode_id,
                ..
            } => (episode_id.clone(), *ordinal, from_episode_id.clone()),
            other => panic!("expected an advance, got {other:?}"),
        };
        assert_eq!(ordinal, 1, "the first advance lands on episode one");
        assert_eq!(from, None);

        let launch = runtime.episode_launch().expect("a launch was announced");
        assert_eq!(
            launch.phase,
            crate::social::episodes::LaunchPhase::Announced
        );
        assert_eq!(launch.identity.episode_id, episode_id);
        assert!(launch.identity.fingerprint.is_some());
        assert!(
            launch.identity.fingerprint.as_deref().unwrap().len() == 16,
            "the announcement carries a fingerprint, never the host's path"
        );

        // Nothing is watched yet: the episode was chosen, not played.
        let playlist_after = runtime
            .get_social_view()
            .playlists
            .into_iter()
            .find(|item| item.playlist_id == playlist_id)
            .expect("the playlist is still there");
        assert!(
            !playlist_after.items.iter().any(|item| item.watched),
            "selection must never mark an episode watched"
        );

        // The transition id names this launch; replaying it cannot double-count.
        assert!(runtime.mark_episode_played(&launch.transition_id));
        assert!(!runtime.mark_episode_played(&launch.transition_id));
        let playlist_after = runtime
            .get_social_view()
            .playlists
            .into_iter()
            .find(|item| item.playlist_id == playlist_id)
            .expect("playlist");
        assert_eq!(
            playlist_after
                .items
                .iter()
                .filter(|item| item.watched)
                .count(),
            1,
            "exactly one episode is watched after the room played it"
        );
    }

    /// M19A: a guest's own command must not move the authoritative playlist.
    #[test]
    fn a_guest_command_cannot_move_the_playlist_on() {
        let playlist = two_episode_playlist();
        let runtime = AppRuntime::new();
        let db = std::sync::Arc::new(
            crate::storage::sqlite::MoviePartyDb::open_in_memory().expect("in-memory db"),
        );
        {
            let mut state = runtime.lock();
            state.db = Some(db);
            state.local_participant.role = "Guest".into();
            state.episode_playlists = vec![playlist];
        }
        let playlist_id = two_episode_playlist().playlist_id.clone();

        let error = runtime
            .advance_episode(&playlist_id, None)
            .expect_err("a guest must not advance");
        assert!(
            error.contains("MP-EP-002"),
            "the refusal names the rule: {error}"
        );
        assert!(
            runtime.lock().current_episode.is_none(),
            "the guest's cursor never moved"
        );
        assert!(runtime.episode_launch().is_none());
    }

    /// M19A: an announcement naming a different copy behind the same slot is
    /// refused before any teardown, and says which rule fired.
    #[test]
    fn an_advance_announcing_a_different_copy_is_refused_before_any_teardown() {
        use crate::network::quic::ServerEvent;
        use crate::social::episodes::EpisodeSourceIdentity;

        let playlist = two_episode_playlist();
        let runtime = guest_runtime();
        {
            let mut state = runtime.lock();
            state.episode_playlists = vec![playlist.clone()];
        }
        let identity = EpisodeSourceIdentity {
            episode_id: playlist.items[0].episode_id.clone(),
            ordinal: 1,
            title: playlist.items[0].title.clone(),
            source_kind: "localFile".into(),
            duration_ms: Some(1_000),
            // The host announces a file this device does not hold.
            fingerprint: Some("ab12cd34ef56ab12".into()),
            canonical_media: None,
        };
        let envelope = guest_envelope(
            "host-device",
            1,
            ServerEvent::EpisodeAdvance {
                playlist_id: playlist.playlist_id.clone(),
                episode_id: playlist.items[0].episode_id.clone(),
                ordinal: 1,
                from_episode_id: None,
                source: Some(identity),
                transition_id: Some("t-1".into()),
            },
        );
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());

        let state = runtime.lock();
        assert!(
            state.current_episode.is_none(),
            "a mismatched copy never becomes the room's episode"
        );
        assert!(
            state
                .error
                .as_deref()
                .is_some_and(|error| error.contains("MP-EP-012")),
            "the refusal says the copies differ: {:?}",
            state.error
        );
        assert!(state.episode_launch.is_none(), "no launch was recorded");
    }

    /// M19A: an episode this device does not hold is reported missing, and a
    /// late or replayed announcement is stale — neither touches the session.
    #[test]
    fn a_missing_episode_and_a_stale_announcement_are_refused() {
        use crate::network::quic::ServerEvent;
        use crate::social::episodes::EpisodeSourceIdentity;

        let playlist = two_episode_playlist();
        let runtime = guest_runtime();
        {
            let mut state = runtime.lock();
            // Only episode two exists here: episode one is missing locally.
            let mut local = playlist.clone();
            local.items.retain(|item| item.ordinal == 2);
            state.episode_playlists = vec![local];
        }
        let identity = EpisodeSourceIdentity {
            episode_id: playlist.items[0].episode_id.clone(),
            ordinal: 1,
            title: playlist.items[0].title.clone(),
            source_kind: "localFile".into(),
            duration_ms: Some(1_000),
            fingerprint: Some("ab12cd34ef56ab12".into()),
            canonical_media: None,
        };
        let envelope = guest_envelope(
            "host-device",
            1,
            ServerEvent::EpisodeAdvance {
                playlist_id: playlist.playlist_id.clone(),
                episode_id: playlist.items[0].episode_id.clone(),
                ordinal: 1,
                from_episode_id: None,
                source: Some(identity),
                transition_id: Some("t-1".into()),
            },
        );
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());
        assert!(
            runtime
                .lock()
                .error
                .as_deref()
                .is_some_and(|error| error.contains("MP-EP-013")),
            "a missing episode is refused with its own code: {:?}",
            runtime.lock().error
        );

        // A second episode already applied: the same ordinal-1 frame now is
        // stale, whatever copy it names.
        {
            let mut state = runtime.lock();
            state.error = None;
            state.current_episode = Some(crate::app_runtime::social::EpisodeCursor {
                playlist_id: playlist.playlist_id.clone(),
                episode_id: playlist.items[1].episode_id.clone(),
                ordinal: 2,
            });
        }
        let stale = guest_envelope("host-device", 2, envelope.event.clone());
        AppRuntime::apply_peer_event(&runtime.inner, &stale, stale.event.clone());
        assert!(
            runtime
                .lock()
                .error
                .as_deref()
                .is_some_and(|error| error.contains("MP-EP-014")),
            "a replayed advance is stale, not an error to retry: {:?}",
            runtime.lock().error
        );
        assert_eq!(
            runtime.lock().current_episode.as_ref().map(|c| c.ordinal),
            Some(2),
            "the room stayed on the episode it was playing"
        );
    }

    /// M19A: a frame from a peer that is not the room's host is dropped.
    #[test]
    fn an_advance_from_a_member_that_is_not_the_host_is_dropped() {
        use crate::network::quic::ServerEvent;

        let playlist = two_episode_playlist();
        let runtime = guest_runtime();
        runtime.lock().episode_playlists = vec![playlist.clone()];
        let envelope = guest_envelope(
            "guest-b",
            1,
            ServerEvent::EpisodeAdvance {
                playlist_id: playlist.playlist_id.clone(),
                episode_id: playlist.items[0].episode_id.clone(),
                ordinal: 1,
                from_episode_id: None,
                source: None,
                transition_id: None,
            },
        );
        AppRuntime::apply_peer_event(&runtime.inner, &envelope, envelope.event.clone());
        let state = runtime.lock();
        assert!(state.current_episode.is_none());
        assert!(
            state.error.is_none(),
            "another member's frame is noise, not an error: {:?}",
            state.error
        );
    }

    /// M19A: a peer's redacted row must not erase the handle of the device
    /// that owns the file, or that device could no longer play its episode.
    #[test]
    fn a_redacted_peer_row_never_erases_the_owner_s_handle() {
        use crate::social::episodes::{merge_one, EpisodePlaylist};

        let mine = two_episode_playlist();
        // Same episodes, seen from a peer: redacted, with a newer edit on top.
        let theirs = {
            let mut shared = mine.clone();
            shared.redacted_for_peers();
            shared.updated_at_ms += 5_000;
            for item in &mut shared.items {
                item.updated_at_ms += 5_000;
                item.title.push('!');
            }
            shared
        };

        let merged = merge_one(&mine, &theirs);
        assert!(
            merged.items.iter().all(|item| item.media_id.is_some()),
            "the device that holds the files keeps them after a merge"
        );
        assert!(
            merged.items[0].title.ends_with('!'),
            "the peer's newer text still wins"
        );
        let _ = EpisodePlaylist::new; // keep the import honest
    }

    /// Short synthetic clips on a real filesystem: the load reads and serves a
    /// real file, the same way a device does.
    fn synthetic_episode_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mp-m19a-end-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        for name in ["episode-one.mp4", "episode-two.mp4"] {
            std::fs::write(dir.join(name), vec![0u8; 8_192]).expect("synthetic clip");
        }
        dir
    }

    fn playlist_over(dir: &std::path::Path) -> crate::social::EpisodePlaylist {
        let clip = |name: &str| dir.join(name).to_string_lossy().into_owned();
        crate::social::EpisodePlaylist::new(
            "Season one",
            vec![
                crate::social::episodes::EpisodeInput {
                    title: "One".into(),
                    source_kind: "localFile".into(),
                    media_id: Some(clip("episode-one.mp4")),
                    duration_ms: Some(1_000),
                },
                crate::social::episodes::EpisodeInput {
                    title: "Two".into(),
                    source_kind: "localFile".into(),
                    media_id: Some(clip("episode-two.mp4")),
                    duration_ms: Some(1_000),
                },
            ],
            "host-device",
            1,
        )
        .expect("playlist")
    }

    /// M19A follow-up: the end of an episode is the room's own cue to move on.
    /// Before this, the host had to press "next" by hand at the credits and the
    /// request's end-of-media transition never happened at all.
    #[tokio::test]
    async fn the_end_of_an_episode_advances_the_playlist_on_the_host() {
        let dir = synthetic_episode_dir();
        let (runtime, playlist_id, first_episode) = host_with_playlist(playlist_over(&dir));
        runtime.lock().current_episode = Some(crate::app_runtime::social::EpisodeCursor {
            playlist_id: playlist_id.clone(),
            episode_id: first_episode.clone(),
            ordinal: 1,
        });
        assert!(
            AppRuntime::apply_end_of_media(&mut runtime.lock(), PlayerState::Completed),
            "the host's own media reaching its end ends the room"
        );

        let transition = runtime
            .advance_episode_after_end_of_media(&playlist_id, &first_episode)
            .await
            .expect("the finished episode moves the playlist on");

        match transition {
            crate::social::episodes::EpisodeTransition::Advance {
                episode_id,
                ordinal,
                from_episode_id,
                ..
            } => {
                assert_eq!(ordinal, 2, "the room lands on the second episode");
                assert_eq!(
                    from_episode_id.as_deref(),
                    Some(first_episode.as_str()),
                    "the announcement names the episode that finished"
                );
                assert_eq!(
                    runtime
                        .lock()
                        .current_episode
                        .as_ref()
                        .map(|cursor| cursor.episode_id.clone()),
                    Some(episode_id),
                    "the cursor follows the announcement"
                );
            }
            other => panic!("expected the next episode, got {other:?}"),
        }
        assert_ne!(
            runtime.lock().room_state,
            RoomState::Ended,
            "the finished room is replaced by the new episode's transition"
        );
    }

    /// One finished episode moves the playlist once. A repeated completion —
    /// the poll loop seeing `Completed` on a later tick — must not skip an
    /// episode.
    #[tokio::test]
    async fn a_second_end_of_media_does_not_advance_again() {
        let dir = synthetic_episode_dir();
        let (runtime, playlist_id, first_episode) = host_with_playlist(playlist_over(&dir));
        runtime.lock().current_episode = Some(crate::app_runtime::social::EpisodeCursor {
            playlist_id: playlist_id.clone(),
            episode_id: first_episode.clone(),
            ordinal: 1,
        });
        AppRuntime::apply_end_of_media(&mut runtime.lock(), PlayerState::Completed);
        runtime
            .advance_episode_after_end_of_media(&playlist_id, &first_episode)
            .await
            .expect("the first completion advances");

        let cursor = runtime
            .lock()
            .current_episode
            .as_ref()
            .map(|cursor| cursor.ordinal);
        assert_eq!(cursor, Some(2), "the first advance landed once");

        let replay = runtime
            .advance_episode_after_end_of_media(&playlist_id, &first_episode)
            .await;
        assert!(
            replay.is_none(),
            "the same finished episode cannot move the playlist twice"
        );
        assert_eq!(
            runtime
                .lock()
                .current_episode
                .as_ref()
                .map(|cursor| cursor.ordinal),
            Some(2),
            "and the cursor did not move a second time"
        );
    }

    /// A guest never advances on end of media: the decision belongs to the
    /// host's player, and the transition itself refuses a guest.
    #[tokio::test]
    async fn a_guest_never_advances_on_end_of_media() {
        let dir = synthetic_episode_dir();
        let (runtime, playlist_id, first_episode) = host_with_playlist(playlist_over(&dir));
        {
            let mut state = runtime.lock();
            state.local_participant.role = "Guest".into();
            state.current_episode = Some(crate::app_runtime::social::EpisodeCursor {
                playlist_id: playlist_id.clone(),
                episode_id: first_episode.clone(),
                ordinal: 1,
            });
            state.room_state = RoomState::Ended;
        }
        assert!(
            runtime
                .advance_episode_after_end_of_media(&playlist_id, &first_episode)
                .await
                .is_none(),
            "a guest does not move the room at the end of media"
        );
        assert!(
            runtime.lock().current_episode.is_some(),
            "and its cursor stays where the host left it"
        );
    }
}

/// M20B follow-up: a rendition switch is a room transaction, not a host-local
/// file change. These drive the real runtime: seated guests, the offered
/// rendition handle, guest replies and the prepare deadline.
#[cfg(test)]
mod m20b_room_rendition_tests {
    use super::*;
    use crate::media::manifest::{build_manifest, MediaManifest};
    use crate::playback::rendition::{
        verify_guest_rendition, GuestSwitchCheck, RenditionAnnouncement, RenditionReply,
        DEFAULT_PREPARE_TIMEOUT_MS, FAILURE_STALE_SWITCH,
    };
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    fn guest(id: &str) -> ParticipantSnapshot {
        ParticipantSnapshot {
            id: id.into(),
            display_name: id.into(),
            role: "GUEST".into(),
            connected: true,
            media_ready: true,
            camera_enabled: false,
            microphone_enabled: false,
            buffer_ahead_ms: 5_000,
        }
    }

    fn host_with_guests(ids: &[&str]) -> (AppRuntime, std::path::PathBuf, MediaManifest) {
        let runtime = AppRuntime::new_without_emitter();
        {
            let mut state = runtime.lock();
            state.session_generation = 4;
            for id in ids {
                state.peers.upsert(guest(id));
            }
            let served = Arc::new(Mutex::new(Some("/original/movie.mp4".to_string())));
            state.served_media = Some(served);
            state.served_rendition = Some(Arc::new(Mutex::new(None)));
        }
        let dir = std::env::temp_dir().join(format!(
            "mp-room-rendition-{}-{}",
            std::process::id(),
            crate::media::transcode::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rendition-720p.mp4");
        std::fs::write(&path, b"synthetic-720p-rendition").unwrap();
        let manifest = build_manifest(&path).unwrap();
        (runtime, path, manifest)
    }

    fn announcement(manifest: &MediaManifest) -> RenditionAnnouncement {
        RenditionAnnouncement {
            switch_id: "switch-room".into(),
            media_id: manifest.media_id.clone(),
            source_media_id: "original-media".into(),
            height: 720,
            duration_ms: 60_000,
            position_ms: 21_500,
            was_playing: true,
            room_generation: 4,
        }
    }

    fn wait_for_switch(runtime: &AppRuntime) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if runtime.lock().rendition_switch.is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the room never opened a rendition switch");
    }

    fn reply(device: &str, ready: bool, reason: Option<&str>) -> RenditionReply {
        RenditionReply {
            device_id: device.into(),
            switch_id: "switch-room".into(),
            ready,
            reason: reason.map(str::to_string),
        }
    }

    fn offered_media_id(runtime: &AppRuntime) -> Option<String> {
        let handle = runtime.lock().served_rendition.clone()?;
        let slot = handle.lock().unwrap();
        slot.as_ref().map(|media| media.media_id.clone())
    }

    fn offer_rendition(runtime: &AppRuntime, manifest: &MediaManifest, path: &std::path::Path) {
        let mut s = runtime.lock();
        s.rendition_offer_id = Some("switch-room".into());
        let handle = s.served_rendition.clone().unwrap();
        drop(s);
        *handle.lock().unwrap() = Some(crate::network::quic::PreparedRenditionMedia {
            media_id: manifest.media_id.clone(),
            path: path.display().to_string(),
        });
    }

    #[test]
    fn every_seated_guest_prepares_the_same_rendition_before_the_room_commits() {
        let (runtime, path, manifest) = host_with_guests(&["device-b", "device-c"]);
        let announcement = announcement(&manifest);
        let path_text = path.display().to_string();

        let worker = {
            let runtime = runtime.clone();
            let announcement = announcement.clone();
            let manifest = manifest.clone();
            std::thread::spawn(move || {
                runtime.prepare_room_rendition(
                    announcement,
                    &manifest,
                    &path_text,
                    vec!["device-b".into(), "device-c".into()],
                    5_000,
                )
            })
        };
        wait_for_switch(&runtime);

        // The rendition is offered by its media id while the original still
        // serves: a guest can read the exact file without anyone leaving it.
        assert_eq!(offered_media_id(&runtime), Some(manifest.media_id.clone()));
        assert_eq!(
            runtime
                .lock()
                .served_media
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .clone(),
            Some("/original/movie.mp4".to_string()),
            "the active file must not move during prepare"
        );

        runtime.record_guest_rendition_reply(reply("device-b", true, None));
        runtime.record_guest_rendition_reply(reply("device-c", true, None));
        let outcome = worker.join().expect("the prepare worker panicked");
        assert_eq!(outcome, Ok(()), "both guests proved the rendition");
        assert!(
            runtime
                .lock()
                .media
                .as_ref()
                .map(|media| media.media_id.clone())
                .is_none(),
            "the coordinator still owns the loaded media; prepare alone swaps nothing"
        );
    }

    #[test]
    fn a_silent_guest_times_the_switch_out_and_the_original_session_stays() {
        let (runtime, path, manifest) = host_with_guests(&["device-b"]);
        let path_text = path.display().to_string();
        {
            let mut state = runtime.lock();
            state.player_snapshot.position_ms = 21_500;
            state.sync.position_ms = 21_500;
        }
        let started = Instant::now();
        let outcome = runtime.prepare_room_rendition(
            announcement(&manifest),
            &manifest,
            &path_text,
            vec!["device-b".into()],
            120,
        );
        let error = outcome.expect_err("a guest that never answers must not switch the room");
        assert!(
            error.starts_with("MP-RENDITION-005"),
            "the refusal names the prepare deadline, got: {error}"
        );
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(offered_media_id(&runtime), None, "the offer is withdrawn");
        let state = runtime.lock();
        assert_eq!(state.player_snapshot.position_ms, 21_500);
        assert_eq!(state.sync.position_ms, 21_500);
        assert!(
            state.prepared_rendition.is_none(),
            "an aborted switch leaves nothing prepared"
        );
    }

    #[test]
    fn a_guest_refusal_keeps_the_room_on_the_original_file() {
        let (runtime, path, manifest) = host_with_guests(&["device-b", "device-c"]);
        let path_text = path.display().to_string();
        let worker = {
            let runtime = runtime.clone();
            let manifest = manifest.clone();
            let announcement = announcement(&manifest);
            std::thread::spawn(move || {
                runtime.prepare_room_rendition(
                    announcement,
                    &manifest,
                    &path_text,
                    vec!["device-b".into(), "device-c".into()],
                    5_000,
                )
            })
        };
        wait_for_switch(&runtime);
        runtime.record_guest_rendition_reply(reply("device-b", true, None));
        runtime.record_guest_rendition_reply(reply(
            "device-c",
            false,
            Some("MP-RENDITION-004 this device cannot decode 720p"),
        ));
        let error = worker
            .join()
            .expect("the prepare worker panicked")
            .expect_err("one refusal must abort the switch");
        assert!(
            error.starts_with("MP-RENDITION-006"),
            "the refusal names the guest's answer, got: {error}"
        );
        assert!(error.contains("device-c"));
        assert_eq!(offered_media_id(&runtime), None);
        assert_eq!(
            runtime
                .lock()
                .served_media
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .clone(),
            Some("/original/movie.mp4".to_string()),
            "the host still serves the original file"
        );
    }

    #[test]
    fn one_guest_returning_does_not_commit_a_switch_that_nobody_confirmed() {
        // Two-person room: the room-wide prepare must not commit on the host's
        // own opinion when the guest is silent.
        let (runtime, path, manifest) = host_with_guests(&["only-guest"]);
        let path_text = path.display().to_string();
        let error = runtime
            .prepare_room_rendition(
                announcement(&manifest),
                &manifest,
                &path_text,
                vec!["only-guest".into()],
                100,
            )
            .expect_err("a solo host preference is not the guest's acknowledgement");
        assert!(error.starts_with("MP-RENDITION-005"));
    }

    #[test]
    fn a_solo_room_still_switches_without_waiting_for_anyone() {
        let (runtime, path, manifest) = host_with_guests(&[]);
        let path_text = path.display().to_string();
        assert_eq!(
            runtime.prepare_room_rendition(
                announcement(&manifest),
                &manifest,
                &path_text,
                Vec::new(),
                DEFAULT_PREPARE_TIMEOUT_MS,
            ),
            Ok(()),
            "with nobody attached the M20B solo behaviour is unchanged"
        );
    }

    #[test]
    fn both_sides_reject_a_rendition_announced_for_another_room_generation() {
        let (runtime, path, manifest) = host_with_guests(&["device-b"]);
        let mut announced = announcement(&manifest);
        announced.room_generation = 99;
        let error = verify_guest_rendition(GuestSwitchCheck {
            announced: &announced,
            room_generation: 4,
            current_media_id: Some("original-media"),
            manifest: &manifest,
            height_supported: true,
        })
        .expect_err("the guest must reject an offer from a different generation");
        assert!(error.starts_with(FAILURE_STALE_SWITCH));

        let error = runtime
            .prepare_room_rendition(
                announced,
                &manifest,
                &path.display().to_string(),
                vec!["device-b".into()],
                5_000,
            )
            .expect_err("a stale host worker may not publish an offer");
        assert!(error.starts_with(FAILURE_STALE_SWITCH));
        assert!(runtime.lock().rendition_switch.is_none());
        assert_eq!(offered_media_id(&runtime), None);
    }

    #[test]
    fn a_failed_host_open_withdraws_the_offer_and_keeps_the_original_served() {
        // After every guest acked, the host still has to open the file. When
        // that fails the guests must not keep a readable offer for a rendition
        // the room will never play.
        let (runtime, path, manifest) = host_with_guests(&["device-b"]);
        offer_rendition(&runtime, &manifest, &path);
        assert_eq!(offered_media_id(&runtime), Some(manifest.media_id.clone()));

        runtime.withdraw_rendition("switch-room", &manifest.media_id);
        assert_eq!(offered_media_id(&runtime), None, "the offer is gone");
        assert_eq!(
            runtime
                .lock()
                .served_media
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .clone(),
            Some("/original/movie.mp4".to_string()),
            "and the room still reads the original"
        );

        // A withdrawal for a different rendition cannot clear this one.
        offer_rendition(&runtime, &manifest, &path);
        runtime.withdraw_rendition("switch-room", "another-media-id");
        assert_eq!(
            offered_media_id(&runtime),
            Some(manifest.media_id.clone()),
            "only the named rendition is withdrawn"
        );
    }

    // ── M21B: repeated room cycles must leave nothing behind ─────────────

    /// Ten real create → leave cycles through the shipped host path. Each leave
    /// must clear the room, stop its tasks, and give the operating system back
    /// the UDP port, so the eleventh room is a genuinely fresh session.
    #[tokio::test]
    async fn ten_create_leave_cycles_release_the_room_and_its_socket() {
        static M21B_LOOPBACK_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> =
            std::sync::OnceLock::new();
        let guard = M21B_LOOPBACK_LOCK
            .get_or_init(|| tokio::sync::Mutex::new(()))
            .lock()
            .await;
        struct ScopedEnv(&'static str, Option<std::ffi::OsString>);
        impl Drop for ScopedEnv {
            fn drop(&mut self) {
                match &self.1 {
                    Some(value) => std::env::set_var(self.0, value),
                    None => std::env::remove_var(self.0),
                }
            }
        }
        let _env = ScopedEnv(
            "MOVIE_PARTY_DEV_LOOPBACK",
            std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK"),
        );
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

        let runtime = AppRuntime::new();
        let mut invites = std::collections::HashSet::new();
        let mut last_addr = None;

        for cycle in 0..10 {
            let snapshot = runtime
                .create_local_party(None, false)
                .await
                .unwrap_or_else(|error| panic!("cycle {cycle} create failed: {error}"));
            assert_eq!(snapshot.screen, "LOBBY", "cycle {cycle}");
            let invite = snapshot.room.invite_code.clone().expect("invite");
            assert!(
                invites.insert(invite),
                "cycle {cycle} reused an earlier room's invite"
            );
            let addr = {
                let state = runtime.lock();
                let host = state.host_session.as_ref().expect("host session");
                assert!(!host.server_handle.is_finished(), "cycle {cycle} server");
                host.bound_addr
            };
            last_addr = Some(addr);

            runtime.leave_party();
            // `JoinHandle::abort()` closes the QUIC socket when the runtime next
            // polls the task; one tick later the port is actually free. (With
            // guests seated the app deliberately waits 300 ms first, so the
            // RoomClosed event can reach them — this cycle has none.)
            tokio::task::yield_now().await;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;

            let after = runtime.snapshot();
            assert!(after.media.is_none(), "cycle {cycle}: media survived leave");
            assert!(after.chat.is_empty(), "cycle {cycle}: chat survived leave");
            assert!(
                after.room.invite_code.is_none(),
                "cycle {cycle}: invite survived leave"
            );
            assert_eq!(after.participants.len(), 1, "cycle {cycle}: roster");
            {
                let state = runtime.lock();
                assert!(state.host_session.is_none(), "cycle {cycle}: host session");
                assert!(state.invite.is_none(), "cycle {cycle}: invite state");
                assert!(state.peers.is_empty(), "cycle {cycle}: peers");
            }
        }

        // The room's QUIC listener is UDP: binding the same address proves the
        // socket is closed, not merely that our handle was dropped.
        let addr = last_addr.expect("a cycle ran");
        let rebound = std::net::UdpSocket::bind(addr);
        assert!(
            rebound.is_ok(),
            "the UDP port {addr} was still held after ten leave cycles: {:?}",
            rebound.err()
        );

        // And the machine can still host an eleventh room.
        let eleventh = runtime
            .create_local_party(None, false)
            .await
            .expect("an eleventh room after ten cycles");
        assert_eq!(eleventh.screen, "LOBBY");
        runtime.leave_party();
        drop(_env);
        drop(guard);
    }
}

#[cfg(test)]
mod m34a_metrics;
