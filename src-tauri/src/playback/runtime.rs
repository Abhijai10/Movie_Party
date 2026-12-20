//! Room playback runtime (M3B) — the one place production commands enter the
//! contract.
//!
//! One [`RoomPlayback`] belongs to one room. It owns the live
//! [`PlaybackSession`], the adapter currently installed for that room and a
//! bounded record of the events those adapters produced. The app hands every
//! canonical play/pause/seek to [`RoomPlayback::dispatch`]; nothing else in the
//! runtime calls a player command directly, so an old and a new path can never
//! both drive the same media.
//!
//! Route changes (local file → YouTube, YouTube → generic link, browser
//! relaunch) call [`RoomPlayback::install`], which bumps the session
//! generation. A late callback or provider answer from the previous adapter is
//! therefore stale and cannot mutate the replacement session.
//!
//! Authority: this module holds no clock and no scheduling state. `sync` stays
//! the only synchronization authority; the coordinator here only executes the
//! commands that authority commits (M3A ADR-0006).
//!
//! # Transitional compatibility code (M3B) and when it goes
//!
//! * The snapshot still falls back to `PlaybackView::from_runtime` while a room
//!   has no installed route. Remove the fallback once room creation installs the
//!   route before the first snapshot (M3C), so a room without a route is an
//!   error rather than a normal state.
//! * `RemoteAdapter::record` (generation 0) exists only for adapter tests;
//!   production observers use `record_at`. Delete it when the adapter tests
//!   move to `record_at`, which needs no compatibility shim.
//! * `RoomPlayback::set_route_without_adapter` covers the window between room
//!   creation and browser attachment (the managed Chromium sink is installed on
//!   the first commit). Remove it when the Chrome session is installed together
//!   with the route (M3C).
//! * The YouTube and provider transports still execute their existing command
//!   machinery inside the adapter sink, and report the real answer through
//!   `complete_provider_report`. Remove that indirection when those transports
//!   implement `PlaybackAdapter` directly (native-sink milestone).

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use super::adapter::{PlaybackAdapter, PlaybackBackend, RemoteAdapter, SharedPlayerHandle};
use super::contract::{
    AdapterKind, CommandEnvelope, CommandId, CommandOutcome, MediaId, PlaybackCommand,
    PlaybackContractError, PlaybackEvent, PlaybackEventKind, PlaybackFailure, PlaybackLifecycle,
};
use super::registry;
use super::session::PlaybackSession;
use super::view::PlaybackView;
use crate::media::player::LocalPlayer;

/// Bounded event record kept for diagnostics, the snapshot projection and
/// tests. The session already bounds its own pending queue (MP-050).
pub const MAX_RECORDED_EVENTS: usize = 64;

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_micros() as u64)
        .unwrap_or(0)
}

/// Where a room's media is actually presented. Derived by the runtime from
/// room mode + provider id; the mapping to an [`AdapterKind`] is fixed here so
/// a route can never be silently swapped for another technology.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackRoute {
    Native,
    YoutubeEmbed,
    ManagedChromium,
    GenericWeb,
    Companion,
    SafariCompanion,
}

impl PlaybackRoute {
    pub fn adapter(self) -> AdapterKind {
        match self {
            Self::Native => AdapterKind::NativeLibmpv,
            Self::YoutubeEmbed => AdapterKind::YoutubeEmbed,
            Self::ManagedChromium => AdapterKind::ManagedChromium,
            Self::GenericWeb => AdapterKind::GenericWeb,
            Self::Companion => AdapterKind::CompanionBrowser,
            Self::SafariCompanion => AdapterKind::SafariCompanion,
        }
    }

    /// A companion route is commandable: the extension applies play/pause/seek on
    /// the tab's media element and acks by id, so the coordinator can route a
    /// command there without inventing a second authority. A page that refuses is
    /// reported as a failed command, never as a delivered pause.
    pub fn can_issue_commands(self) -> bool {
        true
    }
}

