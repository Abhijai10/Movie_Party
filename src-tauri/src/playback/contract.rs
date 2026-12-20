//! The normalized playback contract (§ M3A).
//!
//! Every playback technology stays responsible for decoding: libmpv, the
//! YouTube iframe, the managed Chromium browser, the companion extension, a
//! generic web `<video>` element and (later) a Safari companion. This module
//! defines the vocabulary they all translate into. Adapters use it to report
//! normalized events and to accept canonical commands; the Rust synchronization
//! coordinator remains the only component that decides *when* a command runs.
//!
//! The types are `serde`-serializable so the same contract crosses the
//! Rust/Tauri boundary and the extension boundary without a second definition.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Playback rates accepted anywhere in the system. Matches [`LocalPlayer`]
/// (`media/player/mod.rs`), which is the strictest backend we ship.
pub const MIN_PLAYBACK_RATE: f32 = 0.25;
pub const MAX_PLAYBACK_RATE: f32 = 4.0;

pub const FAILURE_PLAYER_UNAVAILABLE: &str = "MP-PLAYBACK-001";
pub const FAILURE_PLAYER_NOT_READY: &str = "MP-PLAYBACK-002";
pub const FAILURE_MEDIA_MISSING: &str = "MP-PLAYBACK-003";
pub const FAILURE_UNSUPPORTED_CODEC: &str = "MP-PLAYBACK-004";
pub const FAILURE_PLAYBACK: &str = "MP-PLAYBACK-005";
pub const FAILURE_LOAD: &str = "MP-PLAYBACK-006";
pub const FAILURE_NATIVE_SURFACE: &str = "MP-PLAYBACK-007";
pub const FAILURE_COMMAND_REJECTED: &str = "MP-PLAYBACK-008";
pub const FAILURE_COMMAND_TIMED_OUT: &str = "MP-PLAYBACK-009";
pub const FAILURE_COMMAND_CANCELLED: &str = "MP-PLAYBACK-010";
pub const FAILURE_DISCONNECTED: &str = "MP-PLAYBACK-011";

/// Stable identity of the media a session is playing.
///
/// The source (file path or URL) is deliberately separate: the identity is
/// what the coordinator, manifest and cache agree on, and it must not change
/// when a player is replaced mid-movie.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MediaId(String);

impl MediaId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for MediaId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl fmt::Display for MediaId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A loadable source. Adapters map this to their own loading mechanism; no
/// adapter may invent a source kind it cannot actually open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum MediaSource {
    /// A file the host selected and (for guests) the local cache exposes.
    LocalFile { path: String },
    /// A provider page or stream URL the adapter is responsible for opening.
    Url { url: String },
    /// Independent authorized HTTP media. The coordinator receives stable
    /// identity; the already-bound native source owns the private URL.
    ValidatedDirect {
        identity: crate::media::direct::DirectIdentity,
    },
}

/// The six playback technologies behind the contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdapterKind {
    /// Native libmpv rendering into the app's video surface (Local Perfect).
    NativeLibmpv,
    /// The integrated YouTube iframe player.
    YoutubeEmbed,
    /// The managed Chromium instance used for subscription providers.
    ManagedChromium,
    /// The user's own browser driven by the companion extension.
    CompanionBrowser,
    /// A generic web `<video>` element in a web page the app opens.
    GenericWeb,
    /// A future Safari companion. Declared, not implemented.
    SafariCompanion,
}

impl AdapterKind {
    pub const ALL: [AdapterKind; 6] = [
        AdapterKind::NativeLibmpv,
        AdapterKind::YoutubeEmbed,
        AdapterKind::ManagedChromium,
        AdapterKind::CompanionBrowser,
        AdapterKind::GenericWeb,
        AdapterKind::SafariCompanion,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AdapterKind::NativeLibmpv => "native_libmpv",
            AdapterKind::YoutubeEmbed => "youtube_embed",
            AdapterKind::ManagedChromium => "managed_chromium",
            AdapterKind::CompanionBrowser => "companion_browser",
            AdapterKind::GenericWeb => "generic_web",
            AdapterKind::SafariCompanion => "safari_companion",
        }
    }
}

/// An operation an adapter can actually perform.
///
/// Capability discovery is declarative on purpose: an adapter never receives a
/// command it did not advertise, so "seek" on a source that cannot seek is a
/// visible `Unsupported` result instead of a silent no-op.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaybackCapability {
    Load,
    Unload,
    Play,
    Pause,
    Seek,
    SetRate,
    ReportPosition,
    ReportDuration,
    ReportSeekableRanges,
    ReportBuffer,
    ReportReadiness,
    ReportEndOfMedia,
    ReportErrors,
}

