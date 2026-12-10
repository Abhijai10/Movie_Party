//! Read-only projection of the playback contract into the app snapshot.
//!
//! This is the M3A "observe without rewiring" step: the existing runtime keeps
//! driving players exactly as before, while every snapshot now says which
//! adapter backs the room, what lifecycle that player is in and what it can
//! honestly do. M3B replaces the derivation below with the live
//! [`crate::playback::session::PlaybackSession`] state; nothing else changes.
//!
//! Inputs are primitives on purpose: `app_runtime` and `media::player` each
//! own a player snapshot type, and the contract must not depend on either.

use serde::{Deserialize, Serialize};

use super::contract::{AdapterKind, CapabilitySet, MediaId, PlaybackLifecycle};
use super::registry::{adapter_for_runtime, capabilities_for};

/// Normalized playback state as the frontend sees it (camelCase on the wire).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackView {
    pub adapter: AdapterKind,
    pub lifecycle: PlaybackLifecycle,
    pub media: Option<MediaId>,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub playback_rate: f32,
    pub capabilities: CapabilitySet,
    pub error: Option<String>,
    /// M3C: what the adapter cannot honestly do for synchronization (for
    /// example "player cannot change playback rate; drift is corrected by
    /// seeking"). `None` means the adapter supports both rate and seek.
    pub limitation: Option<String>,
}

impl PlaybackView {
    /// Derive the contract view from the runtime snapshot.
    ///
    /// `player_state` is the existing wire name (`STOPPED`, `READY`,
    /// `PLAYING`, `PAUSED`, `BUFFERING`, `SEEKING`, `COMPLETED`,
    /// `PLAYER_ERROR` — see `player_state_wire_name` in `app_runtime.rs`).
    /// For remote adapters the room state is the only lifecycle evidence the
    /// Rust side has today; M3C replaces it with adapter events.
    #[allow(clippy::too_many_arguments)]
    pub fn from_runtime(
        provider_mode: &str,
        provider_id: Option<&str>,
        room_state: &str,
        player_state: &str,
        position_ms: u64,
        duration_ms: Option<u64>,
        playback_rate: f32,
        media: Option<MediaId>,
        error: Option<String>,
    ) -> Self {
        let adapter = adapter_for_runtime(provider_mode, provider_id);
        let lifecycle = if adapter == AdapterKind::NativeLibmpv {
            native_lifecycle(player_state, room_state)
        } else {
            remote_lifecycle(room_state)
        };
        let capabilities = capabilities_for(adapter);
        let limitation = crate::sync::policy::SyncCapabilities::from_capability_set(&capabilities)
            .limitation_summary()
            .map(str::to_string);
        Self {
            adapter,
            lifecycle,
            media,
            position_ms,
            duration_ms,
            playback_rate,
            capabilities,
            error,
            limitation,
        }
    }
}

impl PlaybackView {
    /// M6A: replace the registry's static adapter capabilities with what the
    /// page actually measured for the selected element, and describe the rest
    /// as a limitation instead of claiming it works.
    pub fn with_observed_capabilities(mut self, capabilities: CapabilitySet) -> Self {
        self.limitation = crate::sync::policy::SyncCapabilities::from_capability_set(&capabilities)
            .limitation_summary()
            .map(str::to_string);
        self.capabilities = capabilities;
        self
    }
}

fn native_lifecycle(player_state: &str, room_state: &str) -> PlaybackLifecycle {
    match player_state {
        "STOPPED" => match room_state {
            "PREPARING" | "TRANSFERRING" | "READY_CHECK" => PlaybackLifecycle::Preparing,
            "PLAYING" | "PAUSING" | "SEEKING" | "BUFFERING" => PlaybackLifecycle::Loading,
            _ => PlaybackLifecycle::Idle,
        },
        "READY" => match room_state {
            "PREPARING" | "READY_CHECK" => PlaybackLifecycle::Preparing,
            _ => PlaybackLifecycle::Ready,
        },
        "PLAYING" => PlaybackLifecycle::Playing,
        "PAUSED" => PlaybackLifecycle::Paused,
        "BUFFERING" => PlaybackLifecycle::Buffering,
        "SEEKING" => PlaybackLifecycle::Seeking,
        "COMPLETED" => PlaybackLifecycle::Ended,
        "PLAYER_ERROR" => PlaybackLifecycle::Failed,
        _ => PlaybackLifecycle::Idle,
    }
}