/// One room's playback runtime.
pub struct RoomPlayback {
    session: PlaybackSession,
    backend: Option<PlaybackBackend>,
    route: Option<PlaybackRoute>,
    /// Commands handed to a transport that answers later. Matching is by
    /// command id *and* generation, so a post-replacement answer is dropped.
    pending: Vec<CommandEnvelope>,
    events: Vec<PlaybackEvent>,
    last_outcome: Option<CommandOutcome>,
    position_ms: u64,
    duration_ms: Option<u64>,
    media: Option<MediaId>,
    last_failure: Option<PlaybackFailure>,
}

impl Default for RoomPlayback {
    fn default() -> Self {
        Self::new()
    }
}

impl RoomPlayback {
    pub fn new() -> Self {
        Self {
            session: PlaybackSession::new(32),
            backend: None,
            route: None,
            pending: Vec::new(),
            events: Vec::new(),
            last_outcome: None,
            position_ms: 0,
            duration_ms: None,
            media: None,
            last_failure: None,
        }
    }

    pub fn route(&self) -> Option<PlaybackRoute> {
        self.route
    }

    pub fn adapter_kind(&self) -> Option<AdapterKind> {
        self.route.map(PlaybackRoute::adapter)
    }

    pub fn lifecycle(&self) -> PlaybackLifecycle {
        self.session.lifecycle()
    }

    pub fn generation(&self) -> u64 {
        self.session.generation()
    }

    pub fn last_outcome(&self) -> Option<CommandOutcome> {
        self.last_outcome
    }

    pub fn last_failure(&self) -> Option<&PlaybackFailure> {
        self.last_failure.as_ref()
    }

    pub fn position_ms(&self) -> u64 {
        self.position_ms
    }

    pub fn duration_ms(&self) -> Option<u64> {
        self.duration_ms
    }