impl PlaybackCapability {
    pub const ALL: [PlaybackCapability; 13] = [
        PlaybackCapability::Load,
        PlaybackCapability::Unload,
        PlaybackCapability::Play,
        PlaybackCapability::Pause,
        PlaybackCapability::Seek,
        PlaybackCapability::SetRate,
        PlaybackCapability::ReportPosition,
        PlaybackCapability::ReportDuration,
        PlaybackCapability::ReportSeekableRanges,
        PlaybackCapability::ReportBuffer,
        PlaybackCapability::ReportReadiness,
        PlaybackCapability::ReportEndOfMedia,
        PlaybackCapability::ReportErrors,
    ];
}

/// Sorted, duplicate-free capability set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilitySet(Vec<PlaybackCapability>);

impl CapabilitySet {
    pub fn new(capabilities: impl IntoIterator<Item = PlaybackCapability>) -> Self {
        let mut capabilities: Vec<_> = capabilities.into_iter().collect();
        capabilities.sort();
        capabilities.dedup();
        Self(capabilities)
    }

    pub fn supports(&self, capability: PlaybackCapability) -> bool {
        self.0.binary_search(&capability).is_ok()
    }

    pub fn iter(&self) -> impl Iterator<Item = PlaybackCapability> + '_ {
        self.0.iter().copied()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every capability the contract names, for adapters that really do all of it.
    pub fn all() -> Self {
        Self::new(PlaybackCapability::ALL)
    }
}

/// Authoritative player lifecycle (§ M3A).
///
/// The coordinator and every adapter share this vocabulary. `Idle` is the
/// pre-load and post-unload state; the other ten states are the ones the
/// milestone names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaybackLifecycle {
    /// No source loaded (or the source was explicitly unloaded).
    Idle,
    /// A source is being opened.
    Loading,
    /// The source opened; the decoder is preparing the first frame/segment.
    Preparing,
    /// Decoding is ready; the coordinator may schedule playback.
    Ready,
    Playing,
    Paused,
    /// Playback cannot advance because the decoder has too little data.
    Buffering,
    /// A seek is in flight; position reports are not yet authoritative.
    Seeking,
    /// End of media reached; the source stays loaded so it can be replayed.
    Ended,
    /// The transport to the player (browser, extension, peer) was lost.
    Disconnected,
    /// The player reported an unrecoverable failure for this source.
    Failed,
}

impl PlaybackLifecycle {
    pub fn can_transition_to(self, next: Self) -> bool {
        use PlaybackLifecycle::*;
        if self == next {
            return false;
        }
        // Unloading is always allowed once something is loaded.
        if next == Idle {
            return true;
        }
        match self {
            Idle => matches!(next, Loading | Failed | Disconnected),
            Loading => matches!(next, Preparing | Ready | Failed | Disconnected),
            Preparing => matches!(next, Ready | Failed | Disconnected),
            Ready => matches!(
                next,
                Playing | Paused | Seeking | Loading | Failed | Disconnected
            ),
            Playing => matches!(
                next,
                Paused | Buffering | Seeking | Ended | Failed | Disconnected | Loading
            ),
            Paused => matches!(
                next,
                Playing | Buffering | Seeking | Ended | Failed | Disconnected | Loading
            ),
            Buffering => matches!(
                next,
                Playing | Paused | Seeking | Ready | Ended | Failed | Disconnected | Loading
            ),
            Seeking => matches!(
                next,
                Playing | Paused | Buffering | Ready | Ended | Failed | Disconnected | Loading
            ),
            Ended => matches!(next, Loading | Failed | Disconnected),
            Disconnected => matches!(next, Loading | Failed),
            Failed => matches!(next, Loading),
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Ended | Self::Failed | Self::Disconnected)
    }

    pub fn is_playing(self) -> bool {
        matches!(self, Self::Playing | Self::Buffering | Self::Seeking)
    }
}

/// Monotonic command identifier. Command ids are only unique within a
/// session generation, which is why every envelope carries its generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommandId(pub u64);

/// A canonical command plus the context needed to reject stale copies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommandEnvelope {
    pub id: CommandId,
    /// Session generation the command belongs to. Incremented whenever the
    /// player behind the session is replaced.
    pub generation: u64,
    /// Host-monotonic microseconds at issue time.
    pub issued_at_host_mono_us: u64,
    pub command: PlaybackCommand,
}

