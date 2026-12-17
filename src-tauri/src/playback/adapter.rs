//! Adapter layer: one implementation per playback technology.
//!
//! An adapter owns exactly one live player handle and translates the
//! [`crate::playback::contract`] onto it. Adapters never decide *when* an
//! operation runs and never talk to each other — that is the coordinator's
//! job (`crate::sync`). Existing engines keep their own decoders:
//!
//! * [`LibMpvAdapter`] forwards to the existing [`LocalPlayer`] trait
//!   (`crate::media::player`), so Local Perfect keeps its mpv runtime,
//!   render loop and resilience watchers unchanged.
//! * [`RemoteAdapter`] covers YouTube embed, managed Chromium, the companion
//!   extension, generic web media and the future Safari companion. Those
//!   players live outside this process; the adapter emits events that the
//!   existing watch/poll workers already collect and stays `Disconnected`
//!   until real plumbing lands in M3B/M3C.
//!
//! Adapter structs are plain data + behavior: no locks, no channels. A
//! [`PlaybackSession`] (see `session.rs`) serializes access to one adapter.

use super::contract::{
    AdapterKind, CapabilitySet, CommandEnvelope, CommandOutcome, MediaId, MediaSource,
    PlaybackCommand, PlaybackContractError, PlaybackEvent, PlaybackEventKind, PlaybackFailure,
    PlaybackLifecycle,
};
use crate::media::player::{LocalPlayer, PlayerError, PlayerState};
use std::sync::{Arc, Mutex};

/// Adapter trait — the Rust-side half of the contract.
pub trait PlaybackAdapter {
    fn kind(&self) -> AdapterKind;

    fn capabilities(&self) -> CapabilitySet;

    /// Run a canonical command. `generation` is the session's current
    /// generation; an adapter must reject envelopes from another generation
    /// with [`CommandOutcome::Superseded`] so a dying player can never act
    /// on a command issued for its replacement.
    fn execute(
        &mut self,
        envelope: &CommandEnvelope,
        generation: u64,
    ) -> Result<CommandOutcome, PlaybackContractError>;

    /// Collect the events the player produced since the last call.
    fn drain(&mut self) -> Vec<PlaybackEvent>;

    /// Current lifecycle as the adapter sees it.
    fn lifecycle(&self) -> PlaybackLifecycle;

    /// Identity of the media actually loaded, if any.
    fn loaded_media(&self) -> Option<MediaId>;
}

/// Maps the existing `PlayerError` codes onto the normalized contract.
/// The `MP-MEDIA-*` codes stay authoritative for local playback; this only
/// restates them in contract vocabulary.
pub fn failure_from_player_error(error: &PlayerError) -> PlaybackFailure {
    let (code, retryable) = match error {
        PlayerError::LibMpvUnavailable => (super::contract::FAILURE_PLAYER_UNAVAILABLE, false),
        PlayerError::MissingMedia { .. } => (super::contract::FAILURE_MEDIA_MISSING, false),
        PlayerError::NotReady => (super::contract::FAILURE_PLAYER_NOT_READY, true),
        PlayerError::InitFailed { .. } => (super::contract::FAILURE_PLAYER_UNAVAILABLE, false),
        PlayerError::UnsupportedCodec { .. } => (super::contract::FAILURE_UNSUPPORTED_CODEC, false),
        PlayerError::PlaybackError { .. } => (super::contract::FAILURE_PLAYBACK, true),
        PlayerError::LoadFailed { .. } => (super::contract::FAILURE_LOAD, true),
        PlayerError::NativeSurfaceUnavailable { .. } => {
            (super::contract::FAILURE_NATIVE_SURFACE, false)
        }
        // M16: a backend that cannot enumerate tracks or take presentation
        // properties will not start doing so on retry.
        PlayerError::PresentationUnsupported => (super::contract::FAILURE_PLAYBACK, false),
        // M17A: a subtitle file the player refused will be refused again;
        // retrying the same path cannot succeed.
        PlayerError::ExternalSubtitle { .. } => (super::contract::FAILURE_PLAYBACK, false),
    };
    PlaybackFailure {
        code: code.to_string(),
        // Error messages are already closed-schema `MP-MEDIA-*` strings;
        // keep them whole so the UI shows the familiar text.
        message: error.to_string(),
        retryable,
    }
}

/// libmpv can do everything the contract names for a local file.
fn libmpv_capabilities() -> CapabilitySet {
    CapabilitySet::all()
}