    pub fn recorded_events(&self) -> &[PlaybackEvent] {
        &self.events
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// The room's media identity. The runtime sets it from the room id once the
    /// room exists; until then the route name is used so a seek before the
    /// first observation is still attributed correctly.
    pub fn set_media(&mut self, media: MediaId) {
        self.media = Some(media.clone());
        self.session.adopt_media(media.clone());
        if let Some(PlaybackBackend::Remote(adapter)) = self.backend.as_mut() {
            adapter.set_media(Some(media));
        }
    }

    pub fn media(&self) -> Option<&MediaId> {
        self.media.as_ref()
    }

    /// Install the native libmpv adapter over the runtime's live player.
    ///
    /// The handle is the same one the app uses for rendering, volume and
    /// diagnostics; only command issuance moves behind the contract.
    pub fn install_native(&mut self, player: Arc<Mutex<dyn LocalPlayer + Send + Sync>>) {
        if self.route == Some(PlaybackRoute::Native) {
            if let Some(PlaybackBackend::Native(adapter)) = self.backend.as_ref() {
                if adapter.shares_player(&player) {
                    return;
                }
            }
        }
        let adapter = PlaybackBackend::Native(super::adapter::LibMpvAdapter::new(
            SharedPlayerHandle(player),
            now_us,
        ));
        self.replace(PlaybackRoute::Native, adapter);
    }

    /// Install a remote adapter (YouTube embed, managed Chromium, generic web,
    /// companion). The sink is the transport: it must deliver the command
    /// exactly once and answer [`CommandOutcome::Accepted`] when the real
    /// answer arrives later via [`Self::finish`].
    pub fn install_remote(
        &mut self,
        route: PlaybackRoute,
        sink: impl FnMut(&CommandEnvelope) -> CommandOutcome + Send + 'static,
    ) {
        if self.route == Some(route) {
            if let Some(PlaybackBackend::Remote(adapter)) = self.backend.as_mut() {
                adapter.connect(sink);
                return;
            }
        }
        let mut adapter = RemoteAdapter::new(route.adapter(), now_us);
        adapter.connect(sink);
        self.replace(route, PlaybackBackend::Remote(adapter));
    }

    /// Route changed without a new player to install yet (room created, mode
    /// swapped before the browser exists). Any later command answers
    /// `Unsupported` for that route instead of hitting a stale player.
    pub fn set_route_without_adapter(&mut self, route: PlaybackRoute) {
        if self.route == Some(route) {
            return;
        }
        self.session.replace_player();
        self.backend = None;
        self.route = Some(route);
        self.pending.clear();
        self.events.clear();
        self.last_failure = None;
        self.last_outcome = None;
        self.position_ms = 0;
        self.duration_ms = None;
        self.adopt_default_media();
    }

    /// Room ended / left: drop the player and every in-flight answer.
    pub fn detach(&mut self) {
        self.session.replace_player();
        self.backend = None;
        self.route = None;
        self.pending.clear();
        self.events.clear();
        self.last_failure = None;
        self.last_outcome = None;
        self.position_ms = 0;
        self.duration_ms = None;
        self.media = None;
    }

    /// Issue one canonical command to the installed adapter.
    ///
    /// * No adapter for the current route → `Ok(Unsupported)`; the caller
    ///   reports it honestly, nothing is faked.
    /// * The adapter lacks the capability → `Err(Unsupported)` from the
    ///   session (same vocabulary the contract already uses).
    pub fn dispatch(
        &mut self,
        command: PlaybackCommand,
    ) -> Result<CommandOutcome, PlaybackContractError> {
        self.adopt_default_media();
        let Some(backend) = self.backend.as_mut() else {
            self.last_outcome = Some(CommandOutcome::Unsupported);
            return Ok(CommandOutcome::Unsupported);
        };
        let (envelope, outcome) = self.session.dispatch_capturing(backend, command)?;
        self.last_outcome = Some(outcome);
        if outcome.is_pending() {
            self.pending.push(envelope);
            if self.pending.len() > 32 {
                self.pending.remove(0);
            }
        }
        self.ingest();
        Ok(outcome)
    }

    /// Answer a command that a transport accepted earlier.
    ///
    /// Returns `false` when the command belongs to a replaced session; such an
    /// answer is reported as `Superseded` and never reaches the live state.
    pub fn finish(&mut self, command: CommandId, outcome: CommandOutcome) -> bool {
        let Some(index) = self.pending.iter().position(|envelope| {
            envelope.id == command && envelope.generation == self.session.generation()
        }) else {
            return false;
        };
        let envelope = self.pending.remove(index);
        if let Some(PlaybackBackend::Remote(adapter)) = self.backend.as_mut() {
            adapter.finish(&envelope, outcome);
        }
        self.last_outcome = Some(outcome);
        self.ingest();
        true
    }

    /// Answer the oldest outstanding command for the live generation. Provider
    /// and YouTube transports report one canonical commit at a time, so the
    /// report that arrives belongs to the head of the queue.
    pub fn finish_next(&mut self, outcome: CommandOutcome) -> bool {
        let generation = self.session.generation();
        let Some(index) = self
            .pending
            .iter()
            .position(|envelope| envelope.generation == generation)
        else {
            return false;
        };
        let envelope = self.pending.remove(index);
        self.finish(envelope.id, outcome)
    }

    /// Record an observation a watch/poll worker already produced (position,
    /// duration, buffer, readiness, end-of-media, provider error). Observations
    /// are stamped with the live generation, so a worker holding an old route
    /// cannot mutate a replacement session.
    pub fn observe(&mut self, kind: PlaybackEventKind) {
        let generation = self.session.generation();
        let (kind, generation) = match &kind {
            // A failure is also the application-level error for this route.
            PlaybackEventKind::Failed { failure } => {
                self.last_failure = Some(failure.clone());
                (kind, generation)
            }
            // M3C: a route that reaches Playing again has recovered — the
            // view must not keep reporting a failure that is no longer true
            // (reconnect, temporary media disappearance, ad break ending).
            PlaybackEventKind::Lifecycle {
                state: PlaybackLifecycle::Playing,
            } => {
                self.last_failure = None;
                (kind, generation)
            }
            _ => (kind, generation),
        };
        match self.backend.as_mut() {
            Some(PlaybackBackend::Remote(adapter)) => adapter.record_at(generation, kind),
            Some(PlaybackBackend::Native(_)) => return,
            None => return,
        }
        self.ingest();
    }

    /// Project the live session into the snapshot view. `None` means no route
    /// is installed for this room, so the caller keeps its derived view.
    pub fn view(
        &self,
        playback_rate: f32,
        position_ms: u64,
        duration_ms: Option<u64>,
    ) -> Option<PlaybackView> {
        let route = self.route?;
        let adapter = route.adapter();
        Some(PlaybackView {
            adapter,
            lifecycle: self.session.lifecycle(),
            media: self.media.clone(),
            position_ms,
            duration_ms,
            playback_rate,
            capabilities: registry::capabilities_for(adapter),
            error: self
                .last_failure
                .as_ref()
                .map(|failure| failure.message.clone()),
            limitation: crate::sync::policy::SyncCapabilities::from_capability_set(
                &registry::capabilities_for(adapter),
            )
            .limitation_summary()
            .map(str::to_string),
        })
    }

    fn replace(&mut self, route: PlaybackRoute, backend: PlaybackBackend) {
        self.session.replace_player();
        self.backend = Some(backend);
        self.route = Some(route);
        self.pending.clear();
        self.events.clear();
        self.last_failure = None;
        self.last_outcome = None;
        self.position_ms = 0;
        self.duration_ms = None;
        self.adopt_default_media();
    }

    fn adopt_default_media(&mut self) {
        if self.media.is_none() {
            let route = match self.route {
                Some(PlaybackRoute::Native) => "local",
                Some(PlaybackRoute::YoutubeEmbed) => "youtube",
                Some(PlaybackRoute::ManagedChromium) => "provider",
                Some(PlaybackRoute::GenericWeb) => "generic",
                Some(PlaybackRoute::Companion | PlaybackRoute::SafariCompanion) => "companion",
                None => return,
            };
            let media = MediaId::new(format!("room:{route}"));
            self.media = Some(media.clone());
            self.session.adopt_media(media);
        }
    }

    fn ingest(&mut self) {
        let Some(backend) = self.backend.as_mut() else {
            return;
        };
        let events = backend.drain();
        self.session.ingest(events, backend.kind());
        let _ = backend;
        for event in self.session.drain() {
            match &event.kind {
                PlaybackEventKind::Position { position_ms } => self.position_ms = *position_ms,
                PlaybackEventKind::Duration { duration_ms } => {
                    self.duration_ms = Some(*duration_ms)
                }
                PlaybackEventKind::Failed { failure } => self.last_failure = Some(failure.clone()),
                PlaybackEventKind::CommandFinished { outcome, .. } => {
                    self.last_outcome = Some(*outcome)
                }
                _ => {}
            }
            if self.events.len() >= MAX_RECORDED_EVENTS {
                self.events.remove(0);
            }
            self.events.push(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::player::{PlayerError, PlayerSnapshot, PlayerState};
    use crate::playback::contract::PlaybackFailure;

    struct RecordingPlayer {
        state: PlayerState,
        calls: Arc<Mutex<Vec<String>>>,
        fail_play: bool,
    }

    impl LocalPlayer for RecordingPlayer {
        fn open(&mut self, path: &std::path::Path) -> Result<(), PlayerError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("open:{}", path.display()));
            self.state = PlayerState::Ready;
            Ok(())
        }
        fn play(&mut self) -> Result<(), PlayerError> {
            self.calls.lock().unwrap().push("play".to_string());
            if self.fail_play {
                return Err(PlayerError::NotReady);
            }
            self.state = PlayerState::Playing;
            Ok(())
        }
        fn pause(&mut self) -> Result<(), PlayerError> {
            self.calls.lock().unwrap().push("pause".to_string());
            self.state = PlayerState::Paused;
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
        fn set_playback_rate(&mut self, rate: f32) -> Result<(), PlayerError> {
            self.calls.lock().unwrap().push(format!("rate:{rate}"));
            Ok(())
        }
        fn snapshot(&self) -> PlayerSnapshot {
            PlayerSnapshot {
                state: self.state,
                position_ms: 0,
                duration_ms: Some(6_000_000),
                volume: 1.0,
                playback_rate: 1.0,
                buffered_ahead_ms: Some(0),
                error_message: None,
            }
        }
        fn duration(&self) -> Option<u64> {
            Some(6_000_000)
        }
        fn buffered_ahead_ms(&self) -> Option<u64> {
            Some(0)
        }
        fn error_message(&self) -> Option<String> {
            None
        }
        fn close(&mut self) {
            self.calls.lock().unwrap().push("close".to_string());
        }
    }

    type Calls = Arc<Mutex<Vec<String>>>;
    type PlayerHandle = Arc<Mutex<dyn LocalPlayer + Send + Sync>>;

    fn recording_handle(fail_play: bool) -> (PlayerHandle, Calls) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let player = RecordingPlayer {
            state: PlayerState::Ready,
            calls: calls.clone(),
            fail_play,
        };
        let handle: Arc<Mutex<dyn LocalPlayer + Send + Sync>> = Arc::new(Mutex::new(player));
        (handle, calls)
    }

    #[test]
    fn native_commands_reach_libmpv_exactly_once() {
        let (handle, calls) = recording_handle(false);
        let mut playback = RoomPlayback::new();
        playback.set_media(MediaId::new("room-1"));
        playback.install_native(handle);

        assert_eq!(
            playback.dispatch(PlaybackCommand::Play),
            Ok(CommandOutcome::Applied)
        );
        assert_eq!(
            playback.dispatch(PlaybackCommand::Pause),
            Ok(CommandOutcome::Applied)
        );
        assert_eq!(
            playback.dispatch(PlaybackCommand::Seek {
                position_ms: 42_000
            }),
            Ok(CommandOutcome::Applied)
        );
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                "play".to_string(),
                "pause".to_string(),
                "seek:42000".to_string()
            ]
        );
    }

