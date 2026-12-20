//! Picture-in-picture (M15).
//!
//! PiP is a presentation change, never a second player. The coordinator keeps
//! owning the timeline, so a PiP window shows the same playhead as the full
//! window and keeps reporting position; nothing here can start a parallel
//! playback path.
//!
//! ## Who may use which PiP
//!
//! * The native libmpv surface floats its own always-on-top window.
//! * A web player in the managed Chromium window or a generic `<video>` uses
//!   the page's document picture-in-picture.
//! * YouTube stays inside the app so the room controls remain reachable.
//! * A companion tab is the user's own browser window: moving it around is not
//!   ours to do.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::playback::contract::AdapterKind;

pub const FAILURE_PIP_UNSUPPORTED: &str = "MP-PIP-001";
pub const FAILURE_PIP_NOT_PLAYING: &str = "MP-PIP-002";
pub const FAILURE_PIP_ROUTE_CHANGED: &str = "MP-PIP-003";
pub const FAILURE_PIP_WINDOW: &str = "MP-PIP-004";

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PipError {
    #[error("{FAILURE_PIP_UNSUPPORTED}: this adapter cannot be moved into picture-in-picture")]
    Unsupported,
    #[error("{FAILURE_PIP_NOT_PLAYING}: picture-in-picture needs a loaded, playing source")]
    NotPlaying,
    #[error("{FAILURE_PIP_ROUTE_CHANGED}: the room's route changed, so PiP was closed")]
    RouteChanged,
    #[error("{FAILURE_PIP_WINDOW}: the picture-in-picture window could not open: {0}")]
    Window(String),
}

impl PipError {
    pub fn code(&self) -> &'static str {
        match self {
            PipError::Unsupported => FAILURE_PIP_UNSUPPORTED,
            PipError::NotPlaying => FAILURE_PIP_NOT_PLAYING,
            PipError::RouteChanged => FAILURE_PIP_ROUTE_CHANGED,
            PipError::Window(_) => FAILURE_PIP_WINDOW,
        }
    }
}

/// How a technology presents PiP, if at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PipSupport {
    /// A floating always-on-top window owned by the native surface.
    NativeWindow,
    /// The page's own document picture-in-picture.
    WebDocument,
    /// Not ours to drive; the text says why.
    Unsupported(String),
}

impl PipSupport {
    pub fn is_supported(&self) -> bool {
        !matches!(self, PipSupport::Unsupported(_))
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            PipSupport::Unsupported(why) => Some(why.as_str()),
            _ => None,
        }
    }
}

pub fn support_for(adapter: AdapterKind) -> PipSupport {
    match adapter {
        AdapterKind::NativeLibmpv => PipSupport::NativeWindow,
        AdapterKind::ManagedChromium | AdapterKind::GenericWeb => PipSupport::WebDocument,
        AdapterKind::YoutubeEmbed => PipSupport::Unsupported(
            "YouTube stays inside Movie Party; use app fullscreen for the room controls"
                .to_string(),
        ),
        AdapterKind::CompanionBrowser | AdapterKind::SafariCompanion => {
            PipSupport::Unsupported("that window belongs to the user's own browser".to_string())
        }
    }
}

/// The room's PiP state. The coordinator keeps the timeline; this only records
/// where the picture is shown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipState {
    pub active: bool,
    pub adapter: Option<AdapterKind>,
    /// Always true: a PiP window never stops reporting its position.
    pub reports_position: bool,
    /// PiP is closed automatically when the room changes route.
    pub closes_on_route_change: bool,
}

impl Default for PipState {
    fn default() -> Self {
        Self {
            active: false,
            adapter: None,
            reports_position: true,
            closes_on_route_change: true,
        }
    }
}

impl PipState {
    /// Whether PiP may be entered for this adapter, and while what is playing.
    pub fn authorize(
        &self,
        adapter: Option<AdapterKind>,
        lifecycle_playing: bool,
    ) -> Result<PipSupport, PipError> {
        let adapter = adapter.ok_or(PipError::Unsupported)?;
        let support = support_for(adapter);
        if !support.is_supported() {
            return Err(PipError::Unsupported);
        }
        if !lifecycle_playing {
            return Err(PipError::NotPlaying);
        }
        Ok(support)
    }

    /// Enter PiP. The caller applies the returned support mode.
    pub fn enter(
        &mut self,
        adapter: Option<AdapterKind>,
        lifecycle_playing: bool,
    ) -> Result<PipSupport, PipError> {
        let support = self.authorize(adapter, lifecycle_playing)?;
        self.active = true;
        self.adapter = adapter;
        Ok(support)
    }

    pub fn exit(&mut self) {
        self.active = false;
        self.adapter = None;
    }

    /// A route change always closes PiP: the new adapter owns a different
    /// surface, and leaving a stale window up would show a dead picture.
    pub fn on_route_changed(&mut self) -> bool {
        if self.active {
            self.exit();
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_native_surface_and_web_players_can_pip() {
        assert_eq!(
            support_for(AdapterKind::NativeLibmpv),
            PipSupport::NativeWindow
        );
        assert_eq!(
            support_for(AdapterKind::ManagedChromium),
            PipSupport::WebDocument
        );
        assert_eq!(
            support_for(AdapterKind::GenericWeb),
            PipSupport::WebDocument
        );
    }

    #[test]
    fn the_youtube_iframe_and_a_companion_tab_are_not_ours_to_move() {
        for adapter in [
            AdapterKind::YoutubeEmbed,
            AdapterKind::CompanionBrowser,
            AdapterKind::SafariCompanion,
        ] {
            let support = support_for(adapter);
            assert!(!support.is_supported(), "{adapter:?} claimed PiP");
            assert!(support.reason().is_some());
        }
    }

    #[test]
    fn entering_pip_needs_a_playing_source() {
        let mut state = PipState::default();
        assert_eq!(
            state
                .enter(Some(AdapterKind::NativeLibmpv), false)
                .unwrap_err(),
            PipError::NotPlaying
        );
        assert!(!state.active);
        assert_eq!(
            state.enter(Some(AdapterKind::NativeLibmpv), true),
            Ok(PipSupport::NativeWindow)
        );
        assert!(state.active);
    }

    #[test]
    fn an_unsupported_adapter_refuses_with_its_own_code() {
        let mut state = PipState::default();
        let error = state
            .enter(Some(AdapterKind::YoutubeEmbed), true)
            .unwrap_err();
        assert_eq!(error, PipError::Unsupported);
        assert_eq!(error.code(), FAILURE_PIP_UNSUPPORTED);
        assert_eq!(
            state.enter(None, true).unwrap_err(),
            PipError::Unsupported,
            "a room with no route cannot own a PiP window"
        );
    }

    #[test]
    fn a_route_change_closes_pip_and_says_so() {
        let mut state = PipState::default();
        state
            .enter(Some(AdapterKind::GenericWeb), true)
            .expect("pip");
        assert!(state.on_route_changed());
        assert!(!state.active);
        assert_eq!(state.adapter, None);
        assert!(
            !state.on_route_changed(),
            "nothing to close the second time"
        );
    }

    #[test]
    fn a_pip_window_never_stops_reporting_its_position() {
        let state = PipState::default();
        assert!(state.reports_position);
        assert!(state.closes_on_route_change);
    }

    #[test]
    fn a_window_failure_carries_its_own_code_and_reason() {
        let error = PipError::Window("no native video surface is attached".to_string());
        assert_eq!(error.code(), FAILURE_PIP_WINDOW);
        let message = error.to_string();
        assert!(message.contains("could not open"));
        assert!(message.contains("no native video surface"));
    }
}
