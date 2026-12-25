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
    /// Explicit return from the previously authorized public-video fallback.
    /// The old owned title must be stably paused before staging an embed.
    fn pause_for_youtube_return(
        &self,
        _selection: &super::selection::ProviderSelection,
        _tab: &ContentTab,
        _current: &dyn Fn() -> bool,
    ) -> Result<super::playback::Observation, String> {
        Err("The current browser cannot verify a parked YouTube player.".into())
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
    fn pause_for_youtube_return(
        &self,
        selection: &super::selection::ProviderSelection,
        tab: &ContentTab,
        current: &dyn Fn() -> bool,
    ) -> Result<super::playback::Observation, String> {
        use super::{playback::Observation, selection::ContentEvidence};
        if !current() || selection.provider != "youtube" {
            return Err("The browser selection changed.".into());
        }
        let mut page = self
            .connect_target(&tab.target_id)
            .map_err(|_| "The selected browser player is unavailable.")?;
        let observe = |page: &mut CdpPageSession| -> Result<Observation, String> {
            if !current() {
                return Err("The browser selection changed.".into());
            }
            let result = page
                .evaluate(super::chrome::content::OBSERVE_PAGE)
                .map_err(|_| "Could not observe the selected browser player.")?;
            let value = &result["result"]["value"];
            let identity = value["url"]
                .as_str()
                .and_then(|url| super::content::parse_content("youtube", url).ok());
            let evidence = ContentEvidence {
                title: value["title"].as_str().unwrap_or("").trim().into(),
                duration_ms: value["durationMs"].as_u64().unwrap_or(0),
                player_content_id: value["activePlayerContentId"].as_str().map(str::to_owned),
            };
            let player: Observation = serde_json::from_value(value["player"].clone())
                .map_err(|_| "The selected browser player is not observable.")?;
            if value["documentId"].as_str() != Some(tab.document_id.as_str())
                || !identity.is_some_and(|id| selection.matches_identity(&id))
                || !selection
                    .evidence
                    .matches(&evidence, "youtube", &selection.content_id)
                || selection.evidence.duration_ms == 0
                || evidence.duration_ms == 0
                || selection
                    .evidence
                    .duration_ms
                    .abs_diff(evidence.duration_ms)
                    > 1500
                || !player.ready()
                || player.duration_ms.abs_diff(evidence.duration_ms) > 1500
                || player.position_ms > player.duration_ms
            {
                return Err("The browser no longer shows the confirmed video.".into());
            }
            Ok(player)
        };
        let before = observe(&mut page)?;
        if !before.paused {
            if !current() {
                return Err("The browser selection changed.".into());
            }
            // Recheck the same document and exact active public title in
            // the very script which pauses. A navigation/ad/element
            // replacement between separate CDP requests must not receive it.
            let expression = format!(
                r#"(()=>{{
                    const o={observe};
                    if(o.documentId!=={document} || o.activePlayerContentId!=={video}
                        || !o.ready || !o.player
                        || Math.abs(o.durationMs-{duration})>1500) return 'REJECTED';
                    const visible=[...document.querySelectorAll('video')].filter(v=>{{
                        const r=v.getBoundingClientRect();return r.width>0&&r.height>0;
                    }});
                    if(visible.length!==1) return 'REJECTED';
                    visible[0].pause(); return 'APPLIED';
                }})()"#,
                observe = super::chrome::content::OBSERVE_PAGE,
                document = serde_json::to_string(&tab.document_id)
                    .map_err(|_| "Invalid browser document.")?,
                video = serde_json::to_string(&selection.content_id)
                    .map_err(|_| "Invalid selected title.")?,
                duration = before.duration_ms,
            );
            let response = page
                .evaluate(&expression)
                .map_err(|_| "Could not pause the old browser player.")?;
            if response["result"]["value"].as_str() != Some("APPLIED")
                || response.get("exceptionDetails").is_some()
            {
                return Err("Pause the current browser player before returning to Cinema.".into());
            }
        }
        let first = observe(&mut page)?;
        std::thread::sleep(Duration::from_millis(125));
        let second = observe(&mut page)?;
        if !current()
            || !first.paused
            || !second.paused
            || first.position_ms.abs_diff(second.position_ms) > 25
        {
            return Err("The old browser player did not reach a stable pause.".into());
        }
        Ok(second)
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