    #[test]
    fn installing_a_replacement_native_player_rebinds_commands_to_it() {
        let (first, first_calls) = recording_handle(false);
        let (second, second_calls) = recording_handle(false);
        let mut playback = RoomPlayback::new();
        playback.set_media(MediaId::new("room-1"));
        playback.install_native(first);

        playback.install_native(second);
        assert_eq!(
            playback.dispatch(PlaybackCommand::Play),
            Ok(CommandOutcome::Applied)
        );
        assert_eq!(
            playback.dispatch(PlaybackCommand::Seek { position_ms: 1_300 }),
            Ok(CommandOutcome::Applied)
        );
        assert!(
            first_calls.lock().unwrap().is_empty(),
            "the replaced player must not receive new commands"
        );
        assert_eq!(
            *second_calls.lock().unwrap(),
            vec!["play".to_string(), "seek:1300".to_string()]
        );
    }

    #[test]
    fn native_failure_becomes_a_recorded_failure_and_failed_lifecycle() {
        let (handle, _calls) = recording_handle(true);
        let mut playback = RoomPlayback::new();
        playback.install_native(handle);

        let outcome = playback.dispatch(PlaybackCommand::Play).unwrap();
        assert_eq!(outcome, CommandOutcome::Rejected);
        let failure = playback.last_failure().expect("failure recorded");
        assert_eq!(
            failure.code,
            crate::playback::contract::FAILURE_PLAYER_NOT_READY
        );
        assert!(playback
            .recorded_events()
            .iter()
            .any(|event| matches!(event.kind, PlaybackEventKind::Failed { .. })));
    }

