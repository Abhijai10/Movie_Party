pub const CAPTURE_API: &str = "Windows.Graphics.Capture";
pub const AUDIO_CAPTURE_API: &str = "None (video-only proposal)";
pub const DIAGNOSTIC_SAMPLE_SECONDS: u16 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsCaptureDiagnosticPlan {
    pub video_api: &'static str,
    pub audio_api: &'static str,
    pub sample_seconds: u16,
    pub capture_selected_window: bool,
    pub capture_provider_audio: bool,
    pub selected_window_backend_implemented: bool,
    pub enabled_by_default: bool,
}

pub fn diagnostic_plan() -> WindowsCaptureDiagnosticPlan {
    WindowsCaptureDiagnosticPlan {
        video_api: CAPTURE_API,
        audio_api: AUDIO_CAPTURE_API,
        sample_seconds: DIAGNOSTIC_SAMPLE_SECONDS,
        // Windows.Graphics.Capture is a planned platform API, not an
        // implemented or admitted selected-window stream on this platform.
        capture_selected_window: false,
        capture_provider_audio: false,
        selected_window_backend_implemented: false,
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
        assert_eq!(plan.audio_api, "None (video-only proposal)");
        assert_eq!(plan.sample_seconds, 30);
        assert!(!plan.capture_selected_window);
        assert!(!plan.capture_provider_audio);
        assert!(!plan.selected_window_backend_implemented);
        assert!(!plan.enabled_by_default);
    }
}
