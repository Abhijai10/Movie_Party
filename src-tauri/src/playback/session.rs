//! Playback session: the one place a command generation is enforced and
//! stale callbacks are dropped.
//!
//! A session binds one media identity to one adapter at a time. It does NOT
//! decide *when* play/pause/seek happen — the existing Rust sync coordinator
//! (`crate::sync`, driven from `app_runtime`) keeps that authority. The
//! session exists so the coordinator gets exactly-once, generation-checked
//! semantics per player instead of raw handles:
//!
//! * every command gets a fresh [`CommandId`] and the session's generation;
//! * a player replacement bumps the generation, so late events from the old
//!   player are recognized and dropped;
//! * duplicate lifecycle events collapse (the second is dropped, not
//!   re-emitted to the coordinator);
//! * an operation the adapter did not advertise is an explicit `Unsupported`
//!   error, never a silent no-op.
//!
//! This is scaffolding for M3B/M3C: the coordinator keeps running through
//! its existing snapshot path until the adapters are wired one by one.

use super::adapter::PlaybackAdapter;
use super::contract::{
    AdapterKind, CommandEnvelope, CommandId, CommandOutcome, MediaId, MediaSource, PlaybackCommand,
    PlaybackContractError, PlaybackEvent, PlaybackEventKind, PlaybackLifecycle,
};

/// Fixed bound on events buffered per session before the coordinator drains.
/// A wedged adapter cannot grow memory without limit (MP-050 lesson).
pub const MAX_PENDING_EVENTS: usize = 256;

/// One playing media on one adapter, generation-guarded.
pub struct PlaybackSession {
    generation: u64,
    media: Option<MediaId>,
    lifecycle: PlaybackLifecycle,
    next_command_id: u64,
    pending: Vec<PlaybackEvent>,
    max_pending: usize,
    /// Result of the most recent command, for the snapshot/diagnostics.
    last_outcome: Option<CommandOutcome>,
}

impl Default for PlaybackSession {
    fn default() -> Self {
        Self::new(MAX_PENDING_EVENTS)
    }
}