    #[test]
    fn remote_route_accepts_commands_and_late_answers_are_recorded() {
        let delivered: Arc<Mutex<Vec<CommandId>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_log = delivered.clone();
        let mut playback = RoomPlayback::new();
        playback.install_remote(PlaybackRoute::GenericWeb, move |envelope| {
            sink_log.lock().unwrap().push(envelope.id);
            CommandOutcome::Accepted
        });

        assert_eq!(
            playback.dispatch(PlaybackCommand::Play),
            Ok(CommandOutcome::Accepted)
        );
        let command = *delivered.lock().unwrap().first().unwrap();
        assert_eq!(playback.pending_len(), 1);

        assert!(playback.finish(command, CommandOutcome::Applied));
        assert_eq!(playback.pending_len(), 0);
        assert!(playback.recorded_events().iter().any(|event| matches!(
            event.kind,
            PlaybackEventKind::CommandFinished {
                outcome: CommandOutcome::Applied,
                ..
            }
        )));
    }

    #[test]
    fn a_replaced_session_cannot_be_mutated_by_stale_events() {
        let mut playback = RoomPlayback::new();
        let seen: Arc<Mutex<Vec<(u64, CommandId)>>> = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        playback.install_remote(PlaybackRoute::YoutubeEmbed, move |envelope| {
            log.lock().unwrap().push((envelope.generation, envelope.id));
            CommandOutcome::Accepted
        });
        playback.dispatch(PlaybackCommand::Play).unwrap();
        let (old_generation, old_command) = seen.lock().unwrap()[0];

        // Room switches to a generic link: the generation moves on.
        playback.install_remote(PlaybackRoute::GenericWeb, |_| CommandOutcome::Accepted);
        assert!(playback.generation() > old_generation);

        assert!(!playback.finish(old_command, CommandOutcome::Applied));
        assert!(!playback.recorded_events().iter().any(|event| matches!(
            event.kind,
            PlaybackEventKind::CommandFinished {
                command,
                ..
            } if command == old_command
        )));
    }

