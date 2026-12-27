//! Local presentation/route preferences. This file contains no browser data,
//! login information, pairing material or live playback readiness.

pub mod requested_sites;

use super::*;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserChoice {
    #[default]
    Managed,
    Chrome,
    Edge,
    Safari,
}

impl BrowserChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Managed => "Movie Party managed Chromium",
            Self::Chrome => "Chrome",
            Self::Edge => "Edge",
            Self::Safari => "Safari",
        }
    }
    pub fn existing(self) -> bool {
        self != Self::Managed
    }
    pub fn companion_playback_route(self) -> crate::playback::runtime::PlaybackRoute {
        use crate::playback::runtime::PlaybackRoute;
        match self {
            Self::Safari => PlaybackRoute::SafariCompanion,
            Self::Chrome | Self::Edge => PlaybackRoute::Companion,
            Self::Managed => PlaybackRoute::ManagedChromium,
        }
    }
    pub fn from_paired_browser(browser: Option<&str>) -> Option<Self> {
        match browser {
            Some("Chrome") => Some(Self::Chrome),
            Some("Edge") => Some(Self::Edge),
            Some("Safari") => Some(Self::Safari),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct BrowserPreferences {
    pub preferred: BrowserChoice,
    pub allow_official_window: bool,
    pub overrides: BTreeMap<String, BrowserChoice>,
    pub connection_labels: BTreeMap<String, String>,
    // Explicit user confirmation; not proof of authentication or playback.
    pub confirmed_setup: BTreeMap<String, BrowserChoice>,
}

impl BrowserPreferences {
    pub fn choice(&self, provider: &str) -> BrowserChoice {
        self.overrides
            .get(provider)
            .copied()
            .unwrap_or(self.preferred)
    }
    fn validate(&self) -> Result<(), String> {
        let known = |key: &String| crate::providers::sync::provider_id_from_str(key).is_some();
        if !self.overrides.keys().all(known)
            || !self.confirmed_setup.keys().all(known)
            || !self.connection_labels.iter().all(|(key, label)| {
                matches!(key.as_str(), "chrome" | "edge" | "safari")
                    && !label.is_empty()
                    && label.chars().count() <= 48
                    && !label.contains(char::is_control)
            })
        {
            return Err("A browser preference or connection label is not valid.".into());
        }
        if !cfg!(target_os = "macos")
            && (self.preferred == BrowserChoice::Safari
                || self
                    .overrides
                    .values()
                    .any(|choice| *choice == BrowserChoice::Safari))
        {
            return Err("Safari is supported only on macOS.".into());
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct BrowserPreferenceStore {
    path: Option<PathBuf>,
    official_generation: u64,
    value: BrowserPreferences,
}

impl BrowserPreferenceStore {
    pub(super) fn playback_window_epoch(&self) -> Option<u64> {
        (self.value.allow_official_window && self.official_generation != u64::MAX)
            .then_some(self.official_generation)
    }
}

const HANDOFF_OFF: &str =
    "Separate windows are off. Turn on Allow website handoffs in Settings, or stay in Cinema.";

impl AppRuntime {
    pub(super) fn visible_handoff(
        &self,
        mut decision: crate::providers::link_capability::LinkDecision,
    ) -> crate::providers::link_capability::LinkDecision {
        use crate::providers::link_capability::{LinkAction, LinkReason};
        // Only the local opt-in can make this existing form actionable. Do not
        // mask an invalid title or change or grant any other player action.
        if decision.permits(LinkAction::OpenExternal)
            && self.with_official_window(|_| Ok(())).is_err()
        {
            decision
                .actions
                .retain(|action| *action != LinkAction::OpenExternal);
            decision.reason = LinkReason::SeparateWindowOff;
            decision.hint = HANDOFF_OFF;
        }
        decision
    }

    pub fn load_browser_preferences(&self, path: PathBuf) {
        let value = std::fs::read(&path)
            .ok()
            .filter(|bytes| bytes.len() <= 8192)
            .and_then(|bytes| serde_json::from_slice::<BrowserPreferences>(&bytes).ok())
            .filter(|settings| settings.validate().is_ok())
            .unwrap_or_default();
        let mut store = self
            .inner
            .browser_preferences
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Reload also invalidates confirmations that were pending for an older store.
        store.official_generation = store.official_generation.saturating_add(1);
        store.path = Some(path);
        store.value = value;
    }

    pub(super) fn with_official_window<T>(
        &self,
        action: impl FnOnce(u64) -> Result<T, String>,
    ) -> Result<T, String> {
        let store = self
            .inner
            .browser_preferences
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        action(store.playback_window_epoch().ok_or(HANDOFF_OFF)?)
    }
    pub fn browser_preferences(&self) -> BrowserPreferences {
        self.inner
            .browser_preferences
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .value
            .clone()
    }

    pub fn save_browser_preferences(
        &self,
        mut settings: BrowserPreferences,
    ) -> Result<BrowserPreferences, String> {
        settings.validate()?;
        let mut store = self
            .inner
            .browser_preferences
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // A request completing under a different route cannot carry the
        // previous route's sign-in preference into the new browser.
        for (provider, choice) in settings.confirmed_setup.clone() {
            if settings.choice(&provider) != choice {
                settings.confirmed_setup.remove(&provider);
            }
        }
        let path = store
            .path
            .as_ref()
            .ok_or("Movie Party settings storage is unavailable.")?;
        let parent = path
            .parent()
            .ok_or("Movie Party settings storage is unavailable.")?;
        std::fs::create_dir_all(parent).map_err(|_| "Could not prepare Movie Party settings.")?;
        let temporary = parent.join(format!("browser-preferences-{}.tmp", uuid::Uuid::now_v7()));
        let bytes =
            serde_json::to_vec(&settings).map_err(|_| "Could not encode browser preferences.")?;
        let write = (|| -> std::io::Result<()> {
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            std::fs::rename(&temporary, path)
        })();
        if write.is_err() {
            let _ = std::fs::remove_file(&temporary);
            return Err(
                "Could not save your browser preference; the previous choice is still active."
                    .into(),
            );
        }
        let handoff_changed = store.value.allow_official_window != settings.allow_official_window
            || store.value.preferred != settings.preferred
            || store.value.overrides != settings.overrides;
        if handoff_changed {
            store.official_generation = store.official_generation.saturating_add(1);
        }
        store.value = settings.clone();
        drop(store);
        if handoff_changed {
            self.inner.emit(self.snapshot());
        }
        Ok(settings)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserAvailability {
    pub choice: BrowserChoice,
    pub installed: bool,
    pub needs_containing_app: bool,
}

fn browser_executable(choice: BrowserChoice) -> Option<PathBuf> {
    if choice == BrowserChoice::Managed {
        return crate::providers::chrome::find_chrome(
            &crate::providers::chrome::default_chrome_candidates(),
        )
        .ok();
    }
    #[cfg(target_os = "macos")]
    {
        let candidates: &[&str] = match choice {
            BrowserChoice::Chrome => {
                &["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"]
            }
            BrowserChoice::Edge => {
                &["/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"]
            }
            BrowserChoice::Safari => &[
                "/Applications/Safari.app/Contents/MacOS/Safari",
                "/System/Applications/Safari.app/Contents/MacOS/Safari",
            ],
            BrowserChoice::Managed => &[],
        };
        candidates
            .iter()
            .map(PathBuf::from)
            .find(|path| path.is_file())
    }
    #[cfg(target_os = "windows")]
    {
        let relative = match choice {
            BrowserChoice::Chrome => "Google/Chrome/Application/chrome.exe",
            BrowserChoice::Edge => "Microsoft/Edge/Application/msedge.exe",
            _ => return None,
        };
        ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|root| PathBuf::from(root).join(relative))
            .find(|path| path.is_file())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    None
}

pub fn browser_availability() -> Vec<BrowserAvailability> {
    [
        BrowserChoice::Managed,
        BrowserChoice::Chrome,
        BrowserChoice::Edge,
        BrowserChoice::Safari,
    ]
    .into_iter()
    .map(|choice| BrowserAvailability {
        installed: browser_executable(choice).is_some(),
        choice,
        needs_containing_app: choice == BrowserChoice::Safari,
    })
    .collect()
}

/// This entry point is for a deliberate desktop button, never a remote event.
/// The browser owns the existing profile and all account/session behavior.
pub fn open_provider_destination(
    choice: BrowserChoice,
    provider: &str,
    url: &str,
) -> Result<(), String> {
    if !choice.existing() || !crate::providers::content::provider_page(provider, url) {
        return Err("That provider destination is not supported.".into());
    }
    let executable = browser_executable(choice)
        .ok_or_else(|| format!("{} is not available on this computer.", choice.label()))?;
    #[cfg(target_os = "macos")]
    let mut launcher = {
        let bundle = match choice {
            BrowserChoice::Chrome => "com.google.Chrome",
            BrowserChoice::Edge => "com.microsoft.edgemac",
            BrowserChoice::Safari => "com.apple.Safari",
            BrowserChoice::Managed => unreachable!("checked"),
        };
        let _ = executable;
        let mut command = std::process::Command::new("/usr/bin/open");
        command.args(["-b", bundle, url]);
        command
    };
    #[cfg(not(target_os = "macos"))]
    let mut launcher = {
        let mut command = crate::process::quiet_command(executable);
        command.arg(url);
        command
    };
    let mut child = launcher
        .spawn()
        .map_err(|_| format!("Could not open {}.", choice.label()))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_choices_and_explicit_per_provider_override_survive_reload_without_sign_in_data() {
        let dir = std::env::temp_dir().join(format!("m32a-preferences-{}", uuid::Uuid::now_v7()));
        let path = dir.join("browser-preferences.json");
        let runtime = AppRuntime::new_without_emitter();
        runtime.load_browser_preferences(path.clone());
        let settings = BrowserPreferences {
            preferred: BrowserChoice::Chrome,
            allow_official_window: true,
            overrides: [("netflix".into(), BrowserChoice::Edge)].into(),
            connection_labels: [("edge".into(), "Movie profile".into())].into(),
            confirmed_setup: [("netflix".into(), BrowserChoice::Chrome)].into(),
        };
        let saved = runtime.save_browser_preferences(settings).unwrap();
        assert_eq!(saved.choice("prime"), BrowserChoice::Chrome);
        assert_eq!(saved.choice("netflix"), BrowserChoice::Edge);
        assert!(saved.confirmed_setup.is_empty());
        let restarted = AppRuntime::new_without_emitter();
        restarted.load_browser_preferences(path);
        assert_eq!(restarted.browser_preferences(), saved);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn three_extension_browser_labels_resolve_only_to_their_own_routes() {
        for (name, expected) in [
            ("Chrome", BrowserChoice::Chrome),
            ("Edge", BrowserChoice::Edge),
            ("Safari", BrowserChoice::Safari),
        ] {
            assert_eq!(
                BrowserChoice::from_paired_browser(Some(name)),
                Some(expected)
            );
            assert!(expected.existing());
        }
        assert_eq!(BrowserChoice::from_paired_browser(Some("Other")), None);
        assert!(!BrowserChoice::Managed.existing());
    }
}