/// Adapter around any [`LocalPlayer`] (libmpv in production, fakes in tests).
pub struct LibMpvAdapter<P> {
    player: P,
    lifecycle: PlaybackLifecycle,
    media: Option<MediaId>,
    events: Vec<PlaybackEvent>,
    /// Generation of the last command envelope this adapter accepted. Events
    /// are stamped with it so the session can drop late callbacks from a
    /// replaced player.
    last_generation: u64,
    now_us: fn() -> u64,
}

impl<P: LocalPlayer> LibMpvAdapter<P> {
    pub fn new(player: P, now_us: fn() -> u64) -> Self {
        Self {
            player,
            lifecycle: PlaybackLifecycle::Idle,
            media: None,
            events: Vec::new(),
            last_generation: 0,
            now_us,
        }
    }

    fn event(&mut self, kind: PlaybackEventKind) {
        self.events.push(PlaybackEvent::new(
            AdapterKind::NativeLibmpv,
            self.last_generation,
            self.media.clone(),
            (self.now_us)(),
            kind,
        ));
    }

    fn observe(&mut self) {
        let snapshot = self.player.snapshot();
        let next = match snapshot.state {
            PlayerState::Stopped => PlaybackLifecycle::Idle,
            PlayerState::Ready => PlaybackLifecycle::Ready,
            PlayerState::Playing => PlaybackLifecycle::Playing,
            PlayerState::Paused => PlaybackLifecycle::Paused,
            PlayerState::Buffering => PlaybackLifecycle::Buffering,
            PlayerState::Seeking => PlaybackLifecycle::Seeking,
            PlayerState::Completed => PlaybackLifecycle::Ended,
            PlayerState::Error => PlaybackLifecycle::Failed,
        };
        if next != self.lifecycle && self.lifecycle.can_transition_to(next) {
            self.lifecycle = next;
            self.event(PlaybackEventKind::Lifecycle { state: next });
        }
        if snapshot.state == PlayerState::Error {
            if let Some(message) = snapshot.error_message.clone() {
                self.event(PlaybackEventKind::Failed {
                    failure: PlaybackFailure {
                        code: super::contract::FAILURE_PLAYBACK.to_string(),
                        message,
                        retryable: true,
                    },
                });
            }
        }
    }
}

impl LibMpvAdapter<SharedPlayerHandle> {
    pub fn shares_player(&self, player: &Arc<Mutex<dyn LocalPlayer + Send + Sync>>) -> bool {
        Arc::ptr_eq(&self.player.0, player)
    }
}

impl<P: LocalPlayer> PlaybackAdapter for LibMpvAdapter<P> {
    fn kind(&self) -> AdapterKind {
        AdapterKind::NativeLibmpv
    }

    fn capabilities(&self) -> CapabilitySet {
        libmpv_capabilities()
    }

    fn execute(
        &mut self,
        envelope: &CommandEnvelope,
        generation: u64,
    ) -> Result<CommandOutcome, PlaybackContractError> {
        if envelope.is_stale_for(generation) {
            return Ok(CommandOutcome::Superseded);
        }
        self.last_generation = generation;
        if !self.capabilities().supports(envelope.command.capability()) {
            return Err(PlaybackContractError::Unsupported {
                adapter: self.kind(),
                operation: envelope.command.operation(),
            });
        }
        let result = match &envelope.command {
            PlaybackCommand::Load { media, source } => {
                let MediaSource::LocalFile { path } = source else {
                    // libmpv here means the Local Perfect path, which is
                    // file-backed by definition; a URL must go to a remote
                    // adapter, never silently to mpv.
                    return Ok(CommandOutcome::Rejected);
                };
                self.media = Some(media.clone());
                if self.lifecycle.can_transition_to(PlaybackLifecycle::Loading) {
                    self.lifecycle = PlaybackLifecycle::Loading;
                    self.event(PlaybackEventKind::Lifecycle {
                        state: PlaybackLifecycle::Loading,
                    });
                }
                self.player.open(std::path::Path::new(path))
            }
            PlaybackCommand::Unload => {
                self.player.close();
                self.media = None;
                self.lifecycle = PlaybackLifecycle::Idle;
                self.event(PlaybackEventKind::Lifecycle {
                    state: PlaybackLifecycle::Idle,
                });
                Ok(())
            }
            PlaybackCommand::Play => self.player.play(),
            PlaybackCommand::Pause => self.player.pause(),
            PlaybackCommand::Seek { position_ms } => self.player.seek(*position_ms),
            PlaybackCommand::SetRate { rate } => self.player.set_playback_rate(*rate),
        };
        let outcome = if result.is_ok() {
            CommandOutcome::Applied
        } else {
            // The command failed for this media: report it as a normalized
            // failure so the application state model (not just a rejected
            // outcome) carries the reason.
            if let Err(error) = &result {
                let failure = failure_from_player_error(error);
                self.event(PlaybackEventKind::Failed { failure });
            }
            CommandOutcome::Rejected
        };
        self.observe();
        Ok(outcome)
    }

