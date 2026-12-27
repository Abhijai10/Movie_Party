//! Compatibility commands have no current UI callers, but remain native entry
//! points. A request never authorizes a new browser solely by naming a provider.
use super::*;
use crate::providers::{content, sync};
const CHANGED: &str = "The requested browser or title changed. Choose it again.";

#[derive(Clone)]
pub(crate) struct PendingWindow {
    runtime: AppRuntime,
    provider: String,
    url: String,
    chooser_key: Option<String>,
    owned: ProviderActionOrigin,
    retired_verified_chooser: bool,
    privacy_epoch: u64,
    room_host: bool,
    title: Option<String>,
    lease: Option<String>,
    consent_generation: u64,
    since: Instant,
}
pub(crate) struct ConfirmedWindow(PendingWindow);
/// Cannot launch anything: only binds a completed startup to its old owner.
pub(crate) struct Completion(PendingWindow);
impl Completion {
    pub(super) fn current(&self, state: &AppRuntimeState) -> Result<(), String> {
        self.0.check(state, || ())
    }
}

impl PendingWindow {
    pub(crate) fn prepare(
        runtime: &AppRuntime,
        provider: &str,
        url: &str,
        key: Option<&str>,
    ) -> Result<Self, String> {
        sync::require_authorized_provider_session(provider)?;
        if !content::provider_page(provider, url) {
            return Err("Unsupported browser destination.".into());
        }
        let s = runtime.lock();
        let this = Self {
            runtime: runtime.clone(),
            provider: provider.into(),
            url: url.into(),
            chooser_key: key.map(str::to_owned),
            retired_verified_chooser: false,
            owned: ProviderActionOrigin::capture(&s),
            privacy_epoch: s.manual_website_privacy_epoch,
            room_host: AppRuntime::is_host_role(&s),
            title: AppRuntime::selected_provider(&s).map(|p| p.canonical_url),
            lease: s.youtube.lease.clone(),
            consent_generation: runtime.with_official_window(Ok)?,
            since: Instant::now(),
        };
        this.check(&s, || ())?;
        Ok(this)
    }
    fn check<T>(&self, s: &AppRuntimeState, f: impl FnOnce() -> T) -> Result<T, String> {
        let title = AppRuntime::selected_provider(s).map(|p| p.canonical_url);
        if self.since.elapsed() >= Duration::from_secs(60)
            || s.shutting_down
            || s.privacy_mode
            || s.manual_website_privacy_epoch != self.privacy_epoch
            || !self.owned.owns(s)
            || self.room_host != AppRuntime::is_host_role(s)
            || self.title != title
            || self.lease != s.youtube.lease
            || (s.credentials.is_some()
                && (!self.room_host || title.as_ref().is_some_and(|u| u != &self.url)))
        {
            return Err(CHANGED.into());
        }
        if let Some(key) = self.chooser_key.as_deref() {
            s.provider_chooser
                .confirmed_url(&self.provider, key, &self.url)?;
        } else if self.retired_verified_chooser {
            if s.provider_chooser.confirmed_key.is_some() {
                return Err(CHANGED.into());
            }
        } else if s.credentials.is_some() && title.as_deref() != Some(&self.url) {
            return Err(CHANGED.into());
        }
        self.runtime.with_official_window(|g| {
            if g == self.consent_generation {
                Ok(f())
            } else {
                Err(CHANGED.into())
            }
        })
    }
    pub(crate) fn confirm(
        self,
        ask: impl FnOnce(&str) -> bool,
    ) -> Result<Option<ConfirmedWindow>, String> {
        let rt = self.runtime.clone();
        let _only = rt
            .inner
            .official_dialog
            .try_acquire()
            .map_err(|_| "Another title confirmation is open.".to_string())?;
        self.check(&rt.lock(), || ())?;
        if !ask(&self.url) {
            return Ok(None);
        }
        self.check(&rt.lock(), || ())?;
        Ok(Some(ConfirmedWindow(self)))
    }
}
impl ConfirmedWindow {
    pub(crate) fn completion(&self) -> Completion {
        Completion(self.0.clone())
    }
    pub(crate) fn dispatch<T>(self, effect: impl FnOnce() -> T) -> Result<T, String> {
        self.0.check(&self.0.runtime.lock(), effect)
    }
    pub(crate) fn retire_previous(&mut self) -> Result<(), String> {
        let rt = self.0.runtime.clone();
        let retired = {
            let mut s = rt.lock();
            self.0.check(&s, || ())?;
            bump_chrome_generation(&mut s);
            let old = s.chrome_session.take();
            // The existing retirement intentionally clears the old chooser.
            // Its confirmed identity was checked above. Preserve this one exact
            // destination; never let the replacement supply a new one.
            self.0.retired_verified_chooser = self.0.chooser_key.take().is_some();
            self.0.owned = ProviderActionOrigin::capture(&s);
            old
        };
        if let Some(mut old) = retired {
            old.close_gracefully();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    const HOME: &str = "https://www.youtube.com/";
    fn owner() -> (AppRuntime, PathBuf) {
        let r = AppRuntime::new_without_emitter();
        let path =
            std::env::temp_dir().join(format!("mp-legacy-opt-in-{}.json", uuid::Uuid::now_v7()));
        r.load_browser_preferences(path.clone());
        let mut p = r.browser_preferences();
        p.allow_official_window = true;
        r.save_browser_preferences(p).unwrap();
        (r, path)
    }
    #[test]
    fn b1_legacy_launcher_honours_native_opt_in_and_explicit_yes() {
        let r = AppRuntime::new_without_emitter();
        assert!(PendingWindow::prepare(&r, "youtube", HOME, None).is_err());
        let (r, path) = owner();
        assert!(PendingWindow::prepare(&r, "netflix", HOME, None).is_err());
        assert!(PendingWindow::prepare(&r, "youtube", "https://example.invalid/", None).is_err());
        let n = Cell::new(0);
        let pending = || PendingWindow::prepare(&r, "youtube", HOME, None).unwrap();
        assert!(pending().confirm(|_| false).unwrap().is_none());
        let mut permit = pending().confirm(|u| u == HOME).unwrap().unwrap();
        permit.retire_previous().unwrap();
        permit.dispatch(|| n.set(n.get() + 1)).unwrap();
        assert_eq!(n.get(), 1);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn b1_legacy_launcher_rechecks_owner_scope_after_prompt_and_at_dispatch() {
        let (r, path) = owner();
        let pending = || PendingWindow::prepare(&r, "youtube", HOME, None).unwrap();
        assert!(pending()
            .confirm(|_| {
                let mut s = r.lock();
                s.session_generation += 1;
                true
            })
            .is_err());
        let mut old = pending().confirm(|_| true).unwrap().unwrap();
        old.retire_previous().unwrap();
        let mut p = r.browser_preferences();
        p.allow_official_window = false;
        r.save_browser_preferences(p).unwrap();
        let count = Cell::new(0);
        assert!(old.dispatch(|| count.set(1)).is_err());
        assert_eq!(count.get(), 0);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn b1_expired_dialog_overlap_and_retired_startup_cannot_claim_new_owner() {
        let (r, path) = owner();
        let request = || PendingWindow::prepare(&r, "youtube", HOME, None).unwrap();
        let mut expired = request();
        expired.since = Instant::now() - Duration::from_secs(61);
        assert!(expired.confirm(|_| panic!("expired prompt")).is_err());
        let second = request();
        let first = request()
            .confirm(|_| {
                assert!(second
                    .confirm(|_| panic!("overlapping native prompt"))
                    .is_err());
                true
            })
            .unwrap()
            .unwrap();
        let receipt = first.completion();
        first.dispatch(|| ()).unwrap();
        r.lock().session_generation += 1;
        assert!(receipt.current(&r.lock()).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
