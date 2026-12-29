pub const CAPTURE_API: &str = "ScreenCaptureKit";
pub const AUDIO_CAPTURE_API: &str = "None (video only)";
pub const ENCODE_API: &str = "None (local preview only)";
pub const PREVIEW_API: &str = "AVSampleBufferDisplayLayer";
pub const DIAGNOSTIC_SAMPLE_SECONDS: u16 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacosCapturePermission {
    Unknown,
    Granted,
    Denied,
    ExternalVerificationPending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacosCaptureDiagnosticPlan {
    pub video_api: &'static str,
    pub audio_api: &'static str,
    pub encode_api: &'static str,
    pub preview_api: &'static str,
    pub minimum_os: &'static str,
    pub capture_selected_owned_window: bool,
    pub enabled_by_default: bool,
    pub runtime_verified: bool,
    pub sample_seconds: u16,
    pub capture_application: bool,
    pub capture_application_audio: bool,
    pub permission: MacosCapturePermission,
}

pub fn diagnostic_plan(permission: MacosCapturePermission) -> MacosCaptureDiagnosticPlan {
    MacosCaptureDiagnosticPlan {
        video_api: CAPTURE_API,
        audio_api: AUDIO_CAPTURE_API,
        encode_api: ENCODE_API,
        preview_api: PREVIEW_API,
        minimum_os: "macOS 15.2",
        capture_selected_owned_window: true,
        enabled_by_default: false,
        runtime_verified: false,
        sample_seconds: DIAGNOSTIC_SAMPLE_SECONDS,
        capture_application: false,
        capture_application_audio: false,
        permission,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_plan_describes_disabled_owned_window_video_preview_not_application_capture() {
        let plan = diagnostic_plan(MacosCapturePermission::ExternalVerificationPending);

        assert_eq!(plan.video_api, "ScreenCaptureKit");
        assert_eq!(plan.audio_api, "None (video only)");
        assert_eq!(plan.encode_api, "None (local preview only)");
        assert_eq!(plan.preview_api, "AVSampleBufferDisplayLayer");
        assert_eq!(plan.minimum_os, "macOS 15.2");
        assert_eq!(plan.sample_seconds, 30);
        assert!(plan.capture_selected_owned_window);
        assert!(!plan.capture_application);
        assert!(!plan.capture_application_audio);
        assert!(!plan.enabled_by_default);
        assert!(!plan.runtime_verified);
        assert_eq!(
            plan.permission,
            MacosCapturePermission::ExternalVerificationPending
        );
    }
}
