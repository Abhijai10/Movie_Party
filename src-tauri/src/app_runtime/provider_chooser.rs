use super::browser_preferences::{open_provider_destination, BrowserChoice};
use super::*;
use crate::providers::content::ChooserSnapshot;

impl AppRuntime {
    pub fn existing_provider_route(&self, provider: &str) -> Option<BrowserChoice> {
        let state = self.lock();
        (state.provider.provider_id.as_deref() == Some(provider))
            .then_some(state.provider_companion_route)
            .flatten()
    }

    pub fn begin_existing_provider(
        &self,
        provider: String,
        choice: BrowserChoice,
        url: &str,
    ) -> Result<AppSnapshot, String> {
        if let Some((active, exact)) = self.active_provider_browser(&provider)? {
            if active != choice || exact != url {
                return Err(
                    "The party can only reopen its selected title in the same browser.".into(),
                );
            }
            open_provider_destination(choice, &provider, url)?;
            let mut state = self.lock();
            state.error = None;
            return Ok(snapshot_from_state(&state));
        }
        open_provider_destination(choice, &provider, url)?;
        self.close_provider_session();
        Ok(self.stage_existing_provider(provider, choice))
    }

    pub fn active_provider_browser(
        &self,
        provider: &str,
    ) -> Result<Option<(BrowserChoice, String)>, String> {
        let state = self.lock();
        if state.credentials.is_none() {
            return Ok(None);
        }
        if !Self::is_host_role(&state) {
            return Err("Use Reopen selected content in the room.".into());
        }
        let chosen = Self::selected_provider(&state)
            .filter(|selection| selection.provider == provider)
            .ok_or("Finish the active party before opening a different provider.")?;
        Ok(Some((
            state
                .provider_companion_route
                .unwrap_or(BrowserChoice::Managed),
            chosen.canonical_url,
        )))
    }

    pub(super) fn stage_existing_provider(
        &self,
        provider: String,
        choice: BrowserChoice,
    ) -> AppSnapshot {
        let mut state = self.lock();
        bump_chrome_generation(&mut state);
        let retired = state.chrome_session.take();
        state.provider.mode = "PROVIDER_SYNC".into();
        state.provider.provider_id = Some(provider);
        state.provider.url = None;
        state.provider_chooser = ChooserSnapshot::default();
        state.provider_companion_route = Some(choice);
        state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
        state.provider.state = format!(
            "Open the title in {}, then choose that tab in the extension.",
            choice.label()
        );
        state.error = None;
        let result = snapshot_from_state(&state);
        drop(state);
        drop(retired);
        result
    }

    fn existing_chooser_snapshot(&self, provider: &str) -> Result<ChooserSnapshot, String> {
        let state = self.lock();
        let status = Self::companion_status_from_state(&state);
        if !Self::is_host_role(&state) || state.provider.provider_id.as_deref() != Some(provider) {
            return Err("Only the host can choose content in this browser.".into());
        }
        let choice = state
            .provider_companion_route
            .ok_or("Choose an existing browser first.")?;
        let browser_matches =
            BrowserChoice::from_paired_browser(status.browser.as_deref()) == Some(choice);
        let live =
            browser_matches && matches!(status.connection_state.as_str(), "paired" | "connected");
        let mut chooser = if live {
            state.provider_chooser.clone()
        } else {
            ChooserSnapshot::default()
        };
        chooser.browser_ready = live;
        if !live {
            chooser.issue = Some(format!(
                "Pair the {} extension in Settings → Browser setup, then choose its provider tab.",
                choice.label()
            ));
        } else if chooser.tabs.is_empty() {
            chooser.issue = Some("Choose the title tab in the extension popup. Page-open and sign-in are not playback checks.".into());
        }
        Ok(chooser)
    }

    pub fn existing_guest_destination(&self) -> Option<(BrowserChoice, String, String)> {
        let state = self.lock();
        let selection = state.guest_provider.selection()?;
        let choice = state
            .provider_companion_route
            .unwrap_or_else(|| self.browser_preferences().choice(&selection.provider));
        choice.existing().then(|| {
            (
                choice,
                selection.provider.clone(),
                selection.canonical_url.clone(),
            )
        })
    }
}

use crate::providers::{content::ContentTab, playback::Action};