impl PlaybackSession {
    pub fn new(max_pending: usize) -> Self {
        Self {
            generation: 0,
            media: None,
            lifecycle: PlaybackLifecycle::Idle,
            next_command_id: 0,
            pending: Vec::new(),
            max_pending: max_pending.max(1),
            last_outcome: None,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn lifecycle(&self) -> PlaybackLifecycle {
        self.lifecycle
    }

    pub fn media(&self) -> Option<&MediaId> {
        self.media.as_ref()
    }

    pub fn last_outcome(&self) -> Option<CommandOutcome> {
        self.last_outcome
    }

    /// Start (or replace) the media on this session. Replacement bumps the
    /// generation so in-flight commands from the previous player become
    /// stale and their late events are dropped.
    pub fn begin(&mut self, media: MediaId, source: MediaSource) -> CommandEnvelope {
        self.generation += 1;
        self.media = Some(media);
        self.lifecycle = PlaybackLifecycle::Idle;
        self.envelope(PlaybackCommand::Load {
            media: self.media.clone().expect("just set"),
            source,
        })
    }

    /// Swap the adapter behind the same media (route change, browser
    /// relaunch). The generation bump makes every in-flight command and late
    /// callback from the previous adapter stale, so a replaced player can
    /// never mutate this session. The media identity is kept.
    pub fn replace_player(&mut self) {
        self.generation += 1;
        self.lifecycle = PlaybackLifecycle::Idle;
        self.last_outcome = None;
    }

    /// Adopt a media identity without starting a session or bumping the
    /// generation. The runtime does this once per room so a `Seek` is
    /// accepted before the first `Load` reaches the adapter.
    pub fn adopt_media(&mut self, media: MediaId) {
        self.media = Some(media);
    }

    /// Wrap a command in a fresh, generation-stamped envelope.
    pub fn envelope(&mut self, command: PlaybackCommand) -> CommandEnvelope {
        self.next_command_id = self.next_command_id.wrapping_add(1);
        CommandEnvelope {
            id: CommandId(self.next_command_id),
            generation: self.generation,
            issued_at_host_mono_us: 0,
            command,
        }
    }

    /// Capability gate, generation stamp, adapter execution and event ingest
    /// in one call. This is what the coordinator uses once M3B wires it.
    pub fn dispatch(
        &mut self,
        adapter: &mut dyn PlaybackAdapter,
        command: PlaybackCommand,
    ) -> Result<CommandOutcome, PlaybackContractError> {
        self.dispatch_capturing(adapter, command)
            .map(|(_, outcome)| outcome)
    }

    /// Same as [`Self::dispatch`], but also returns the envelope it issued so
    /// the caller can match a late transport answer to this exact command.
    pub fn dispatch_capturing(
        &mut self,
        adapter: &mut dyn PlaybackAdapter,
        command: PlaybackCommand,
    ) -> Result<(CommandEnvelope, CommandOutcome), PlaybackContractError> {
        if !adapter.capabilities().supports(command.capability()) {
            return Err(PlaybackContractError::Unsupported {
                adapter: adapter.kind(),
                operation: command.operation(),
            });
        }
        if matches!(command, PlaybackCommand::Seek { .. }) && self.media.is_none() {
            return Err(PlaybackContractError::NoMedia);
        }
        let envelope = self.envelope(command);
        let outcome = adapter.execute(&envelope, self.generation)?;
        self.last_outcome = Some(outcome);
        self.ingest(adapter.drain(), adapter.kind());
        Ok((envelope, outcome))
    }

    /// Feed an outcome the caller obtained directly (tests, or a transport
    /// that answers asynchronously). Stale-generation answers are dropped.
    pub fn apply_outcome(
        &mut self,
        envelope: &CommandEnvelope,
        outcome: CommandOutcome,
        adapter: &mut dyn PlaybackAdapter,
    ) -> Result<CommandOutcome, PlaybackContractError> {
        if envelope.is_stale_for(self.generation) {
            return Ok(CommandOutcome::Superseded);
        }
        self.last_outcome = Some(outcome);
        self.ingest(adapter.drain(), adapter.kind());
        Ok(outcome)
    }

    /// Feed adapter events in, dropping stale-generation, duplicate and
    /// impossible lifecycle events. Returns the number of events kept.
    pub fn ingest(
        &mut self,
        events: impl IntoIterator<Item = PlaybackEvent>,
        adapter: AdapterKind,
    ) -> usize {
        let mut kept = 0;
        for mut event in events {
            // A callback from a replaced player is never authoritative.
            if event.generation != self.generation {
                continue;
            }
            if let PlaybackEventKind::Lifecycle { state } = event.kind {
                if state == self.lifecycle || !self.lifecycle.can_transition_to(state) {
                    continue;
                }
                self.lifecycle = state;
            }
            if let PlaybackEventKind::MediaLoaded { media } = &event.kind {
                self.media = Some(media.clone());
            }
            event.adapter = adapter;
            self.push_event(event);
            kept += 1;
        }
        kept
    }

    /// Unload through the adapter and end the session. The media identity
    /// stays available for the last snapshot.
    pub fn end(&mut self, adapter: &mut dyn PlaybackAdapter) -> CommandEnvelope {
        let envelope = self.envelope(PlaybackCommand::Unload);
        let _ = adapter.execute(&envelope, self.generation);
        let _ = self.ingest(adapter.drain(), adapter.kind());
        self.lifecycle = PlaybackLifecycle::Idle;
        envelope
    }

    fn push_event(&mut self, event: PlaybackEvent) {
        if self.pending.len() >= self.max_pending {
            self.pending.remove(0);
        }
        self.pending.push(event);
    }

    /// Take everything the coordinator has not seen yet.
    pub fn drain(&mut self) -> Vec<PlaybackEvent> {
        std::mem::take(&mut self.pending)
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::player::{LocalPlayer, PlayerError, PlayerSnapshot, PlayerState};
    use crate::playback::adapter::{LibMpvAdapter, RemoteAdapter};
    use crate::playback::contract::PlaybackCapability;

    struct FakePlayer {
        state: PlayerState,
        closed: bool,
    }

    impl Default for FakePlayer {
        fn default() -> Self {
            Self {
                state: PlayerState::Stopped,
                closed: false,
            }
        }
    }

    impl LocalPlayer for FakePlayer {
        fn open(&mut self, _path: &std::path::Path) -> Result<(), PlayerError> {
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
            PlayerSnapshot {
                state: self.state,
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

    fn local_source() -> MediaSource {
        MediaSource::LocalFile {
            path: "/tmp/movie.mkv".into(),
        }
    }

    #[test]
    fn begin_bumps_generation_and_marks_media() {
        let mut session = PlaybackSession::default();
        assert_eq!(session.generation(), 0);
        let first = session.begin(MediaId::new("movie-1"), local_source());
        assert_eq!(first.generation, 1);
        assert_eq!(session.media().map(MediaId::as_str), Some("movie-1"));

        let second = session.begin(MediaId::new("movie-1"), local_source());
        assert_eq!(second.generation, 2, "replacement bumps generation");
        assert!(
            second.is_stale_for(1),
            "old player sees new commands as stale"
        );
    }

    #[test]
    fn stale_events_and_outcomes_are_dropped() {
        let mut session = PlaybackSession::default();
        let stale = session.envelope(PlaybackCommand::Play);
        session.begin(MediaId::new("movie-2"), local_source());
        let mut adapter = LibMpvAdapter::new(FakePlayer::default(), || 0);
        let outcome = session
            .apply_outcome(&stale, CommandOutcome::Applied, &mut adapter)
            .expect("superseded is not an error");
        assert_eq!(outcome, CommandOutcome::Superseded);

        let old_event = PlaybackEvent::lifecycle(
            AdapterKind::YoutubeEmbed,
            stale.generation,
            None,
            0,
            PlaybackLifecycle::Loading,
        );
        assert_eq!(
            session.ingest(vec![old_event], AdapterKind::YoutubeEmbed),
            0,
            "a callback from the previous player is dropped"
        );
        assert_eq!(session.lifecycle(), PlaybackLifecycle::Idle);
    }

    #[test]
    fn duplicate_lifecycle_events_collapse() {
        let mut session = PlaybackSession::default();
        let event = |state| PlaybackEvent::lifecycle(AdapterKind::YoutubeEmbed, 0, None, 0, state);
        let kept = session.ingest(
            vec![
                event(PlaybackLifecycle::Loading),
                event(PlaybackLifecycle::Loading),
                event(PlaybackLifecycle::Preparing),
            ],
            AdapterKind::YoutubeEmbed,
        );
        assert_eq!(kept, 2, "duplicate Loading is dropped");
        assert_eq!(session.lifecycle(), PlaybackLifecycle::Preparing);
        assert_eq!(session.pending_len(), 2);
    }

    #[test]
    fn impossible_lifecycle_from_adapter_is_dropped() {
        let mut session = PlaybackSession::default();
        let kept = session.ingest(
            vec![PlaybackEvent::lifecycle(
                AdapterKind::ManagedChromium,
                0,
                None,
                0,
                PlaybackLifecycle::Playing,
            )],
            AdapterKind::ManagedChromium,
        );
        assert_eq!(kept, 0, "Idle -> Playing must never be ingested");
        assert_eq!(session.lifecycle(), PlaybackLifecycle::Idle);
    }

    #[test]
    fn event_ring_is_bounded() {
        let mut session = PlaybackSession::new(4);
        for i in 0..10u64 {
            session.ingest(
                vec![PlaybackEvent::new(
                    AdapterKind::GenericWeb,
                    0,
                    None,
                    i,
                    PlaybackEventKind::Position {
                        position_ms: i * 100,
                    },
                )],
                AdapterKind::GenericWeb,
            );
        }
        assert_eq!(session.pending_len(), 4);
        let drained = session.drain();
        assert_eq!(drained.len(), 4);
        assert_eq!(
            drained[0].kind,
            PlaybackEventKind::Position { position_ms: 600 }
        );
        assert_eq!(session.pending_len(), 0);
    }

    #[test]
    fn dispatch_gates_unsupported_commands_explicitly() {
        let mut session = PlaybackSession::default();
        let _ = session.begin(MediaId::new("movie-1"), local_source());
        let mut adapter = RemoteAdapter::new(AdapterKind::SafariCompanion, || 0);
        assert!(!adapter.capabilities().supports(PlaybackCapability::SetRate));
        let error = session
            .dispatch(&mut adapter, PlaybackCommand::SetRate { rate: 1.5 })
            .expect_err("safari advertises no rate control");
        assert!(matches!(
            error,
            PlaybackContractError::Unsupported {
                adapter: AdapterKind::SafariCompanion,
                operation: "setRate"
            }
        ));
        assert_eq!(session.last_outcome(), None);
    }

    #[test]
    fn dispatch_requires_media_for_seek() {
        let mut session = PlaybackSession::default();
        let mut adapter = LibMpvAdapter::new(FakePlayer::default(), || 0);
        let error = session
            .dispatch(&mut adapter, PlaybackCommand::Seek { position_ms: 1 })
            .expect_err("nothing loaded");
        assert_eq!(error, PlaybackContractError::NoMedia);
    }

    #[test]
    fn dispatch_records_applied_outcome_and_adapter_lifecycle() {
        let mut session = PlaybackSession::default();
        let load = session.begin(MediaId::new("movie-1"), local_source());
        let mut adapter = LibMpvAdapter::new(FakePlayer::default(), || 0);
        assert_eq!(
            adapter.execute(&load, session.generation()).expect("load"),
            CommandOutcome::Applied
        );
        session.ingest(adapter.drain(), adapter.kind());
        assert_eq!(session.lifecycle(), PlaybackLifecycle::Ready);

        let outcome = session
            .dispatch(&mut adapter, PlaybackCommand::Play)
            .expect("play");
        assert_eq!(outcome, CommandOutcome::Applied);
        assert_eq!(session.lifecycle(), PlaybackLifecycle::Playing);
    }

    #[test]
    fn end_unloads_through_the_adapter_and_resets_lifecycle() {
        let mut session = PlaybackSession::default();
        let _ = session.begin(MediaId::new("movie-1"), local_source());
        let mut adapter = LibMpvAdapter::new(FakePlayer::default(), || 0);
        let _ = session.dispatch(&mut adapter, PlaybackCommand::Play);
        let unload = session.end(&mut adapter);
        assert_eq!(unload.command, PlaybackCommand::Unload);
        assert_eq!(session.lifecycle(), PlaybackLifecycle::Idle);
    }
}