    fn drain(&mut self) -> Vec<PlaybackEvent> {
        self.observe();
        std::mem::take(&mut self.events)
    }

    fn lifecycle(&self) -> PlaybackLifecycle {
        self.lifecycle
    }

    fn loaded_media(&self) -> Option<MediaId> {
        self.media.clone()
    }
}

/// The production native player handle, seen as one `LocalPlayer`.
///
/// The runtime owns the libmpv player behind `Arc<Mutex<..>>` and keeps using
/// it for rendering, volume and diagnostics. This newtype lets the same live
/// handle sit behind [`LibMpvAdapter`], so canonical play/pause/seek reach mpv
/// through the contract instead of a second, parallel call path.
pub struct SharedPlayerHandle(pub Arc<Mutex<dyn LocalPlayer + Send + Sync>>);

impl SharedPlayerHandle {
    fn with_player<T>(&self, action: impl FnOnce(&mut dyn LocalPlayer) -> T) -> T {
        let mut player = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        action(&mut *player)
    }
}

impl LocalPlayer for SharedPlayerHandle {
    fn open(&mut self, path: &std::path::Path) -> Result<(), PlayerError> {
        self.with_player(|player| player.open(path))
    }
    fn play(&mut self) -> Result<(), PlayerError> {
        self.with_player(|player| player.play())
    }
    fn pause(&mut self) -> Result<(), PlayerError> {
        self.with_player(|player| player.pause())
    }
    fn seek(&mut self, position_ms: u64) -> Result<(), PlayerError> {
        self.with_player(|player| player.seek(position_ms))
    }
    fn set_volume(&mut self, volume: f32) -> Result<(), PlayerError> {
        self.with_player(|player| player.set_volume(volume))
    }
    fn set_playback_rate(&mut self, rate: f32) -> Result<(), PlayerError> {
        self.with_player(|player| player.set_playback_rate(rate))
    }
    fn snapshot(&self) -> crate::media::player::PlayerSnapshot {
        self.with_player(|player| player.snapshot())
    }
    fn duration(&self) -> Option<u64> {
        self.with_player(|player| player.duration())
    }
    fn buffered_ahead_ms(&self) -> Option<u64> {
        self.with_player(|player| player.buffered_ahead_ms())
    }
    fn error_message(&self) -> Option<String> {
        self.with_player(|player| player.error_message())
    }
    fn close(&mut self) {
        self.with_player(|player| player.close())
    }
}

/// One installed adapter. Native playback keeps its concrete generic type so
/// `LibMpvAdapter` stays unboxed on the hot path; every remote surface shares
/// the `RemoteAdapter` transport.
pub enum PlaybackBackend {
    Native(LibMpvAdapter<SharedPlayerHandle>),
    Remote(RemoteAdapter),
}

impl PlaybackBackend {
    pub fn kind(&self) -> AdapterKind {
        match self {
            Self::Native(adapter) => adapter.kind(),
            Self::Remote(adapter) => adapter.kind(),
        }
    }

    pub fn as_remote_mut(&mut self) -> Option<&mut RemoteAdapter> {
        match self {
            Self::Remote(adapter) => Some(adapter),
            Self::Native(_) => None,
        }
    }
}

impl PlaybackAdapter for PlaybackBackend {
    fn kind(&self) -> AdapterKind {
        PlaybackBackend::kind(self)
    }

    fn capabilities(&self) -> CapabilitySet {
        match self {
            Self::Native(adapter) => adapter.capabilities(),
            Self::Remote(adapter) => adapter.capabilities(),
        }
    }

    fn execute(
        &mut self,
        envelope: &CommandEnvelope,
        generation: u64,
    ) -> Result<CommandOutcome, PlaybackContractError> {
        match self {
            Self::Native(adapter) => adapter.execute(envelope, generation),
            Self::Remote(adapter) => adapter.execute(envelope, generation),
        }
    }