const MANUAL_PAUSE: &str =
    "Movie Party could not confirm the pause. Pause the video in your browser, then confirm again.";
const UNVERIFIED_SEEK: &str = "Movie Party could not verify the saved position. Move to the saved time in your browser and keep it paused, then confirm again.";

fn prepared_tab<'a>(
    snapshot: &'a ChooserSnapshot,
    provider: &str,
    key: &str,
) -> Result<&'a ContentTab, String> {
    if !snapshot.browser_ready
        || !snapshot.content_ready
        || snapshot.confirmed_key.as_deref() != Some(key)
    {
        return Err("Choose and confirm a ready title in your browser.".into());
    }
    snapshot
        .selected
        .as_ref()
        .filter(|tab| {
            tab.selection_key() == key
                && tab.playback_ready
                && tab.evidence.is_some()
                && tab
                    .identity
                    .as_ref()
                    .is_some_and(|identity| identity.provider_id == provider)
        })
        .ok_or_else(|| "The browser title changed. Confirm the intended title again.".into())
}

fn correct_setup_state(tab: &ContentTab, target: Option<u64>) -> bool {
    tab.player.as_ref().is_some_and(|player| {
        player.paused
            && !player.seeking
            && !player.ended
            && target.is_none_or(|position| player.verifies(Action::Seek, position))
    })
}

impl AppRuntime {
    pub fn confirmed_provider_url(
        &self,
        provider: &str,
        key: &str,
        requested: &str,
    ) -> Result<String, String> {
        self.lock()
            .provider_chooser
            .confirmed_url(provider, key, requested)
    }

    fn with_chooser_session<T>(
        &self,
        provider: &str,
        operation: impl FnOnce(
            &mut crate::providers::chrome::ManagedChromeSession,
            u64,
        ) -> Result<T, String>,
    ) -> Result<T, String> {
        if crate::providers::sync::provider_id_from_str(provider).is_none() {
            return Err("Unsupported provider.".into());
        }
        let (mut session, generation) = {
            let mut state = self.lock();
            if !Self::is_host_role(&state) {
                return Err("Only the host chooses content.".into());
            }
            if state.provider.provider_id.as_deref() != Some(provider) {
                return Err("Open this provider's managed browser first.".into());
            }
            let generation = state.chrome_generation;
            let session = state
                .chrome_session
                .take()
                .ok_or("The managed browser is closed or busy. Refresh, or reopen it.")?;
            (session, generation)
        };
        let result = if session.is_alive() {
            operation(&mut session, generation)
        } else {
            Err("The managed browser closed. Reopen it and select your content again.".into())
        };
        let mut stale = Some(session);
        let current = {
            let mut state = self.lock();
            let current = chrome_session_may_be_reinserted(&state, generation);
            if current {
                state.chrome_session = stale.take();
            }
            current
        };
        drop(stale);
        if !current {
            return Err("The browser session changed. Refresh the chooser.".into());
        }
        result
    }

    pub fn refresh_provider_content(&self, provider: &str) -> Result<ChooserSnapshot, String> {
        if self.existing_provider_route(provider).is_some() {
            return self.existing_chooser_snapshot(provider);
        }
        self.with_chooser_session(provider, |session, generation| {
            let tabs = session.content_tabs(provider).map_err(|e| e.to_string())?;
            let mut state = self.lock();
            if state.chrome_generation != generation {
                return Err("The browser changed. Refresh the chooser.".into());
            }
            state.provider_chooser.reconcile(tabs);
            if state.credentials.is_none() {
                session.pin_content_target(state.provider_chooser.selected.as_ref());
            }
            state.provider.readiness = if state.provider_chooser.content_ready {
                crate::providers::sync::ProviderReadiness::PlaybackReady
            } else {
                crate::providers::sync::ProviderReadiness::Ready
            };
            state.provider.url = state
                .provider_chooser
                .selected
                .as_ref()
                .and_then(|t| t.identity.as_ref())
                .map(|i| i.allowed_url.clone());
            Ok(state.provider_chooser.clone())
        })
    }