    #[test]
    fn observations_are_stamped_with_the_live_generation() {
        let mut playback = RoomPlayback::new();
        playback.install_remote(PlaybackRoute::ManagedChromium, |_| CommandOutcome::Accepted);
        playback.observe(PlaybackEventKind::Position { position_ms: 1_500 });
        playback.observe(PlaybackEventKind::Duration {
            duration_ms: 5_400_000,
        });

        assert_eq!(playback.position_ms(), 1_500);
        assert_eq!(playback.duration_ms(), Some(5_400_000));
        assert!(playback
            .recorded_events()
            .iter()
            .all(|event| event.generation == playback.generation()));
    }

    #[test]
    fn missing_adapter_reports_unsupported_instead_of_pretending() {
        let mut playback = RoomPlayback::new();
        playback.set_route_without_adapter(PlaybackRoute::ManagedChromium);
        assert_eq!(
            playback.dispatch(PlaybackCommand::Play),
            Ok(CommandOutcome::Unsupported)
        );
        assert!(playback.last_outcome() == Some(CommandOutcome::Unsupported));
    }

    #[test]
    fn unsupported_capability_is_an_explicit_error() {
        let mut playback = RoomPlayback::new();
        playback.install_remote(PlaybackRoute::Companion, |_| CommandOutcome::Accepted);
        // The companion now plays, pauses and seeks; a rate change it cannot do
        // must still be an error rather than a silent success.
        let error = playback
            .dispatch(PlaybackCommand::SetRate { rate: 1.5 })
            .expect_err("companion cannot change rate");
        assert!(matches!(
            error,
            PlaybackContractError::Unsupported {
                adapter: AdapterKind::CompanionBrowser,
                ..
            }
        ));
    }

