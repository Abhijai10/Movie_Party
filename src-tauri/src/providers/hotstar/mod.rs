use serde_json::json;

use super::{chrome::CdpCommand, generic::GenericProviderAdapter};

pub const PROVIDER_ID: &str = "jiohotstar";

#[derive(Debug, Clone, Copy, Default)]
pub struct HotstarAdapter {
    generic: GenericProviderAdapter,
}

impl HotstarAdapter {
    pub fn login_required(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "Boolean((location.hostname.includes('hotstar.com') || location.hostname.includes('jiocinema.com')) && (document.querySelector('input[type=\"tel\"], input[type=\"password\"]') || document.body.innerText.toLowerCase().includes('log in')))",
        )
    }

    pub fn detect_media(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "Boolean((location.hostname.includes('hotstar.com') || location.hostname.includes('jiocinema.com')) && document.querySelector('video'))",
        )
    }

    pub fn media_identity(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "(() => ({ title: document.title || '', content_id: location.pathname.split('/').filter(Boolean).pop() || null, provider: 'jiohotstar' }))()",
        )
    }

    /// M5B: Hotstar serves a per-account and per-region catalogue, so a title
    /// that plays for the host may be blocked for the guest. Its error card is
    /// read and normalized so each device can say why *its own* authorized
    /// session cannot play the title, without touching either account.
    pub fn access_restriction(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "(() => { const read = (sel) => { const n = document.querySelector(sel); return n ? (n.innerText || n.textContent || '').toLowerCase() : ''; }; const text = (read('[data-testid=\"error\"]') + ' ' + read('.error-container') + ' ' + read('.player-error') + ' ' + (document.body ? document.body.innerText.toLowerCase() : '')).slice(0, 4000); if (/not available in your (region|country|location)|unavailable in your (region|country)|isn.t available in your location/.test(text)) return 'region'; if (/content is not available|this title is not available|not available to watch|subscribe to (watch|continue)|upgrade your plan/.test(text)) return 'entitlement'; return null; })()",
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
    fn hotstar_adapter_has_login_media_and_control_paths() {
        let adapter = HotstarAdapter::default();

        assert!(expression(&adapter.login_required(1)).contains("log in"));
        assert!(expression(&adapter.detect_media(2)).contains("hotstar.com"));
        assert!(expression(&adapter.media_identity(3)).contains("content_id"));
        assert!(expression(&adapter.play(4)).contains(".play()"));
        assert!(expression(&adapter.pause(5)).contains(".pause()"));
        assert!(expression(&adapter.seek(6, 12.0)).contains("currentTime = 12"));
        assert!(expression(&adapter.get_position(7)).contains("currentTime"));
        assert!(expression(&adapter.get_buffer_state(8)).contains("buffered.end"));
        let access_command = adapter.access_restriction(9);
        let access = expression(&access_command);
        assert!(access.contains("error-container"));
        assert!(access.contains("not available in your"));
    }
}