    pub fn confirm_provider_content(
        &self,
        provider: &str,
        target: &str,
        key: &str,
    ) -> Result<ChooserSnapshot, String> {
        let in_room = self.lock().credentials.is_some();
        if self.existing_provider_route(provider).is_some() {
            let preview = self.existing_chooser_snapshot(provider)?;
            if !preview.browser_ready {
                return Err("Pair and select a tab in the chosen browser first.".into());
            }
            let (chosen, snapshot) = {
                let mut state = self.lock();
                let status = Self::companion_status_from_state(&state);
                if state.provider_companion_route.is_none()
                    || BrowserChoice::from_paired_browser(status.browser.as_deref())
                        != state.provider_companion_route
                    || !matches!(status.connection_state.as_str(), "paired" | "connected")
                    || state.provider.provider_id.as_deref() != Some(provider)
                    || !Self::is_host_role(&state)
                {
                    return Err("The browser connection changed. Select the tab again.".into());
                }
                state.provider_chooser.confirm(target, key)?;
                let chosen = state
                    .provider_chooser
                    .selected
                    .clone()
                    .ok_or("Choose a current browser tab.")?;
                let ready = chosen.playback_ready && chosen.evidence.is_some();
                state.provider.readiness = if ready {
                    crate::providers::sync::ProviderReadiness::PlaybackReady
                } else {
                    crate::providers::sync::ProviderReadiness::Ready
                };
                state.provider.url = chosen.identity.as_ref().map(|id| id.allowed_url.clone());
                (chosen, state.provider_chooser.clone())
            };
            if in_room {
                self.publish_provider_tab(chosen)?;
            }
            return Ok(snapshot);
        }
        self.refresh_provider_content(provider)?;
        self.with_chooser_session(provider, |session, generation| {
            // A second observation closes the preview/confirm race.
            let tabs = session.content_tabs(provider).map_err(|e| e.to_string())?;
            let mut state = self.lock();
            if state.chrome_generation != generation {
                return Err("The browser changed. Refresh the chooser.".into());
            }
            state.provider_chooser.reconcile(tabs);
            let mut confirmed = state.provider_chooser.clone();
            confirmed.confirm(target, key)?;
            // Drop the runtime lock before activation; it is another CDP trip.
            drop(state);
            session
                .connect_target(target)
                .map_err(|e| e.to_string())?
                .bring_to_front()
                .map_err(|e| e.to_string())?;
            let mut state = self.lock();
            if state.chrome_generation != generation {
                return Err("The browser changed. Refresh the chooser.".into());
            }
            state.provider_chooser = confirmed;
            session.pin_content_target(state.provider_chooser.selected.as_ref());
            state.provider.url = state
                .provider_chooser
                .selected
                .as_ref()
                .and_then(|t| t.identity.as_ref())
                .map(|i| i.allowed_url.clone());
            state.provider.readiness = if state.provider_chooser.content_ready {
                crate::providers::sync::ProviderReadiness::PlaybackReady
            } else {
                crate::providers::sync::ProviderReadiness::Ready
            };
            let chosen = state.provider_chooser.selected.clone();
            let snapshot = state.provider_chooser.clone();
            drop(state);
            if in_room {
                self.publish_provider_tab(chosen.ok_or("Choose content before publishing")?)?;
            }
            Ok(snapshot)
        })
    }

