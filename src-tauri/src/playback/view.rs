//! Read-only projection of the playback contract into the app snapshot.
//!
//! Only the live adapter can advertise a playable lifecycle or capabilities.
use serde::{Deserialize, Serialize};

use super::contract::{AdapterKind, CapabilitySet, MediaId, PlaybackLifecycle};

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
    /// A room can exist before a player is attached. Keep that state explicit,
    /// including the expected route and errors, with no available controls.
    pub(crate) fn unattached(
        adapter: AdapterKind,
        lifecycle: PlaybackLifecycle,
        media: Option<MediaId>,
        error: Option<String>,
    ) -> Self {
        Self {
            adapter,
            lifecycle,
            media,
            position_ms: 0,
            duration_ms: None,
            playback_rate: 1.0,
            capabilities: CapabilitySet::default(),
            error,
            limitation: None,
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unattached_view_serializes_loading_without_predicting_controls() {
        let view = PlaybackView::unattached(
            AdapterKind::YoutubeEmbed,
            PlaybackLifecycle::Loading,
            Some(MediaId::new("media-42")),
            None,
        );
        let value = serde_json::to_value(&view).unwrap();
        assert_eq!(value["adapter"], "youtubeEmbed");
        assert_eq!(value["lifecycle"], "loading");
        assert_eq!(value["positionMs"], 0);
        assert_eq!(value["media"], "media-42");
        assert!(view.capabilities.is_empty());
    }
}