impl CommandEnvelope {
    pub fn is_stale_for(&self, generation: u64) -> bool {
        self.generation != generation
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PlaybackCommand {
    Load { media: MediaId, source: MediaSource },
    Unload,
    Play,
    Pause,
    Seek { position_ms: u64 },
    SetRate { rate: f32 },
}

impl PlaybackCommand {
    pub fn capability(&self) -> PlaybackCapability {
        match self {
            PlaybackCommand::Load { .. } => PlaybackCapability::Load,
            PlaybackCommand::Unload => PlaybackCapability::Unload,
            PlaybackCommand::Play => PlaybackCapability::Play,
            PlaybackCommand::Pause => PlaybackCapability::Pause,
            PlaybackCommand::Seek { .. } => PlaybackCapability::Seek,
            PlaybackCommand::SetRate { .. } => PlaybackCapability::SetRate,
        }
    }

    pub fn operation(&self) -> &'static str {
        match self {
            PlaybackCommand::Load { .. } => "load",
            PlaybackCommand::Unload => "unload",
            PlaybackCommand::Play => "play",
            PlaybackCommand::Pause => "pause",
            PlaybackCommand::Seek { .. } => "seek",
            PlaybackCommand::SetRate { .. } => "setRate",
        }
    }
}

/// Inclusive millisecond media range the adapter can seek within. An empty
/// list means "not seekable at all".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeekableRange {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl SeekableRange {
    pub fn new(start_ms: u64, end_ms: u64) -> Self {
        Self { start_ms, end_ms }
    }

    pub fn contains(&self, position_ms: u64) -> bool {
        position_ms >= self.start_ms && position_ms <= self.end_ms
    }

    pub fn is_valid(&self) -> bool {
        self.end_ms > self.start_ms
    }
}

/// What happened to a command. `Unsupported` and `Superseded` are first-class:
/// the coordinator must never mistake them for success.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommandOutcome {
    Applied,
    /// Handed to the transport, which answers later. The authoritative result
    /// arrives as `PlaybackEventKind::CommandFinished`; callers must not treat
    /// this as success (the browser or the page may still refuse).
    Accepted,
    Rejected,
    Unsupported,
    Cancelled,
    Superseded,
    TimedOut,
}

impl CommandOutcome {
    pub fn is_success(self) -> bool {
        matches!(self, Self::Applied)
    }

    /// True while the authoritative outcome is still outstanding.
    pub fn is_pending(self) -> bool {
        matches!(self, Self::Accepted)
    }
}

/// Normalized failure. Codes are stable; messages are short and must not carry
/// file paths, URLs or account data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaybackFailure {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

impl PlaybackFailure {
    pub fn new(code: &'static str, message: &'static str, retryable: bool) -> Self {
        Self {
            code: code.to_string(),
            message: message.to_string(),
            retryable,
        }
    }

    pub fn disconnected() -> Self {
        Self::new(FAILURE_DISCONNECTED, "the player connection was lost", true)
    }

    pub fn timed_out() -> Self {
        Self::new(
            FAILURE_COMMAND_TIMED_OUT,
            "the player did not confirm the command in time",
            true,
        )
    }
}

/// Why a command or event could not be accepted by the contract.
#[derive(Debug, Clone, thiserror::Error, PartialEq)]
pub enum PlaybackContractError {
    #[error("adapter {adapter:?} does not support {operation}")]
    Unsupported {
        adapter: AdapterKind,
        operation: &'static str,
    },
    #[error("no media is loaded")]
    NoMedia,
    #[error("seek position {position_ms} ms is beyond the {duration_ms} ms source")]
    PositionOutOfRange { position_ms: u64, duration_ms: u64 },
    #[error("playback rate {rate} is outside {MIN_PLAYBACK_RATE}..={MAX_PLAYBACK_RATE}")]
    InvalidRate { rate: f32 },
    #[error("too many commands are waiting for confirmation")]
    QueueFull,
    #[error("lifecycle transition {from:?} -> {to:?} is not allowed")]
    InvalidTransition {
        from: PlaybackLifecycle,
        to: PlaybackLifecycle,
    },
}

/// A normalized event from one adapter.
///
/// `observed_at_host_mono_us` is host-monotonic and is set by the Rust
/// coordinator when the event enters it, never trusted from a browser.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaybackEvent {
    pub adapter: AdapterKind,
    pub generation: u64,
    pub media: Option<MediaId>,
    pub observed_at_host_mono_us: u64,
    pub kind: PlaybackEventKind,
}

impl PlaybackEvent {
    pub fn new(
        adapter: AdapterKind,
        generation: u64,
        media: Option<MediaId>,
        observed_at_host_mono_us: u64,
        kind: PlaybackEventKind,
    ) -> Self {
        Self {
            adapter,
            generation,
            media,
            observed_at_host_mono_us,
            kind,
        }
    }