fn remote_lifecycle(room_state: &str) -> PlaybackLifecycle {
    match room_state {
        "PLAYING" => PlaybackLifecycle::Playing,
        "PAUSING" | "PAUSED" => PlaybackLifecycle::Paused,
        "BUFFERING" => PlaybackLifecycle::Buffering,
        "SEEKING" => PlaybackLifecycle::Seeking,
        "PREPARING" | "READY_CHECK" => PlaybackLifecycle::Preparing,
        "ENDED" => PlaybackLifecycle::Ended,
        "RECONNECTING" => PlaybackLifecycle::Disconnected,
        "ERROR" => PlaybackLifecycle::Failed,
        _ => PlaybackLifecycle::Idle,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::contract::PlaybackCapability;

    fn view(
        provider_mode: &str,
        provider_id: Option<&str>,
        room: &str,
        player: &str,
    ) -> PlaybackView {
        PlaybackView::from_runtime(
            provider_mode,
            provider_id,
            room,
            player,
            65_000,
            Some(7_200_000),
            1.0,
            Some(MediaId::new("media-42")),
            None,
        )
    }

    #[test]
    fn local_room_reports_the_native_adapter_and_mpv_lifecycle() {
        let view = view("LOCAL_PERFECT", None, "PLAYING", "PLAYING");
        assert_eq!(view.adapter, AdapterKind::NativeLibmpv);
        assert_eq!(view.lifecycle, PlaybackLifecycle::Playing);
        assert_eq!(view.media.as_ref().map(MediaId::as_str), Some("media-42"));
        assert_eq!(view.position_ms, 65_000);
        assert_eq!(view.duration_ms, Some(7_200_000));
        assert!(view.capabilities.supports(PlaybackCapability::Seek));
    }

    #[test]
    fn every_native_player_state_has_a_lifecycle() {
        let cases = [
            ("READY", "PLAYING", PlaybackLifecycle::Ready),
            ("PAUSED", "PLAYING", PlaybackLifecycle::Paused),
            ("BUFFERING", "PLAYING", PlaybackLifecycle::Buffering),
            ("SEEKING", "PLAYING", PlaybackLifecycle::Seeking),
            ("COMPLETED", "PLAYING", PlaybackLifecycle::Ended),
            ("PLAYER_ERROR", "PLAYING", PlaybackLifecycle::Failed),
            ("STOPPED", "LOBBY", PlaybackLifecycle::Idle),
        ];
        for (player, room, expected) in cases {
            assert_eq!(
                view("LOCAL_PERFECT", None, room, player).lifecycle,
                expected,
                "{player} in {room}"
            );
        }
    }

    #[test]
    fn preparing_room_with_stopped_player_reports_preparing_not_idle() {
        let view = view("LOCAL_PERFECT", None, "PREPARING", "STOPPED");
        assert_eq!(view.lifecycle, PlaybackLifecycle::Preparing);
    }

    #[test]
    fn provider_room_maps_to_its_real_adapter() {
        let youtube = view("PROVIDER_SYNC", Some("youtube"), "PLAYING", "STOPPED");
        assert_eq!(youtube.adapter, AdapterKind::YoutubeEmbed);
        assert_eq!(youtube.lifecycle, PlaybackLifecycle::Playing);
        assert!(youtube.capabilities.supports(PlaybackCapability::SetRate));

        let netflix = view("PROVIDER_SYNC", Some("netflix"), "BUFFERING", "STOPPED");
        assert_eq!(netflix.adapter, AdapterKind::ManagedChromium);
        assert_eq!(netflix.lifecycle, PlaybackLifecycle::Buffering);
        assert!(!netflix.capabilities.is_empty());
    }

    #[test]
    fn failure_and_disconnect_are_explicit() {
        let failed = PlaybackView::from_runtime(
            "LOCAL_PERFECT",
            None,
            "ERROR",
            "PLAYER_ERROR",
            0,
            None,
            1.0,
            None,
            Some("MP-MEDIA-001 libmpv is unavailable in this environment".into()),
        );
        assert_eq!(failed.lifecycle, PlaybackLifecycle::Failed);
        assert!(failed.error.is_some());

        let disconnected = view("PROVIDER_SYNC", Some("prime"), "RECONNECTING", "STOPPED");
        assert_eq!(disconnected.lifecycle, PlaybackLifecycle::Disconnected);
    }

    #[test]
    fn wire_shape_is_camel_case() {
        let view = view("PROVIDER_SYNC", Some("youtube"), "PLAYING", "STOPPED");
        let value = serde_json::to_value(&view).expect("serializes");
        assert_eq!(value["adapter"], "youtubeEmbed");
        assert_eq!(value["lifecycle"], "playing");
        assert_eq!(value["positionMs"], 65_000);
        assert_eq!(value["media"], "media-42");
        assert_eq!(value["limitation"], serde_json::Value::Null);
    }

    #[test]
    fn adapters_that_cannot_rate_change_say_so() {
        // Native and the YouTube iframe API do both verbs.
        assert_eq!(
            view("LOCAL_PERFECT", None, "PLAYING", "PLAYING").limitation,
            None
        );
        assert_eq!(
            view("PROVIDER_SYNC", Some("youtube"), "PLAYING", "STOPPED").limitation,
            None
        );

        // Managed Chromium has never had an injected rate stick; the view must
        // expose that instead of pretending parity.
        let netflix = view("PROVIDER_SYNC", Some("netflix"), "PLAYING", "STOPPED");
        assert_eq!(
            netflix.limitation.as_deref(),
            Some("player cannot change playback rate; drift is corrected by seeking")
        );

        // A generic link resolves to its own adapter (M3C) — no subscription
        // provider identity is involved in that mapping.
        assert_eq!(
            view("GENERIC_LINK", None, "PLAYING", "STOPPED").adapter,
            AdapterKind::GenericWeb
        );
    }
}
