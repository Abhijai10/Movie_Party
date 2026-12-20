//! One RoomPlayback owns the live adapter and command receipts for one room.
//! It executes decisions, but LocalSyncCoordinator still owns the room clock
//! and canonical operations. Room creation stages a route before its player is
//! attached; a staged route advertises no playback capabilities. True remote
//! success is an observed terminal outcome, not a transport enqueue.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
const MAX_PENDING_COMMANDS: usize = 32;
const MAX_CANONICAL_OPERATIONS: usize = 64;
const COMMAND_DEADLINE: Duration = Duration::from_secs(30);

/// Local receipt: a transport never infers its identity from queue order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AdapterReceipt {
    pub id: CommandId,
    pub generation: u64,
}

impl From<&CommandEnvelope> for AdapterReceipt {
    fn from(command: &CommandEnvelope) -> Self {
        Self {
            id: command.id,
            generation: command.generation,
        }
    }
}

struct AwaitingCommand {
    envelope: CommandEnvelope,
    accepted_at: Instant,
}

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
    pending: Vec<AwaitingCommand>,
    // A host operation is one intent even if a presenter is replaced. The
    // exact current room/operation is checked before reaching this bounded ledger.
    canonical_operations: VecDeque<String>,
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
            canonical_operations: VecDeque::new(),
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
        if self.route.is_some() && self.backend.is_none() {
            PlaybackLifecycle::Loading
        } else {
            self.session.lifecycle()
        }
    }

    pub(crate) fn has_active_adapter(&self) -> bool {
        self.backend.is_some()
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
    pub fn stage_route(&mut self, route: PlaybackRoute) {
        if self.route == Some(route) && self.backend.is_none() {
            return;
        }
        self.retire_pending(CommandOutcome::Superseded);
        self.session.replace_player();
        self.backend = None;
        self.route = Some(route);
        self.events.clear();
        self.last_failure = None;
        self.last_outcome = None;
        self.position_ms = 0;
        self.duration_ms = None;
        self.adopt_default_media();
    }

    /// Room ended / left: drop the player and every in-flight answer.
    pub fn detach(&mut self) {
        self.retire_pending(CommandOutcome::Cancelled);
        self.session.replace_player();
        self.backend = None;
        self.route = None;
        self.canonical_operations.clear();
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
        self.dispatch_with_receipt(command)
            .map(|(outcome, _)| outcome)
    }

    pub(crate) fn dispatch_with_receipt(
        &mut self,
        command: PlaybackCommand,
    ) -> Result<(CommandOutcome, Option<AdapterReceipt>), PlaybackContractError> {
        self.expire_pending();
        if self.pending.len() >= MAX_PENDING_COMMANDS {
            return Err(PlaybackContractError::QueueFull);
        }
        self.adopt_default_media();
        let Some(backend) = self.backend.as_mut() else {
            self.last_outcome = Some(CommandOutcome::Unsupported);
            return Ok((CommandOutcome::Unsupported, None));
        };
        let (envelope, outcome) = self.session.dispatch_capturing(backend, command)?;
        self.last_outcome = Some(outcome);
        let receipt = outcome.is_pending().then(|| {
            let receipt = AdapterReceipt::from(&envelope);
            self.pending.push(AwaitingCommand {
                envelope,
                accepted_at: Instant::now(),
            });
            receipt
        });
        self.ingest();
        Ok((outcome, receipt))
    }

    pub(crate) fn has_dispatched_operation(&self, operation: &str) -> bool {
        self.canonical_operations.iter().any(|id| id == operation)
    }

    /// Claim one committed host intent before any remote side effect is launched.
    pub(crate) fn claim_operation(&mut self, operation: &str) -> bool {
        if self.has_dispatched_operation(operation) {
            return false;
        }
        if self.canonical_operations.len() == MAX_CANONICAL_OPERATIONS {
            self.canonical_operations.pop_front();
        }
        self.canonical_operations.push_back(operation.to_owned());
        true
    }

    pub(crate) fn is_pending(&self, receipt: AdapterReceipt) -> bool {
        receipt.generation == self.generation()
            && self.pending.iter().any(|pending| {
                AdapterReceipt::from(&pending.envelope) == receipt
                    && pending.accepted_at.elapsed() < COMMAND_DEADLINE
            })
    }

    /// One owned managed handle serializes ordinary effects. Multiple queued
    /// tasks may wake in any order; only the oldest pending receipt may use it.
    pub(crate) fn has_effect_turn(&self, receipt: AdapterReceipt) -> bool {
        self.pending
            .first()
            .is_some_and(|pending| AdapterReceipt::from(&pending.envelope) == receipt)
    }

    pub(crate) fn finish_receipt(
        &mut self,
        receipt: AdapterReceipt,
        outcome: CommandOutcome,
    ) -> bool {
        self.expire_pending();
        if receipt.generation != self.generation() || outcome.is_pending() {
            return false;
        }
        let Some(index) = self
            .pending
            .iter()
            .position(|pending| AdapterReceipt::from(&pending.envelope) == receipt)
        else {
            return false;
        };
        let pending = self.pending.remove(index);
        self.complete_envelope(pending.envelope, outcome);
        true
    }

    /// Only the existing synchronous/companion callers that already own a
    /// locally minted command id use this compatibility boundary.
    pub fn finish(&mut self, command: CommandId, outcome: CommandOutcome) -> bool {
        self.finish_receipt(
            AdapterReceipt {
                id: command,
                generation: self.generation(),
            },
            outcome,
        )
    }

    fn complete_envelope(&mut self, envelope: CommandEnvelope, outcome: CommandOutcome) {
        if let Some(PlaybackBackend::Remote(adapter)) = self.backend.as_mut() {
            adapter.finish(&envelope, outcome);
        }
        self.last_outcome = Some(outcome);
        self.ingest();
    }

    pub(crate) fn expire_pending(&mut self) {
        while self
            .pending
            .first()
            .is_some_and(|next| next.accepted_at.elapsed() >= COMMAND_DEADLINE)
        {
            let pending = self.pending.remove(0);
            self.complete_envelope(pending.envelope, CommandOutcome::TimedOut);
        }
    }

    pub(crate) fn cancel_pending(&mut self) {
        self.retire_pending(CommandOutcome::Cancelled);
    }

    fn retire_pending(&mut self, outcome: CommandOutcome) {
        for pending in std::mem::take(&mut self.pending) {
            self.complete_envelope(pending.envelope, outcome);
        }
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
    /// is installed or staged; the caller exposes an explicit unattached view.
    pub fn view(
        &self,
        playback_rate: f32,
        position_ms: u64,
        duration_ms: Option<u64>,
    ) -> Option<PlaybackView> {
        let route = self.route?;
        let adapter = route.adapter();
        let installed = self.backend.is_some();
        let capabilities = if installed {
            registry::capabilities_for(adapter)
        } else {
            super::contract::CapabilitySet::default()
        };
        Some(PlaybackView {
            adapter,
            lifecycle: self.lifecycle(),
            media: self.media.clone(),
            position_ms,
            duration_ms,
            playback_rate,
            capabilities: capabilities.clone(),
            error: self
                .last_failure
                .as_ref()
                .map(|failure| failure.message.clone()),
            limitation: crate::sync::policy::SyncCapabilities::from_capability_set(&capabilities)
                .limitation_summary()
                .map(str::to_string),
        })
    }

    fn replace(&mut self, route: PlaybackRoute, backend: PlaybackBackend) {
        self.retire_pending(CommandOutcome::Superseded);
        self.session.replace_player();
        self.backend = Some(backend);
        self.route = Some(route);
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
    fn a1_provider_receipts_are_exact_out_of_order_one_shot_and_generation_bound() {
        let mut playback = RoomPlayback::new();
        playback.install_remote(PlaybackRoute::ManagedChromium, |_| CommandOutcome::Accepted);
        let first = playback
            .dispatch_with_receipt(PlaybackCommand::Play)
            .unwrap()
            .1
            .unwrap();
        let second = playback
            .dispatch_with_receipt(PlaybackCommand::Seek { position_ms: 7_000 })
            .unwrap()
            .1
            .unwrap();
        assert!(playback.has_effect_turn(first));
        assert!(!playback.has_effect_turn(second));
        // A transport such as the browser companion may answer out of order;
        // it retires exactly the reported command, not the pending head.
        assert!(!playback.finish_receipt(second, CommandOutcome::Accepted));
        assert!(playback.finish_receipt(second, CommandOutcome::Applied));
        assert!(playback.is_pending(first));
        assert!(!playback.finish_receipt(second, CommandOutcome::Rejected));
        let foreign = AdapterReceipt {
            generation: first.generation + 1,
            ..first
        };
        assert!(!playback.finish_receipt(foreign, CommandOutcome::Rejected));
        playback.stage_route(PlaybackRoute::YoutubeEmbed);
        assert!(!playback.finish_receipt(first, CommandOutcome::Applied));
        assert_eq!(playback.pending_len(), 0);
        let staged = playback.view(1.0, 0, None).unwrap();
        assert_eq!(staged.lifecycle, PlaybackLifecycle::Loading);
        assert!(staged.capabilities.is_empty());
    }

    #[test]
    fn a1_queue_backpressure_and_deadlines_are_explicit_and_bounded() {
        let mut playback = RoomPlayback::new();
        playback.install_remote(PlaybackRoute::GenericWeb, |_| CommandOutcome::Accepted);
        let first = playback
            .dispatch_with_receipt(PlaybackCommand::Pause)
            .unwrap()
            .1
            .unwrap();
        for _ in 1..MAX_PENDING_COMMANDS {
            assert_eq!(
                playback.dispatch(PlaybackCommand::Play),
                Ok(CommandOutcome::Accepted)
            );
        }
        assert!(matches!(
            playback.dispatch(PlaybackCommand::Pause),
            Err(PlaybackContractError::QueueFull)
        ));
        assert_eq!(playback.pending_len(), MAX_PENDING_COMMANDS);
        let overdue = Instant::now().checked_sub(COMMAND_DEADLINE).unwrap();
        playback.pending[0].accepted_at = overdue;
        assert!(!playback.finish_receipt(first, CommandOutcome::Applied));
        assert_eq!(playback.pending_len(), MAX_PENDING_COMMANDS - 1);
        assert_eq!(playback.last_outcome(), Some(CommandOutcome::TimedOut));
        assert_eq!(
            playback.dispatch(PlaybackCommand::Pause),
            Ok(CommandOutcome::Accepted)
        );
        playback.detach();
        assert_eq!(playback.pending_len(), 0);
    }

    #[test]
    fn a1_deduplication_is_room_scoped_and_bounded_across_adapter_swaps() {
        let mut playback = RoomPlayback::new();
        assert!(playback.claim_operation("accepted-host-intent"));
        playback.stage_route(PlaybackRoute::ManagedChromium);
        assert!(!playback.claim_operation("accepted-host-intent"));
        for index in 1..MAX_CANONICAL_OPERATIONS {
            assert!(playback.claim_operation(&format!("intent-{index}")));
        }
        assert!(!playback.claim_operation("accepted-host-intent"));
        assert!(playback.claim_operation("next-intent"));
        assert_eq!(
            playback.canonical_operations.len(),
            MAX_CANONICAL_OPERATIONS
        );
        playback.detach();
        assert!(playback.claim_operation("next-intent"));
    }

    #[test]
    fn missing_adapter_reports_unsupported_instead_of_pretending() {
        let mut playback = RoomPlayback::new();
        playback.stage_route(PlaybackRoute::ManagedChromium);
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