    fn drain(&mut self) -> Vec<PlaybackEvent> {
        match self {
            Self::Native(adapter) => adapter.drain(),
            Self::Remote(adapter) => adapter.drain(),
        }
    }

    fn lifecycle(&self) -> PlaybackLifecycle {
        match self {
            Self::Native(adapter) => adapter.lifecycle(),
            Self::Remote(adapter) => adapter.lifecycle(),
        }
    }

    fn loaded_media(&self) -> Option<MediaId> {
        match self {
            Self::Native(adapter) => adapter.loaded_media(),
            Self::Remote(adapter) => adapter.loaded_media(),
        }
    }
}

// --------------------------------------------------------------------------
// Remote adapters (YouTube, Chromium, companion, generic web, Safari).
// --------------------------------------------------------------------------

/// Transport that delivers canonical commands to a remote surface.
pub type CommandSink = Box<dyn FnMut(&CommandEnvelope) -> CommandOutcome + Send>;

/// Shared behavior of every player that lives outside this process: it accepts
/// commands through a channel and reports observations back as events.
pub struct RemoteAdapter {
    kind: AdapterKind,
    capabilities: CapabilitySet,
    lifecycle: PlaybackLifecycle,
    media: Option<MediaId>,
    events: Vec<PlaybackEvent>,
    /// Set once M3B/M3C plumbing connects the real surface; `None` keeps the
    /// adapter honest by answering `Unsupported` instead of pretending.
    command_sink: Option<CommandSink>,
    now_us: fn() -> u64,
}

impl RemoteAdapter {
    pub fn new(kind: AdapterKind, now_us: fn() -> u64) -> Self {
        Self {
            kind,
            capabilities: super::registry::capabilities_for(kind),
            lifecycle: PlaybackLifecycle::Disconnected,
            media: None,
            events: Vec::new(),
            command_sink: None,
            now_us,
        }
    }

    /// Install the transport that delivers commands to the real surface.
    /// Used by the M3B/M3C integrations; tests install fakes.
    pub fn connect(
        &mut self,
        sink: impl FnMut(&CommandEnvelope) -> CommandOutcome + Send + 'static,
    ) {
        self.command_sink = Some(Box::new(sink));
        let previous = self.lifecycle;
        self.lifecycle = PlaybackLifecycle::Idle;
        if previous.can_transition_to(self.lifecycle) {
            self.events.push(PlaybackEvent::lifecycle(
                self.kind,
                0,
                None,
                (self.now_us)(),
                PlaybackLifecycle::Idle,
            ));
        }
    }

    /// Mark the transport lost (browser closed, extension suspended, …).
    pub fn mark_disconnected(&mut self, failure: PlaybackFailure) {
        self.command_sink = None;
        if self
            .lifecycle
            .can_transition_to(PlaybackLifecycle::Disconnected)
        {
            self.lifecycle = PlaybackLifecycle::Disconnected;
            self.events.push(PlaybackEvent::new(
                self.kind,
                0,
                self.media.clone(),
                (self.now_us)(),
                PlaybackEventKind::Failed { failure },
            ));
            self.events.push(PlaybackEvent::lifecycle(
                self.kind,
                0,
                self.media.clone(),
                (self.now_us)(),
                PlaybackLifecycle::Disconnected,
            ));
        }
    }

    /// Record an observation the watch/poll workers already produce
    /// (position ticks, readiness, end-of-media, provider reports).
    pub fn record(&mut self, kind: PlaybackEventKind) {
        self.record_at(0, kind);
    }

    /// Record an observation stamped with the session generation it belongs
    /// to. Production observers must use this: a stale generation is dropped
    /// by the session instead of mutating a replacement player.
    pub fn record_at(&mut self, generation: u64, kind: PlaybackEventKind) {
        if let PlaybackEventKind::Lifecycle { state } = &kind {
            if !self.lifecycle.can_transition_to(*state) {
                return;
            }
            self.lifecycle = *state;
        }
        self.events.push(PlaybackEvent::new(
            self.kind,
            generation,
            self.media.clone(),
            (self.now_us)(),
            kind,
        ));
    }

    /// Answer a command that was handed to the transport earlier
    /// ([`CommandOutcome::Accepted`]). The event carries the generation of the
    /// command, so a late browser answer for a replaced session is dropped.
    pub fn finish(&mut self, envelope: &CommandEnvelope, outcome: CommandOutcome) {
        self.push_finished(envelope, outcome);
    }

    /// Identity of the media this adapter should report as loaded.
    pub fn set_media(&mut self, media: Option<MediaId>) {
        self.media = media;
    }

