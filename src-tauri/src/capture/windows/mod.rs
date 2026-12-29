pub const CAPTURE_API: &str = "Windows.Graphics.Capture";
pub const AUDIO_CAPTURE_API: &str = "None (owned-window video-only prototype)";
pub const DIAGNOSTIC_SAMPLE_SECONDS: u16 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsCaptureDiagnosticPlan {
    pub video_api: &'static str,
    pub audio_api: &'static str,
    pub sample_seconds: u16,
    pub capture_selected_window: bool,
    pub capture_provider_audio: bool,
    pub selected_window_backend_implemented: bool,
    pub owned_window_prototype_source_present: bool,
    pub preview_api: &'static str,
    pub runtime_verified: bool,
    pub enabled_by_default: bool,
}

pub fn diagnostic_plan() -> WindowsCaptureDiagnosticPlan {
    WindowsCaptureDiagnosticPlan {
        video_api: CAPTURE_API,
        audio_api: AUDIO_CAPTURE_API,
        sample_seconds: DIAGNOSTIC_SAMPLE_SECONDS,
        // The isolated owned-window prototype source exists; it is not
        // a linked, admitted product capture backend or verified runtime.
        capture_selected_window: false,
        capture_provider_audio: false,
        selected_window_backend_implemented: false,
        owned_window_prototype_source_present: true,
        preview_api: "Direct3D11/DXGI (owned local preview only)",
        runtime_verified: false,
        enabled_by_default: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_plan_never_claims_unimplemented_capture_or_provider_audio() {
        let plan = diagnostic_plan();

        assert_eq!(plan.video_api, "Windows.Graphics.Capture");
        assert_eq!(plan.audio_api, "None (owned-window video-only prototype)");
        assert_eq!(plan.sample_seconds, 30);
        assert!(!plan.capture_selected_window);
        assert!(!plan.capture_provider_audio);
        assert!(!plan.selected_window_backend_implemented);
        assert!(plan.owned_window_prototype_source_present);
        assert_eq!(
            plan.preview_api,
            "Direct3D11/DXGI (owned local preview only)"
        );
        assert!(!plan.runtime_verified);
        assert!(!plan.enabled_by_default);
    }
}