    #[test]
    fn a_companion_route_reaches_its_sink() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = seen.clone();
        let mut playback = RoomPlayback::new();
        playback.install_remote(PlaybackRoute::Companion, move |envelope| {
            recorded.lock().unwrap().push(envelope.command.clone());
            CommandOutcome::Accepted
        });
        for command in [
            PlaybackCommand::Pause,
            PlaybackCommand::Seek {
                position_ms: 42_000,
            },
            PlaybackCommand::Play,
        ] {
            assert_eq!(
                playback.dispatch(command.clone()),
                Ok(CommandOutcome::Accepted),
                "{command:?} never reached the page's sink"
            );
        }
        assert_eq!(
            seen.lock().unwrap().clone(),
            vec![
                PlaybackCommand::Pause,
                PlaybackCommand::Seek {
                    position_ms: 42_000
                },
                PlaybackCommand::Play
            ],
            "the coordinator must hand the page the command it decided on"
        );
    }

    #[test]
    fn provider_failure_propagates_through_the_view() {
        let mut playback = RoomPlayback::new();
        playback.install_remote(PlaybackRoute::GenericWeb, |_| CommandOutcome::Accepted);
        playback.observe(PlaybackEventKind::Failed {
            failure: PlaybackFailure::new(
                "MP-PROVIDER-003",
                "no playable media is open in the provider",
                true,
            ),
        });
        let view = playback
            .view(1.0, 0, None)
            .expect("view for installed route");
        assert_eq!(view.adapter, AdapterKind::GenericWeb);
        assert_eq!(
            view.error.as_deref(),
            Some("no playable media is open in the provider")
        );
    }

    #[test]
    fn every_supported_source_receives_the_canonical_commands() {
        // The same canonical commands must reach every source through the one
        // contract — no adapter gets a private shortcut, and no adapter is
        // silently skipped because it lacks a subscription provider id.
        let canonical = [
            PlaybackCommand::Play,
            PlaybackCommand::Pause,
            PlaybackCommand::Seek {
                position_ms: 42_000,
            },
        ];

        // Native: the decoder sees them exactly once, in order.
        let (handle, calls) = recording_handle(false);
        let mut native = RoomPlayback::new();
        native.install_native(handle);
        for command in &canonical {
            assert_eq!(
                native.dispatch(command.clone()),
                Ok(CommandOutcome::Applied),
                "native must apply {command:?}"
            );
        }
        assert_eq!(
            native.dispatch(PlaybackCommand::SetRate { rate: 0.97 }),
            Ok(CommandOutcome::Applied)
        );
        assert_eq!(
            *calls.lock().unwrap(),
            vec!["play", "pause", "seek:42000", "rate:0.97"]
        );

        // Remote sources: each sink receives the same commands, in order.
        for route in [
            PlaybackRoute::YoutubeEmbed,
            PlaybackRoute::ManagedChromium,
            PlaybackRoute::GenericWeb,
        ] {
            let seen: Arc<Mutex<Vec<PlaybackCommand>>> = Arc::new(Mutex::new(Vec::new()));
            let log = seen.clone();
            let mut playback = RoomPlayback::new();
            playback.install_remote(route, move |envelope| {
                log.lock().unwrap().push(envelope.command.clone());
                CommandOutcome::Accepted
            });
            for command in &canonical {
                assert_eq!(
                    playback.dispatch(command.clone()),
                    Ok(CommandOutcome::Accepted),
                    "{route:?} must accept {command:?}"
                );
            }
            assert_eq!(*seen.lock().unwrap(), canonical.to_vec());
        }
    }

    #[test]
    fn a_command_a_source_cannot_do_is_reported_and_never_sent() {
        // Managed Chromium injects seeks but has never had an injected rate
        // stick: the contract must say Unsupported instead of pretending, and
        // the sink must not receive the command.
        let seen: Arc<Mutex<Vec<PlaybackCommand>>> = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let mut playback = RoomPlayback::new();
        playback.install_remote(PlaybackRoute::ManagedChromium, move |envelope| {
            log.lock().unwrap().push(envelope.command.clone());
            CommandOutcome::Accepted
        });
        let error = playback
            .dispatch(PlaybackCommand::SetRate { rate: 0.97 })
            .expect_err("managed Chromium cannot set the rate");
        assert!(matches!(
            error,
            PlaybackContractError::Unsupported {
                adapter: AdapterKind::ManagedChromium,
                ..
            }
        ));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn repeated_commands_are_delivered_once_each() {
        let seen: Arc<Mutex<Vec<CommandId>>> = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let mut playback = RoomPlayback::new();
        playback.install_remote(PlaybackRoute::ManagedChromium, move |envelope| {
            log.lock().unwrap().push(envelope.id);
            CommandOutcome::Accepted
        });
        for _ in 0..5 {
            assert_eq!(
                playback.dispatch(PlaybackCommand::Pause),
                Ok(CommandOutcome::Accepted)
            );
        }
        let ids = seen.lock().unwrap().clone();
        assert_eq!(ids.len(), 5, "five dispatches, five deliveries");
        assert_eq!(playback.pending_len(), 5);
        for (index, id) in ids.iter().enumerate() {
            assert!(
                !ids[..index].contains(id),
                "each dispatch must carry its own command id"
            );
            assert!(playback.finish(*id, CommandOutcome::Applied));
            assert!(
                !playback.finish(*id, CommandOutcome::Applied),
                "an answer settles exactly once"
            );
        }
        assert_eq!(playback.pending_len(), 0);
    }

    #[test]
    fn out_of_order_answers_settle_without_duplicates() {
        let seen: Arc<Mutex<Vec<CommandId>>> = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let mut playback = RoomPlayback::new();
        playback.install_remote(PlaybackRoute::YoutubeEmbed, move |envelope| {
            log.lock().unwrap().push(envelope.id);
            CommandOutcome::Accepted
        });
        playback.dispatch(PlaybackCommand::Play).unwrap();
        playback
            .dispatch(PlaybackCommand::Seek { position_ms: 9_000 })
            .unwrap();
        let ids = seen.lock().unwrap().clone();

        // The seek's answer arrives before the play's.
        assert!(playback.finish(ids[1], CommandOutcome::Applied));
        assert!(playback.finish(ids[0], CommandOutcome::Applied));
        assert_eq!(playback.pending_len(), 0);
        let outcomes: Vec<CommandOutcome> = playback
            .recorded_events()
            .iter()
            .filter_map(|event| match event.kind {
                PlaybackEventKind::CommandFinished { outcome, .. } => Some(outcome),
                _ => None,
            })
            .collect();
        // Each remote command records a delivery receipt (`Accepted`) and then
        // exactly one final answer — no duplicates, no missing settle.
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| **outcome == CommandOutcome::Accepted)
                .count(),
            2,
            "one delivery receipt per command"
        );
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| **outcome == CommandOutcome::Applied)
                .count(),
            2,
            "both answers are recorded exactly once"
        );
    }

    #[test]
    fn teardown_drops_pending_answers_and_the_next_route_still_works() {
        let mut playback = RoomPlayback::new();
        let seen: Arc<Mutex<Vec<CommandId>>> = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        playback.install_remote(PlaybackRoute::YoutubeEmbed, move |envelope| {
            log.lock().unwrap().push(envelope.id);
            CommandOutcome::Accepted
        });
        playback.dispatch(PlaybackCommand::Play).unwrap();
        let in_flight = seen.lock().unwrap()[0];

        playback.detach();
        assert!(playback.view(1.0, 0, None).is_none(), "route is gone");
        assert_eq!(playback.pending_len(), 0, "no answer may outlive the room");
        assert!(
            !playback.finish(in_flight, CommandOutcome::Applied),
            "a torn-down session must reject its own stale answer"
        );

        // A second movie installs a fresh route; commands work again.
        playback.install_remote(PlaybackRoute::GenericWeb, |_| CommandOutcome::Accepted);
        assert_eq!(
            playback.dispatch(PlaybackCommand::Play),
            Ok(CommandOutcome::Accepted)
        );
        assert!(playback.view(1.0, 0, None).is_some());
    }

    #[test]
    fn a_recovered_route_clears_the_previous_failure() {
        let mut playback = RoomPlayback::new();
        playback.install_remote(PlaybackRoute::GenericWeb, |_| CommandOutcome::Accepted);
        playback.observe(PlaybackEventKind::Failed {
            failure: PlaybackFailure::new("MP-PROVIDER-004", "the provider browser crashed", true),
        });
        assert!(playback.view(1.0, 0, None).expect("view").error.is_some());

        playback.observe(PlaybackEventKind::Lifecycle {
            state: PlaybackLifecycle::Playing,
        });
        assert_eq!(
            playback.view(1.0, 0, None).expect("view").error,
            None,
            "recovery must clear the stale error, not leave it in the view"
        );
    }
}