    fn push_finished(&mut self, envelope: &CommandEnvelope, outcome: CommandOutcome) {
        self.events.push(PlaybackEvent::new(
            self.kind,
            envelope.generation,
            self.media.clone(),
            (self.now_us)(),
            PlaybackEventKind::CommandFinished {
                command: envelope.id,
                outcome,
            },
        ));
    }
}

impl PlaybackAdapter for RemoteAdapter {
    fn kind(&self) -> AdapterKind {
        self.kind
    }

    fn capabilities(&self) -> CapabilitySet {
        self.capabilities.clone()
    }

    fn execute(
        &mut self,
        envelope: &CommandEnvelope,
        generation: u64,
    ) -> Result<CommandOutcome, PlaybackContractError> {
        if envelope.is_stale_for(generation) {
            return Ok(CommandOutcome::Superseded);
        }
        let Some(sink) = self.command_sink.as_mut() else {
            self.push_finished(envelope, CommandOutcome::Unsupported);
            return Err(PlaybackContractError::Unsupported {
                adapter: self.kind,
                operation: envelope.command.operation(),
            });
        };
        let outcome = sink(envelope);
        self.push_finished(envelope, outcome);
        Ok(outcome)
    }

    fn drain(&mut self) -> Vec<PlaybackEvent> {
        std::mem::take(&mut self.events)
    }

    fn lifecycle(&self) -> PlaybackLifecycle {
        self.lifecycle
    }

