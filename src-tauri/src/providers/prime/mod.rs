use serde_json::json;

use super::{chrome::CdpCommand, generic::GenericProviderAdapter};

pub const PROVIDER_ID: &str = "prime";

#[derive(Debug, Clone, Copy, Default)]
pub struct PrimeAdapter {
    generic: GenericProviderAdapter,
}

impl PrimeAdapter {
    pub fn login_required(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "Boolean((location.hostname.includes('primevideo.com') || location.hostname.includes('amazon.')) && (location.pathname.includes('/login') || document.querySelector('#ap_email, input[name=\"email\"], input[type=\"password\"]')))",
        )
    }

    pub fn detect_media(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "Boolean((location.hostname.includes('primevideo.com') || location.hostname.includes('amazon.')) && document.querySelector('video'))",
        )
    }

    pub fn media_identity(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "(() => ({ title: document.title || '', content_id: new URL(location.href).pathname.split('/').filter(Boolean).pop() || null, provider: 'prime' }))()",
        )
    }

    /// M5B: Prime reports an unplayable title through its web-player error
    /// surface ("... currently unavailable", "... not available in your
    /// country"). Distinguishing a region/licence block from a missing
    /// entitlement keeps the room's copy honest and avoids sending the user
    /// back to a sign-in page that cannot fix it.
    pub fn access_restriction(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "(() => { const read = (sel) => { const n = document.querySelector(sel); return n ? (n.innerText || n.textContent || '').toLowerCase() : ''; }; const text = (read('[data-testid=\"error-message\"]') + ' ' + read('.atvwebplayersdk-error-message') + ' ' + read('.av-error-message') + ' ' + (document.body ? document.body.innerText.toLowerCase() : '')).slice(0, 4000); if (/not available in your (country|region|location)|unavailable in your (country|region)|isn.t available in your location/.test(text)) return 'region'; if (/this video is currently unavailable|this title is not available|not available to watch|not included with your (prime|subscription|membership)|rent or buy/.test(text)) return 'entitlement'; return null; })()",
        )
    }

    pub fn play(&self, id: u64) -> CdpCommand {
        self.generic.play(id)
    }

    pub fn pause(&self, id: u64) -> CdpCommand {
        self.generic.pause(id)
    }

    pub fn seek(&self, id: u64, seconds: f64) -> CdpCommand {
        self.generic.seek(id, seconds)
    }

    pub fn get_position(&self, id: u64) -> CdpCommand {
        self.generic.get_position(id)
    }

    pub fn get_buffer_state(&self, id: u64) -> CdpCommand {
        self.generic.get_buffer_state(id)
    }
}

fn runtime_command(id: u64, expression: &str) -> CdpCommand {
    CdpCommand {
        id,
        method: "Runtime.evaluate",
        params: json!({
            "expression": expression,
            "awaitPromise": true,
            "returnByValue": true
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expression(command: &CdpCommand) -> &str {
        command.params["expression"].as_str().expect("expression")
    }

    #[test]
    fn prime_adapter_has_login_media_and_control_paths() {
        let adapter = PrimeAdapter::default();

        assert!(expression(&adapter.login_required(1)).contains("ap_email"));
        assert!(expression(&adapter.detect_media(2)).contains("primevideo.com"));
        assert!(expression(&adapter.media_identity(3)).contains("content_id"));
        assert!(expression(&adapter.play(4)).contains(".play()"));
        assert!(expression(&adapter.pause(5)).contains(".pause()"));
        assert!(expression(&adapter.seek(6, 12.0)).contains("currentTime = 12"));
        assert!(expression(&adapter.get_position(7)).contains("currentTime"));
        assert!(expression(&adapter.get_buffer_state(8)).contains("buffered.end"));
        let access_command = adapter.access_restriction(9);
        let access = expression(&access_command);
        assert!(access.contains("atvwebplayersdk-error-message"));
        assert!(access.contains("not available in your"));
    }
}