    pub fn lifecycle(
        adapter: AdapterKind,
        generation: u64,
        media: Option<MediaId>,
        observed_at_host_mono_us: u64,
        state: PlaybackLifecycle,
    ) -> Self {
        Self::new(
            adapter,
            generation,
            media,
            observed_at_host_mono_us,
            PlaybackEventKind::Lifecycle { state },
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PlaybackEventKind {
    /// Lifecycle transition. Duplicates are ignored by the session.
    Lifecycle {
        state: PlaybackLifecycle,
    },
    /// Current position and the host time it was observed at.
    Position {
        position_ms: u64,
    },
    Duration {
        duration_ms: u64,
    },
    /// `None` = the adapter cannot measure buffering for this source.
    Buffer {
        buffered_ahead_ms: Option<u64>,
    },
    Seekable {
        ranges: Vec<SeekableRange>,
    },
    Rate {
        rate: f32,
    },
    /// Which source (identity, not URL/path) is actually loaded.
    MediaLoaded {
        media: MediaId,
    },
    Ended,
    Failed {
        failure: PlaybackFailure,
    },
    /// Capability discovery for adapters whose support depends on the source.
    Capabilities {
        capabilities: CapabilitySet,
    },
    CommandFinished {
        command: CommandId,
        outcome: CommandOutcome,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_sets_are_sorted_and_deduplicated() {
        let set = CapabilitySet::new([
            PlaybackCapability::Seek,
            PlaybackCapability::Play,
            PlaybackCapability::Seek,
        ]);
        assert_eq!(
            set.iter().collect::<Vec<_>>(),
            vec![PlaybackCapability::Play, PlaybackCapability::Seek]
        );
        assert!(set.supports(PlaybackCapability::Play));
        assert!(!set.supports(PlaybackCapability::Pause));
    }

    #[test]
    fn documented_lifecycle_path_is_allowed() {
        use PlaybackLifecycle::*;
        let path = [
            Idle, Loading, Preparing, Ready, Playing, Buffering, Playing, Seeking, Playing, Paused,
            Playing, Ended,
        ];
        for pair in path.windows(2) {
            assert!(
                pair[0].can_transition_to(pair[1]),
                "{:?} -> {:?} must be allowed",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn illegal_transitions_are_rejected() {
        use PlaybackLifecycle::*;
        assert!(!Idle.can_transition_to(Playing));
        assert!(!Ended.can_transition_to(Paused));
        assert!(!Failed.can_transition_to(Playing));
        assert!(!Disconnected.can_transition_to(Buffering));
        assert!(!Playing.can_transition_to(Playing));
    }

    #[test]
    fn every_loaded_state_can_unload_to_idle() {
        use PlaybackLifecycle::*;
        for state in [
            Loading,
            Preparing,
            Ready,
            Playing,
            Paused,
            Buffering,
            Seeking,
            Ended,
            Disconnected,
            Failed,
        ] {
            assert!(state.can_transition_to(Idle), "{state:?} -> Idle");
        }
        assert!(!Idle.can_transition_to(Idle));
    }

    #[test]
    fn stale_envelopes_are_recognized_by_generation() {
        let envelope = CommandEnvelope {
            id: CommandId(7),
            generation: 3,
            issued_at_host_mono_us: 100,
            command: PlaybackCommand::Pause,
        };
        assert!(!envelope.is_stale_for(3));
        assert!(envelope.is_stale_for(4));
    }

    #[test]
    fn wire_shape_is_camel_case_and_stable() {
        let event = PlaybackEvent::new(
            AdapterKind::NativeLibmpv,
            2,
            Some(MediaId::new("media-1")),
            42,
            PlaybackEventKind::Buffer {
                buffered_ahead_ms: Some(1500),
            },
        );
        let value = serde_json::to_value(&event).expect("serializes");
        assert_eq!(value["adapter"], "nativeLibmpv");
        assert_eq!(value["observedAtHostMonoUs"], 42);
        assert_eq!(value["kind"]["kind"], "buffer");
        assert_eq!(value["kind"]["bufferedAheadMs"], 1500);
        let back: PlaybackEvent = serde_json::from_value(value).expect("round-trips");
        assert_eq!(back, event);
    }

    #[test]
    fn command_wire_shape_is_camel_case() {
        let envelope = CommandEnvelope {
            id: CommandId(1),
            generation: 1,
            issued_at_host_mono_us: 0,
            command: PlaybackCommand::Seek {
                position_ms: 90_000,
            },
        };
        let value = serde_json::to_value(&envelope).expect("serializes");
        assert_eq!(value["command"]["kind"], "seek");
        assert_eq!(value["command"]["positionMs"], 90_000);
    }

    #[test]
    fn seekable_ranges_are_inclusive_and_validated() {
        let range = SeekableRange::new(1_000, 5_000);
        assert!(range.contains(1_000));
        assert!(range.contains(5_000));
        assert!(!range.contains(999));
        assert!(!range.contains(5_001));
        assert!(range.is_valid());
        assert!(!SeekableRange::new(5_000, 1_000).is_valid());
    }
}
