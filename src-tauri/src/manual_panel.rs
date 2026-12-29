//! B5: explicit floating of the existing trusted local manual Lobby, not a
//! second webview or an overlay/HWND belonging to a provider. No media/capture
//! or browser permission is acquired by these commands.
use crate::{
    app_runtime::{AppRuntime, AppSnapshot},
    manual_panel_policy::{panel_size, Dimensions, LocalWindow, Outcome, Owner, Panel},
};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::{Emitter, LogicalSize, Manager, WebviewWindow};

#[derive(Default)]
pub(crate) struct ManualPanel(Mutex<Panel>);

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum PanelRequest {
    Float {
        lease: String,
        generation: u64,
        #[serde(rename = "roomId")]
        room_id: String,
    },
    Dock {
        lease: String,
    },
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PanelResult {
    Floating,
    Docked,
    RestoreNeeded,
    Unavailable,
}

fn result(outcome: Outcome, opening: bool) -> PanelResult {
    match outcome {
        Outcome::Floating => PanelResult::Floating,
        Outcome::Docked if opening => PanelResult::Unavailable,
        Outcome::Docked => PanelResult::Docked,
        Outcome::RestoreNeeded => PanelResult::RestoreNeeded,
        Outcome::Refused => PanelResult::Unavailable,
    }
}

fn owner(snapshot: &AppSnapshot) -> Option<Owner> {
    if !snapshot.room.active
        || snapshot.screen != "LOBBY"
        || snapshot.provider.mode != "MANUAL_WEBSITE"
        || snapshot.privacy_mode
        || snapshot.ghost_mode
    {
        return None;
    }
    Some(Owner {
        generation: snapshot.session_generation,
        room_id: snapshot.room.room_id.clone()?,
    })
}

fn valid_lease(value: &str) -> bool {
    value.len() == 36 && uuid::Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value)
}

struct Window<'a>(&'a WebviewWindow);
impl LocalWindow for Window<'_> {
    fn set_minimum(&self, size: Dimensions) -> bool {
        self.0
            .set_min_size(Some(LogicalSize::new(size.width, size.height)))
            .is_ok()
    }
    fn resize(&self, size: Dimensions) -> bool {
        self.0
            .set_size(LogicalSize::new(size.width, size.height))
            .is_ok()
    }
    fn set_floating(&self, value: bool) -> bool {
        self.0.set_always_on_top(value).is_ok()
            && self
                .0
                .is_always_on_top()
                .is_ok_and(|actual| actual == value)
    }
}

fn window_sizes(window: &WebviewWindow) -> Option<(Dimensions, Dimensions)> {
    // Never change the user's native fullscreen/maximized/minimized layout.
    // A smaller screen can use normal docked/compact mode.
    if window.is_fullscreen().ok()?
        || window.is_maximized().ok()?
        || window.is_minimized().ok()?
        || !window.is_visible().ok()?
        || window.is_always_on_top().ok()?
    {
        return None;
    }
    let original = window
        .inner_size()
        .ok()?
        .to_logical::<f64>(window.scale_factor().ok()?);
    let monitor = window.current_monitor().ok()??;
    let work = monitor
        .work_area()
        .size
        .to_logical::<f64>(monitor.scale_factor());
    let target = panel_size(Dimensions {
        width: work.width,
        height: work.height,
    })?;
    Some((
        Dimensions {
            width: original.width,
            height: original.height,
        },
        target,
    ))
}

#[tauri::command]
pub(crate) fn manual_companion_window(
    request: PanelRequest,
    window: WebviewWindow,
    runtime: tauri::State<'_, AppRuntime>,
    state: tauri::State<'_, ManualPanel>,
) -> PanelResult {
    if window.label() != "main" {
        return PanelResult::Unavailable;
    }
    match request {
        PanelRequest::Dock { lease } if valid_lease(&lease) => {
            let mut panel = state.0.lock().unwrap_or_else(|e| e.into_inner());
            result(panel.close(&Window(&window), &lease), false)
        }
        PanelRequest::Float {
            lease,
            generation,
            room_id,
        } if valid_lease(&lease) => {
            let snapshot = runtime.snapshot();
            let requested = Owner {
                generation,
                room_id,
            };
            if owner(&snapshot).as_ref() != Some(&requested) {
                return PanelResult::Unavailable;
            }
            let Some((original, target)) = window_sizes(&window) else {
                return PanelResult::Unavailable;
            };
            let opening = {
                let mut panel = state.0.lock().unwrap_or_else(|e| e.into_inner());
                panel.open(
                    &Window(&window),
                    requested.clone(),
                    lease.clone(),
                    snapshot.revision,
                    original,
                    target,
                )
            };
            // OS calls can race room/Privacy changes. Confirm the exact
            // native owner again, and roll back after a stale result.
            if opening == Outcome::Floating
                && (owner(&runtime.snapshot()).as_ref() != Some(&requested)
                    || window.is_fullscreen().unwrap_or(true)
                    || window.is_maximized().unwrap_or(true))
            {
                let mut panel = state.0.lock().unwrap_or_else(|e| e.into_inner());
                return result(panel.close(&Window(&window), &lease), true);
            }
            result(opening, true)
        }
        _ => PanelResult::Unavailable,
    }
}

