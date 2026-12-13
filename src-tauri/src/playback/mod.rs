//! Unified playback abstraction (M3A).
//!
//! * `contract` — the normalized vocabulary: lifecycle, commands, events,
//!   capabilities, media identity. Serde wire shapes are pinned by tests.
//! * `adapter` — one adapter per playback technology; libmpv wraps the
//!   existing `LocalPlayer`, the rest are remote surfaces.
//! * `registry` — capability matrix per adapter and the runtime-string
//!   mapping; owns the live adapter set.
//! * `session` — generation-guarded dispatch that the existing Rust sync
//!   coordinator will consume in M3B/M3C. This is NOT a second sync system:
//!   it has no clock, no drift model and no authority over timing.

pub mod adapter;
pub mod advanced;
pub mod commands;
pub mod contract;
pub mod measure;
pub mod pip;
pub mod registry;
pub mod rendition;
pub mod runtime;
pub mod session;
pub mod subtitles;
pub mod view;

pub use adapter::{
    failure_from_player_error, LibMpvAdapter, PlaybackAdapter, PlaybackBackend, RemoteAdapter,
    SharedPlayerHandle,
};
pub use contract::{
    AdapterKind, CapabilitySet, CommandEnvelope, CommandId, CommandOutcome, MediaId, MediaSource,
    PlaybackCapability, PlaybackCommand, PlaybackContractError, PlaybackEvent, PlaybackEventKind,
    PlaybackFailure, PlaybackLifecycle, SeekableRange,
};
pub use registry::{
    adapter_for_runtime, capabilities_for, descriptor, descriptors, AdapterAvailability,
    AdapterDescriptor, AdapterRegistry,
};
pub use session::{PlaybackSession, MAX_PENDING_EVENTS};
pub use view::PlaybackView;