    pub fn browse_provider_content(
        &self,
        provider: &str,
        input: &str,
        direct: bool,
    ) -> Result<ChooserSnapshot, String> {
        if !Self::is_host_role(&self.lock()) {
            return Err("Only the host chooses content".into());
        }
        let id = crate::providers::sync::provider_id_from_str(provider)
            .ok_or("Unsupported provider.")?;
        let url = if direct {
            crate::providers::content::destination(provider, input)?
        } else {
            crate::providers::sync::provider_search_url(id, input)
                .filter(|_| input.len() <= 300)
                .ok_or("Enter a title to search (up to 300 characters).")?
        };
        if let Some(choice) = self.existing_provider_route(provider) {
            open_provider_destination(choice, provider, &url)?;
            let mut state = self.lock();
            state.provider_chooser = ChooserSnapshot::default();
            state.provider.url = None;
            state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
            return Ok(state.provider_chooser.clone());
        }
        self.with_chooser_session(provider, |session, generation| {
            let target = session.page_target().map_err(|e| e.to_string())?;
            let mut page = session.connect_target(&target.id).map_err(|e| e.to_string())?;
            page.navigate(&url).map_err(|e| e.to_string())?;
            page.bring_to_front().map_err(|e| e.to_string())?;
            // A Page.navigate acknowledgement alone is insufficient. Observe
            // the loaded destination; do not confirm metadata from the old page.
            let started = std::time::Instant::now();
            loop {
                let value = page.evaluate("location.href").map_err(|e| e.to_string())?;
                let actual = value["result"]["value"].as_str().unwrap_or_default();
                let matches = if direct {
                    crate::providers::content::destination(provider, actual).ok().as_deref() == Some(url.as_str())
                } else { actual == url || actual.strip_suffix('/') == Some(url.as_str()) };
                if matches { break; }
                if started.elapsed() >= std::time::Duration::from_secs(5) { return Err("The provider did not open that destination. Check Chrome for a sign-in or navigation error, then retry.".into()); }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            session.pin_content_target(None);
            let mut state = self.lock();
            if state.chrome_generation != generation { return Err("The browser changed. Refresh the chooser.".into()); }
            state.provider_chooser = ChooserSnapshot::default();
            state.provider.url = None;
            state.provider.readiness = crate::providers::sync::ProviderReadiness::Navigating;
            Ok(state.provider_chooser.clone())
        })
    }

    /// Pause/position recovery is authoritative only after an observation of
    /// the exact confirmed document. The setup screen never plays a title.
    pub async fn prepare_provider_content(
        &self,
        provider: &str,
        target: &str,
        key: &str,
        resume_id: Option<&str>,
    ) -> Result<ChooserSnapshot, String> {
        if self.lock().credentials.is_some() {
            return Err("Finish the active party before preparing another source.".into());
        }
        let resume = resume_id
            .map(|id| self.provider_resume_candidate(id))
            .transpose()?;
        let chosen = self.confirm_provider_content(provider, target, key)?;
        let tab = prepared_tab(&chosen, provider, key)?;
        self.require_resume_identity(tab, resume.as_ref())?;
        let position = resume.as_ref().map(|saved| saved.position_ms);
        if !correct_setup_state(tab, None) {
            self.prepare_browser_action(provider, key, Action::Pause, None)
                .await?;
        }
        if let Some(position) = position {
            let fresh = self.refresh_provider_content(provider)?;
            let tab = prepared_tab(&fresh, provider, key)?;
            self.require_resume_identity(tab, resume.as_ref())?;
            if !correct_setup_state(tab, Some(position)) {
                self.prepare_browser_action(provider, key, Action::Seek, Some(position))
                    .await?;
            }
        }
        let fresh = self.refresh_provider_content(provider)?;
        let tab = prepared_tab(&fresh, provider, key)?;
        self.require_resume_identity(tab, resume.as_ref())?;
        if !correct_setup_state(tab, position) {
            return Err(if position.is_some() {
                UNVERIFIED_SEEK
            } else {
                MANUAL_PAUSE
            }
            .into());
        }
        Ok(fresh)
    }

    async fn prepare_browser_action(
        &self,
        provider: &str,
        key: &str,
        action: Action,
        position: Option<u64>,
    ) -> Result<(), String> {
        use crate::playback::contract::CommandOutcome;
        let failure = if action == Action::Seek {
            UNVERIFIED_SEEK
        } else {
            MANUAL_PAUSE
        };
        if self.existing_provider_route(provider).is_some() {
            let initial = self.refresh_provider_content(provider)?;
            let tab = prepared_tab(&initial, provider, key)?;
            let generation = self.lock().session_generation;
            let pos = position
                .or_else(|| tab.player.as_ref().map(|p| p.position_ms))
                .ok_or(failure)?;
            let receipt = self
                .dispatch_companion_playback(action, pos, generation, None, Some(("", key)))
                .map_err(|_| failure)?;
            let expires = Instant::now() + Duration::from_secs(9);
            let mut acknowledged = false;
            while Instant::now() < expires {
                if self.lock().session_generation != generation {
                    return Err("The selected room or browser changed. Confirm again.".into());
                }
                if !acknowledged {
                    match self.companion_operation_outcome(receipt) {
                        Some(CommandOutcome::Applied) => acknowledged = true,
                        Some(_) => return Err(failure.into()),
                        None => {}
                    }
                }
                let snapshot = self.refresh_provider_content(provider)?;
                let current = prepared_tab(&snapshot, provider, key)?;
                if acknowledged && correct_setup_state(current, position) {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(70)).await;
            }
            return Err(failure.into());
        }
        let runtime = self.clone();
        let provider = provider.to_string();
        let key = key.to_string();
        tokio::task::spawn_blocking(move || {
            runtime.with_chooser_session(&provider, |session, _| {
                let before = session.content_tabs(&provider).map_err(|_| failure)?;
                let tab = before
                    .iter()
                    .find(|tab| tab.selection_key() == key && tab.playback_ready)
                    .ok_or(failure)?;
                let identity = tab.identity.as_ref().ok_or(failure)?;
                let official = url::Url::parse(&identity.allowed_url).map_err(|_| failure)?;
                let mut page = session
                    .connect_target(&tab.target_id)
                    .map_err(|_| failure)?;
                let expression = super::provider_chooser::setup_action_expression(
                    tab, &official, action, position,
                )
                .ok_or(failure)?;
                let answer = page.evaluate(&expression).map_err(|_| failure)?;
                if answer["result"]["value"].as_str() != Some("APPLIED") {
                    return Err(failure.into());
                }
                let after = session.content_tabs(&provider).map_err(|_| failure)?;
                if after.iter().any(|current| {
                    current.selection_key() == key
                        && current.playback_ready
                        && correct_setup_state(current, position)
                }) {
                    Ok(())
                } else {
                    Err(failure.into())
                }
            })
        })
        .await
        .map_err(|_| failure.to_string())?
    }

    pub(super) fn validate_streaming_launch(
        state: &AppRuntimeState,
        provider: &str,
        key: &str,
        url: &str,
        position: Option<u64>,
    ) -> Result<(), String> {
        if let Some(choice) = state.provider_companion_route {
            let status = Self::companion_status_from_state(state);
            if status.connection_state != "connected"
                || BrowserChoice::from_paired_browser(status.browser.as_deref()) != Some(choice)
            {
                return Err(
                    "Browser observations are stale. Reopen the connection and confirm again."
                        .into(),
                );
            }
        }
        let tab = prepared_tab(&state.provider_chooser, provider, key)?;
        state.provider_chooser.confirmed_url(provider, key, url)?;
        if !correct_setup_state(tab, position) {
            return Err(if position.is_some() {
                UNVERIFIED_SEEK
            } else {
                MANUAL_PAUSE
            }
            .into());
        }
        Ok(())
    }

    pub async fn create_prepared_provider_party(
        &self,
        provider: &str,
        key: &str,
        url: &str,
        resume_id: Option<&str>,
    ) -> Result<AppSnapshot, String> {
        self.create_provider_party_checked(provider, key, url, resume_id, None)
            .await
    }

    pub(crate) async fn create_provider_party_checked(
        &self,
        provider: &str,
        key: &str,
        url: &str,
        resume_id: Option<&str>,
        owned: Option<&creation_tx::OwnedPartyCreation>,
    ) -> Result<AppSnapshot, String> {
        {
            let state = self.lock();
            if state.credentials.is_some() {
                return Err("Finish the active party before starting another one.".into());
            }
            if owned.is_some_and(|attempt| {
                !state
                    .room_creation
                    .matches(attempt, state.session_generation)
            }) {
                return Err(creation_tx::CREATE_CANCELLED.into());
            }
        }
        let resume = resume_id
            .map(|id| self.provider_resume_candidate(id))
            .transpose()?;
        let position = resume.as_ref().map(|saved| saved.position_ms);
        let fresh = self.refresh_provider_content(provider)?;
        let tab = prepared_tab(&fresh, provider, key)?;
        self.require_resume_identity(tab, resume.as_ref())?;
        Self::validate_streaming_launch(&self.lock(), provider, key, url, position)?;
        self.create_local_party_checked(
            None,
            true,
            None,
            Some((provider, key, url, position)),
            owned,
            None,
        )
        .await
    }

    pub fn validate_confirmed_provider_content(
        &self,
        provider: &str,
        key: &str,
    ) -> Result<(), String> {
        let chooser = self.refresh_provider_content(provider)?;
        let verified = chooser.selected.as_ref().is_some_and(|tab| {
            tab.identity.as_ref().is_some_and(|identity| {
                tab.evidence.as_ref().is_some_and(|evidence| {
                    evidence.valid_for(&identity.provider_id, &identity.content_id)
                })
            })
        });
        if !verified || !chooser.content_ready || chooser.confirmed_key.as_deref() != Some(key) {
            return Err("Preview and confirm the selected content, then wait for its video to be ready in the chosen browser.".into());
        }
        Ok(())
    }
}

/// Only the selected, unique player on the confirmed provider page may receive
/// a normal Pause or an in-range resume Seek. Other pages/media stay manual.
fn setup_action_expression(
    tab: &ContentTab,
    url: &url::Url,
    action: Action,
    position: Option<u64>,
) -> Option<String> {
    if !matches!(action, Action::Pause | Action::Seek) {
        return None;
    }
    let player = tab.player.as_ref()?;
    let expected_origin = serde_json::to_string(&url.origin().ascii_serialization()).ok()?;
    let expected_path = serde_json::to_string(url.path()).ok()?;
    let expected_doc = serde_json::to_string(&tab.document_id).ok()?;
    let queries: Vec<_> = url
        .query_pairs()
        .filter(|(key, _)| matches!(key.as_ref(), "v" | "eid" | "ep"))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let expected_query = serde_json::to_string(&queries).ok()?;
    let target = position.unwrap_or(player.position_ms);
    let guard_seek = if action == Action::Seek {
        format!("const at={target}/1000;if(!Array.from({{length:v.seekable.length}},(_,i)=>i).some(i=>v.seekable.start(i)<=at&&at<=v.seekable.end(i)))return 'REJECTED';")
    } else {
        String::new()
    };
    let duration = player.duration_ms;
    Some(format!(
        r#"(async()=>{{
            const u=new URL(location.href);
            if(location.origin!=={expected_origin}||location.pathname!=={expected_path}||
                String(performance.timeOrigin)!=={expected_doc}||
                {expected_query}.some(([k,x])=>u.searchParams.get(k)!==x))return 'REJECTED';
            const vs=[...document.querySelectorAll('video')].filter(v=>{{const b=v.getBoundingClientRect();return b.width>0&&b.height>0;}});
            if(vs.length!==1)return 'REJECTED'; const v=vs[0];
            if(({duration}>0&&(!Number.isFinite(v.duration)||Math.abs(v.duration*1000-{duration})>1500))||v.ended)return 'REJECTED';
            {guard_seek}
            return await ({});
        }})()"#,
        crate::providers::playback::action_expression(action, target)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guest_cannot_select_host_content() {
        let runtime = AppRuntime::new();
        runtime.lock().local_participant.role = "Guest".into();
        assert!(runtime
            .refresh_provider_content("youtube")
            .unwrap_err()
            .contains("host"));
    }
    #[test]
    fn missing_or_wrong_browser_cannot_reuse_a_confirmation() {
        let runtime = AppRuntime::new();
        assert!(runtime
            .validate_confirmed_provider_content("youtube", "old-key")
            .is_err());
        runtime.lock().provider.provider_id = Some("youtube".into());
        runtime.lock().provider_chooser.confirmed_key = Some("old-key".into());
        runtime.lock().provider_chooser.content_ready = true;
        assert!(runtime
            .validate_confirmed_provider_content("youtube", "old-key")
            .is_err());
        assert!(runtime.refresh_provider_content("netflix").is_err());
    }
    #[test]
    fn browser_ready_is_insufficient_for_room_creation() {
        let runtime = AppRuntime::new();
        runtime.update_provider_readiness(crate::providers::sync::ProviderReadiness::Ready);
        assert!(runtime.validate_provider_ready_for_room().is_err());
    }
    #[test]
    fn javascript_false_reaches_existing_strict_pause_recovery() {
        let runtime = AppRuntime::new();
        runtime.lock().room_state = RoomState::Playing;
        let error = crate::providers::sync::verify_action_result(
            &serde_json::json!({"result":{"value":false}}),
        )
        .unwrap_err();
        let mapped = crate::providers::sync::command_error_to_runtime_error(&error);
        AppRuntime::record_provider_command_failure(&runtime.inner, mapped);
        let snapshot = runtime.snapshot();
        assert!(snapshot.sync.strict_sync_paused);
        assert!(snapshot.error.is_some());
    }
}