/// Native snapshot-driven retirement is independent of a mounted renderer.
/// Observe only immutable snapshot facts, never reenter runtime locks here.
/// Queue a single cleanup on the main thread; a stale queued callback cannot
/// close a newer lease because a retired old lease prevents opening one.
pub(crate) fn queue_snapshot_retirement(app: &tauri::AppHandle, snapshot: &AppSnapshot) {
    let Some(state) = app.try_state::<ManualPanel>() else {
        return;
    };
    let should_retire = state
        .0
        .try_lock()
        .is_ok_and(|mut panel| panel.observe(owner(snapshot).as_ref(), snapshot.revision));
    if should_retire {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || finish_retirement(&handle));
    }
}

#[derive(Serialize, Clone)]
struct RetiredPanel {
    lease: String,
    status: PanelResult,
}

fn finish_retirement(app: &tauri::AppHandle) {
    let Some(state) = app.try_state::<ManualPanel>() else {
        return;
    };
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let event = {
        let mut panel = state.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(lease) = panel.retired_lease() else {
            return;
        };
        let status = result(panel.restore(&Window(&window)), false);
        RetiredPanel { lease, status }
    };
    let _ = window.emit("manual_companion_window_retired", event);
}

/// Explicit commands that return snapshots without broadcasting still retire
/// the owned window. Invalidation starts before returning the privacy/mode
/// response to the renderer.
pub(crate) fn retire_for_snapshot(app: &tauri::AppHandle, snapshot: &AppSnapshot) {
    let Some(state) = app.try_state::<ManualPanel>() else {
        return;
    };
    let should = state
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .observe(owner(snapshot).as_ref(), snapshot.revision);
    if should {
        finish_retirement(app);
    }
}

/// OS-driven maximize/fullscreen/close while the compact window is active
/// lowers it and restores its original minimum; never force the OS out of its
/// user-selected fullscreen mode or move another application.
pub(crate) fn retire_for_native_mode(window: &tauri::Window) {
    if window.label() != "main" {
        return;
    }
    let Some(state) = window.try_state::<ManualPanel>() else {
        return;
    };
    if !state.0.try_lock().is_ok_and(|panel| panel.has_lease()) {
        return;
    }
    let should = window.is_fullscreen().unwrap_or(true) || window.is_maximized().unwrap_or(true);
    if !should {
        return;
    }
    let retire = state
        .0
        .try_lock()
        .is_ok_and(|mut panel| panel.observe(None, u64::MAX));
    if retire {
        let handle = window.app_handle().clone();
        let _ = handle
            .clone()
            .run_on_main_thread(move || finish_retirement(&handle));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_exact_live_manual_lobby_can_float() {
        let mut s = AppSnapshot::default();
        assert!(owner(&s).is_none());
        s.room.active = true;
        s.room.room_id = Some("owned".into());
        s.screen = "LOBBY".into();
        s.provider.mode = "MANUAL_WEBSITE".into();
        s.session_generation = 3;
        assert_eq!(
            owner(&s),
            Some(Owner {
                generation: 3,
                room_id: "owned".into()
            })
        );
        s.privacy_mode = true;
        assert!(owner(&s).is_none());
        s.privacy_mode = false;
        s.ghost_mode = true;
        assert!(owner(&s).is_none());
        s.ghost_mode = false;
        s.screen = "CINEMA".into();
        assert!(owner(&s).is_none());
    }
    #[test]
    fn exact_request_contract_accepts_only_canonical_opaque_token() {
        let v = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        assert!(valid_lease(v));
        assert!(!valid_lease("old"));
        let exact = serde_json::json!({"kind":"float","lease":v,"generation":1,"roomId":"owned"});
        assert!(serde_json::from_value::<PanelRequest>(exact.clone()).is_ok());
        let mut extra = exact;
        extra["window"] = "foreign".into();
        assert!(serde_json::from_value::<PanelRequest>(extra).is_err());
    }
}
