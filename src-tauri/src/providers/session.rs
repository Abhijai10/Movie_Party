//! An owned provider session, not a second playback or synchronization authority.
use super::{
    chrome::{CdpPageSession, ManagedChromeError, ManagedChromeSession},
    content::ContentTab,
    sync::{self, ProviderRuntimeError, ProviderSyncAction},
};
use crate::providers::sync::ProviderId;
use std::time::{Duration, Instant};

pub(crate) type OwnedProviderSession = Box<dyn ProviderSession>;

pub(crate) fn managed(session: ManagedChromeSession) -> OwnedProviderSession {
    Box::new(session)
}

/// The runtime lends this owned handle out for blocking effects and reclaims
/// it only for the same browser generation. Integrations return observed
/// results; only RoomPlayback and the room coordinator can settle a command.
pub(crate) trait ProviderSession: std::fmt::Debug + Send {
    fn is_alive(&mut self) -> bool;
    fn close_gracefully(&mut self);
    // Tabs include document identity, safe destination, gesture and observable
    // playback readiness/capabilities. Merely opening a page proves none of these.
    fn content_tabs(&self, provider: &str) -> Result<Vec<ContentTab>, ManagedChromeError>;
    fn youtube_fallback_tabs(&self) -> Result<Vec<ContentTab>, ManagedChromeError> {
        Ok(Vec::new()) // No fallback authority unless the adapter can prove the active player's ID.
    }
    fn pin_content_target(&self, tab: Option<&ContentTab>);
    fn focus_content(&self, target: &str) -> Result<(), ManagedChromeError>;
    fn open_destination(&self, provider: &str, url: &str, direct: bool) -> Result<(), String>;
    fn execute_playback(
        &self,
        provider: Option<ProviderId>,
        target: Option<&str>,
        action: ProviderSyncAction,
    ) -> Result<(), ProviderRuntimeError>;

    // Existing CDP-only observers still verify the exact selected document
    // around scripted effects. Keep that narrow migration seam explicit;
    // don't present it as a capability of a future WebView or companion.
    fn legacy_page(&self) -> Result<CdpPageSession, ManagedChromeError>;
    fn legacy_target(&self, target: &str) -> Result<CdpPageSession, ManagedChromeError>;
}

impl ProviderSession for ManagedChromeSession {
    fn is_alive(&mut self) -> bool {
        self.is_alive()
    }
    fn close_gracefully(&mut self) {
        self.close_gracefully()
    }
    fn content_tabs(&self, provider: &str) -> Result<Vec<ContentTab>, ManagedChromeError> {
        self.content_tabs(provider)
    }
    fn youtube_fallback_tabs(&self) -> Result<Vec<ContentTab>, ManagedChromeError> {
        self.youtube_fallback_tabs()
    }
    fn pin_content_target(&self, tab: Option<&ContentTab>) {
        self.pin_content_target(tab);
    }
    fn focus_content(&self, target: &str) -> Result<(), ManagedChromeError> {
        self.connect_target(target)?.bring_to_front()
    }
    fn open_destination(&self, provider: &str, url: &str, direct: bool) -> Result<(), String> {
        let target = self.page_target().map_err(|e| e.to_string())?;
        let mut page = self.connect_target(&target.id).map_err(|e| e.to_string())?;
        page.navigate(url).map_err(|e| e.to_string())?;
        page.bring_to_front().map_err(|e| e.to_string())?;
        let started = Instant::now();
        loop {
            let value = page.evaluate("location.href").map_err(|e| e.to_string())?;
            let actual = value["result"]["value"].as_str().unwrap_or_default();
            let matches = if direct {
                super::content::destination(provider, actual)
                    .ok()
                    .as_deref()
                    == Some(url)
            } else {
                actual == url || actual.strip_suffix('/') == Some(url)
            };
            if matches {
                return Ok(());
            }
            if started.elapsed() >= Duration::from_secs(5) {
                return Err("The provider did not open that destination. Check Chrome for a sign-in or navigation error, then retry.".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    fn execute_playback(
        &self,
        provider: Option<ProviderId>,
        target: Option<&str>,
        action: ProviderSyncAction,
    ) -> Result<(), ProviderRuntimeError> {
        self.connect_page()
            .and_then(|mut page| {
                let id = page.next_command_id();
                let command = if let Some(provider) = provider {
                    sync::command_for_action(provider, id, action)
                } else if let Some(target) = target {
                    sync::generic_command_for_target(id, action, target)
                } else {
                    sync::generic_command_for_action(id, action)
                };
                page.execute(&command)
                    .and_then(|value| sync::verify_action_result(&value))
                    .map(|_| ())
            })
            .map_err(|error| sync::command_error_to_runtime_error(&error))
    }
    fn legacy_page(&self) -> Result<CdpPageSession, ManagedChromeError> {
        self.connect_page()
    }
    fn legacy_target(&self, target: &str) -> Result<CdpPageSession, ManagedChromeError> {
        self.connect_target(target)
    }
}