    fn loaded_media(&self) -> Option<MediaId> {
        self.media.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::player::PlayerSnapshot;
    use crate::playback::contract::{CommandId, PlaybackCapability};

    /// Minimal in-memory player used to prove the adapter contract without
    /// touching libmpv.
    struct FakePlayer {
        state: PlayerState,
        position_ms: u64,
        opened: Option<String>,
        closed: bool,
    }

    impl Default for FakePlayer {
        fn default() -> Self {
            Self {
                state: PlayerState::Stopped,
                position_ms: 0,
                opened: None,
                closed: false,
            }
        }
    }

    impl LocalPlayer for FakePlayer {
        fn open(&mut self, path: &std::path::Path) -> Result<(), PlayerError> {
            self.opened = Some(path.display().to_string());
            self.state = PlayerState::Ready;
            Ok(())
        }
        fn play(&mut self) -> Result<(), PlayerError> {
            self.state = PlayerState::Playing;
            Ok(())
        }
        fn pause(&mut self) -> Result<(), PlayerError> {
            self.state = PlayerState::Paused;
            Ok(())
        }
        fn seek(&mut self, position_ms: u64) -> Result<(), PlayerError> {
            self.position_ms = position_ms;
            Ok(())
        }
        fn set_volume(&mut self, _volume: f32) -> Result<(), PlayerError> {
            Ok(())
        }
        fn set_playback_rate(&mut self, _rate: f32) -> Result<(), PlayerError> {
            Ok(())
        }
        fn snapshot(&self) -> PlayerSnapshot {
            PlayerSnapshot {
                state: self.state,
                position_ms: self.position_ms,
                ..PlayerSnapshot::default()
            }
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
            self.closed = true;
            self.state = PlayerState::Stopped;
        }
    }

    fn envelope(id: u64, command: PlaybackCommand) -> CommandEnvelope {
        CommandEnvelope {
            id: CommandId(id),
            generation: 0,
            issued_at_host_mono_us: 0,
            command,
        }
    }

    fn lifecycle_events(adapter: &mut LibMpvAdapter<FakePlayer>) -> Vec<PlaybackLifecycle> {
        adapter
            .drain()
            .iter()
            .filter_map(|e| match &e.kind {
                PlaybackEventKind::Lifecycle { state } => Some(*state),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn libmpv_adapter_loads_unloads_and_lifecycles_through_local_player() {
        let mut adapter = LibMpvAdapter::new(FakePlayer::default(), || 0);
        assert_eq!(adapter.kind(), AdapterKind::NativeLibmpv);
        assert!(adapter.capabilities().supports(PlaybackCapability::Seek));

        let outcome = adapter
            .execute(
                &envelope(
                    1,
                    PlaybackCommand::Load {
                        media: MediaId::new("m1"),
                        source: MediaSource::LocalFile {
                            path: "/tmp/movie.mkv".into(),
                        },
                    },
                ),
                0,
            )
            .expect("load runs");
        assert_eq!(outcome, CommandOutcome::Applied);
        assert_eq!(
            adapter.loaded_media().as_ref().map(MediaId::as_str),
            Some("m1")
        );

        let outcome = adapter
            .execute(&envelope(2, PlaybackCommand::Play), 0)
            .expect("play runs");
        assert_eq!(outcome, CommandOutcome::Applied);
        assert_eq!(adapter.lifecycle(), PlaybackLifecycle::Playing);

        let lifecycle_events = lifecycle_events(&mut adapter);
        assert_eq!(
            lifecycle_events,
            vec![
                PlaybackLifecycle::Loading,
                PlaybackLifecycle::Ready,
                PlaybackLifecycle::Playing
            ]
        );

        let outcome = adapter
            .execute(&envelope(3, PlaybackCommand::Unload), 0)
            .expect("unload runs");
        assert_eq!(outcome, CommandOutcome::Applied);
        assert_eq!(adapter.lifecycle(), PlaybackLifecycle::Idle);
        assert_eq!(adapter.loaded_media(), None);
    }

    #[test]
    fn libmpv_adapter_rejects_stale_generation_and_url_sources() {
        let mut adapter = LibMpvAdapter::new(FakePlayer::default(), || 0);
        let outcome = adapter
            .execute(
                &envelope(
                    1,
                    PlaybackCommand::Load {
                        media: MediaId::new("yt"),
                        source: MediaSource::Url {
                            url: "https://example.com".into(),
                        },
                    },
                ),
                0,
            )
            .expect("checked");
        assert_eq!(outcome, CommandOutcome::Rejected);

        let outcome = adapter
            .execute(&envelope(2, PlaybackCommand::Play), 5)
            .expect("checked");
        assert_eq!(outcome, CommandOutcome::Superseded);
    }

    #[test]
    fn remote_adapter_is_honest_while_unplumbed() {
        let mut adapter = RemoteAdapter::new(AdapterKind::SafariCompanion, || 0);
        assert_eq!(adapter.lifecycle(), PlaybackLifecycle::Disconnected);
        let error = adapter
            .execute(&envelope(1, PlaybackCommand::Play), 0)
            .expect_err("no sink installed");
        assert!(matches!(
            error,
            PlaybackContractError::Unsupported {
                adapter: AdapterKind::SafariCompanion,
                operation: "play"
            }
        ));
        match adapter.drain().pop().map(|e| e.kind) {
            Some(PlaybackEventKind::CommandFinished { outcome, .. }) => {
                assert_eq!(outcome, CommandOutcome::Unsupported)
            }
            other => panic!("expected CommandFinished, got {other:?}"),
        }
    }

    #[test]
    fn remote_adapter_forwards_commands_once_connected_and_reports_disconnect() {
        let mut adapter = RemoteAdapter::new(AdapterKind::YoutubeEmbed, || 0);
        adapter.connect(|envelope| match envelope.command {
            PlaybackCommand::Pause => CommandOutcome::Applied,
            _ => CommandOutcome::Rejected,
        });
        assert_eq!(adapter.lifecycle(), PlaybackLifecycle::Idle);

        let outcome = adapter
            .execute(&envelope(1, PlaybackCommand::Pause), 0)
            .expect("connected");
        assert_eq!(outcome, CommandOutcome::Applied);

        adapter.mark_disconnected(PlaybackFailure::disconnected());
        assert_eq!(adapter.lifecycle(), PlaybackLifecycle::Disconnected);
        let error = adapter
            .execute(&envelope(2, PlaybackCommand::Pause), 0)
            .expect_err("sink dropped on disconnect");
        assert!(matches!(error, PlaybackContractError::Unsupported { .. }));
        assert!(!adapter.capabilities().is_empty());
    }

    #[test]
    fn player_errors_map_to_normalized_failures() {
        let unavailable = failure_from_player_error(&PlayerError::LibMpvUnavailable);
        assert_eq!(
            unavailable.code,
            super::super::contract::FAILURE_PLAYER_UNAVAILABLE
        );
        assert!(!unavailable.retryable);

        let not_ready = failure_from_player_error(&PlayerError::NotReady);
        assert_eq!(
            not_ready.code,
            super::super::contract::FAILURE_PLAYER_NOT_READY
        );
        assert!(not_ready.retryable);

        let codec = failure_from_player_error(&PlayerError::UnsupportedCodec {
            codec: "h265".into(),
        });
        assert_eq!(
            codec.code,
            super::super::contract::FAILURE_UNSUPPORTED_CODEC
        );
    }
}
