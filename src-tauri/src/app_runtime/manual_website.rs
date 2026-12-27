//! P2 fallback: a room for chat/call while people play an authorized site
//! themselves. A browser handoff is a local, separate, explicit command.
//! Never import a live profile, an origin's session or a browser automation route.
use super::*;
use crate::providers::{
    destination::{remote_destination_is_public, resolve_destination_addresses},
    generic_source::SafeDestination,
};
use std::net::IpAddr;

pub(crate) const MODE: &str = "MANUAL_WEBSITE";
const BAD_ADDRESS: &str = "MP-WEB-001 Use a public HTTPS page without sign-in details, a query, or a private address. Open private links yourself.";
pub(super) const NOT_CURRENT: &str =
    "MP-WEB-002 The manual website room changed. Return to its lobby.";
pub(crate) const MANUAL_ONLY: &str =
    "MP-WEB-003 This website plays separately. Use your browser's controls; Movie Party doesn't sync its playback.";

pub(crate) enum SupplementalRoomSource {
    None,
    Direct(direct_video::PreparedDirect),
    Youtube(crate::providers::content::ContentIdentity),
    ManualWebsite,
    LocalResume(String),
}
impl SupplementalRoomSource {
    pub(super) fn direct_identity(&self) -> Option<crate::media::direct::DirectIdentity> {
        match self {
            Self::Direct(direct) => Some(direct.identity.clone()),
            Self::None | Self::ManualWebsite | Self::Youtube(_) | Self::LocalResume(_) => None,
        }
    }
}

fn candidate_page(raw: &str) -> Result<url::Url, String> {
    let input = raw.trim();
    if input.is_empty() || input.len() > 8_192 || input.bytes().any(|byte| byte.is_ascii_control())
    {
        return Err(BAD_ADDRESS.into());
    }
    use crate::providers::link_capability::{decide, LinkAction, LinkIntent};
    decide(input, LinkIntent::ManualRoom, None).require(LinkAction::OpenExternal)?;
    let destination = SafeDestination::parse(input).map_err(|_| BAD_ADDRESS)?;
    let safe_page = destination.shareable_address().ok_or(BAD_ADDRESS)?;
    let parsed = url::Url::parse(safe_page).map_err(|_| BAD_ADDRESS)?;
    if parsed.scheme() != "https" {
        return Err(BAD_ADDRESS.into());
    }
    Ok(parsed)
}

fn external_url(raw: &str, resolve: &dyn Fn(&str, u16) -> Vec<IpAddr>) -> Result<url::Url, String> {
    let parsed = candidate_page(raw)?;
    if !remote_destination_is_public(&parsed, resolve) {
        return Err(BAD_ADDRESS.into());
    }
    Ok(parsed)
}

impl AppRuntime {
    pub(crate) async fn create_manual_website_party(
        &self,
        attempt: &creation_tx::OwnedPartyCreation,
    ) -> Result<AppSnapshot, String> {
        self.create_local_party_checked(
            None,
            false,
            None,
            None,
            Some(attempt),
            None,
            SupplementalRoomSource::ManualWebsite,
        )
        .await
    }

    pub(crate) async fn open_manual_website<F: std::future::Future<Output = bool>>(
        &self,
        url: String,
        scope: &crate::providers::link_capability::RoomLinkScope,
        confirm: impl FnOnce(String) -> F,
        open: impl FnOnce(&url::Url) -> Result<(), String> + Send + 'static,
    ) -> Result<AppSnapshot, String> {
        self.open_manual_website_confirmed(
            url,
            Some(scope),
            resolve_destination_addresses,
            confirm,
            open,
        )
        .await
    }

    #[cfg(test)]
    async fn open_manual_website_with(
        &self,
        url: String,
        resolve: impl Fn(&str, u16) -> Vec<IpAddr> + Send + Sync + 'static,
        open: impl FnOnce(&url::Url) -> Result<(), String> + Send + 'static,
    ) -> Result<AppSnapshot, String> {
        self.open_manual_website_scoped(url, None, resolve, open)
            .await
    }
    #[cfg(test)]
    async fn open_manual_website_scoped(
        &self,
        url: String,
        scope: Option<&crate::providers::link_capability::RoomLinkScope>,
        resolve: impl Fn(&str, u16) -> Vec<IpAddr> + Send + Sync + 'static,
        open: impl FnOnce(&url::Url) -> Result<(), String> + Send + 'static,
    ) -> Result<AppSnapshot, String> {
        self.open_manual_website_confirmed(url, scope, resolve, |_| std::future::ready(true), open)
            .await
    }
    async fn open_manual_website_confirmed<F: std::future::Future<Output = bool>>(
        &self,
        url: String,
        scope: Option<&crate::providers::link_capability::RoomLinkScope>,
        resolve: impl Fn(&str, u16) -> Vec<IpAddr> + Send + Sync + 'static,
        confirm: impl FnOnce(String) -> F,
        open: impl FnOnce(&url::Url) -> Result<(), String> + Send + 'static,
    ) -> Result<AppSnapshot, String> {
        let current_owner = || {
            let state = self.lock();
            if !Self::has_live_room(&state)
                || state.provider.mode != MODE
                || state.shutting_down
                || state.privacy_mode
                || scope.is_some_and(|s| {
                    s.session_generation != state.session_generation || s.media_id.is_some()
                })
            {
                return Err(NOT_CURRENT.into());
            }
            self.with_official_window(|pref| {
                Ok((
                    state.session_generation,
                    state.manual_website_privacy_epoch,
                    pref,
                ))
            })
        };
        let owner = current_owner()?;
        let _dialog = self
            .inner
            .official_dialog
            .try_acquire()
            .map_err(|_| "Another title confirmation is open.".to_owned())?;
        let page = candidate_page(&url)?;
        let offered = Instant::now();
        if !confirm(page.to_string()).await {
            return Ok(self.snapshot());
        }
        if current_owner()? != owner || offered.elapsed() >= Duration::from_secs(60) {
            return Err(NOT_CURRENT.into());
        }
        static HANDOFF: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        let permit = HANDOFF
            .try_acquire()
            .map_err(|_| "MP-WEB-005 A browser request is already in progress.".to_owned())?;
        let lookup = tokio::task::spawn_blocking(move || {
            // A slow system resolver cannot pile up extra workers. It can
            // finish after the deadline, but it owns no browser handoff.
            let _permit = permit;
            external_url(&url, &resolve)
        });
        let page = tokio::time::timeout(Duration::from_secs(5), lookup)
            .await
            .map_err(|_| "MP-WEB-006 The address check timed out. Try again.".to_owned())?
            .map_err(|_| "MP-WEB-004 Could not check the website address.".to_owned())??;
        let current = self.lock();
        if (
            current.session_generation,
            current.manual_website_privacy_epoch,
        ) != (owner.0, owner.1)
            || current.shutting_down
            || current.provider.mode != MODE
            || current.privacy_mode
            || !Self::has_live_room(&current)
        {
            return Err(NOT_CURRENT.into());
        }
        // The OS handoff only spawns. No network, wait, or polling under lock.
        self.with_official_window(|pref| {
            if pref != owner.2 || offered.elapsed() >= Duration::from_secs(60) {
                return Err(NOT_CURRENT.into());
            }
            open(&page).map_err(|_| "MP-WEB-004 Could not open your default browser.".to_owned())
        })?;
        Ok(snapshot_from_state(&current))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::quic::ServerResponse;
    use std::sync::atomic::AtomicUsize;

    fn public_answer(_: &str, _: u16) -> Vec<IpAddr> {
        vec![IpAddr::from([8, 8, 8, 8])]
    }

    #[test]
    fn p2_manual_fallback_validates_a_public_page_without_requesting_it() {
        let ordinary = "https://cinema.example.com/playlist/open-film";
        assert_eq!(
            external_url(ordinary, &public_answer).unwrap().as_str(),
            ordinary
        );
        for value in [
            "http://cinema.example.com/film",
            "https://cinema.example.com/film?view=private",
            "https://cinema.example.com/token/film",
            "https://cinema.example.com/film#session",
            "https://alice@cinema.example.com/film",
            "file:///owned/film.html",
        ] {
            assert!(external_url(value, &public_answer).is_err(), "{value}");
        }
        assert!(external_url(ordinary, &|_, _| Vec::new()).is_err());
        assert!(external_url("https://cinejoy.pk/", &|_, _| panic!(
            "blocked origin reached DNS"
        ))
        .unwrap_err()
        .contains("not an approved source"));
    }

    struct Fixture {
        path: PathBuf,
        previous_loopback: Option<std::ffi::OsString>,
    }
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("mp-p2-{}", Uuid::now_v7()));
            std::fs::create_dir_all(&path).unwrap();
            let previous_loopback = std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK");
            std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
            Self {
                path,
                previous_loopback,
            }
        }
        fn runtime(&self, role: &str) -> AppRuntime {
            let r = AppRuntime::new_with_key_store_for_test(Arc::new(
                crate::secure::FakeKeyStore::new(),
            ));
            r.init_db_at_path(&self.path.join(format!("{role}.sqlite")));
            r.init_cache_root_for_test(self.path.join(format!("{role}-cache")));
            r.load_browser_preferences(self.path.join(format!("{role}-settings.json")));
            r
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            if let Some(old) = self.previous_loopback.take() {
                std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", old);
            } else {
                std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
            }
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    async fn observe(label: &str, condition: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(6), async {
            while !condition() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("could not observe {label}"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn p2_manual_room_carries_chat_and_call_never_autolaunches_or_presents_ready() {
        let _network = super::super::tests::loopback_env_lock().lock().await;
        let fixture = Fixture::new();
        let host = fixture.runtime("host");
        let guest = fixture.runtime("guest");
        let launches = Arc::new(AtomicUsize::new(0));
        for runtime in [&host, &guest] {
            let launches = launches.clone();
            runtime.set_room_browser_launcher(Arc::new(move |_, _| {
                launches.fetch_add(1, Ordering::Relaxed);
                Err("test launcher never opens a user browser".into())
            }));
        }
        let attempt = host
            .begin_owned_creation("abcdef1234567890abcdef1234567890")
            .unwrap();
        let hosted = host.create_manual_website_party(&attempt).await.unwrap();
        assert_eq!(hosted.provider.mode, MODE);
        let guest_side = guest
            .join_party(hosted.room.invite_code.clone().unwrap())
            .await
            .unwrap();
        assert_eq!(guest_side.provider.mode, MODE);
        assert!(guest_side.provider.manual_sync);
        assert_eq!(launches.load(Ordering::Relaxed), 0);
        assert!(guest_side.media.is_none() && guest_side.direct_video.is_none());
        assert!(guest_side.transfer.is_none() && guest.lock().guest_cache.is_none());

        let client = guest.lock().client.clone().unwrap();
        assert!(matches!(
            client.send_ready_state(true, 5_000).await.unwrap(),
            ServerResponse::ReadyAck { ready: false }
        ));
        assert!(matches!(
            client.send_buffer_status(0, 0, true).await.unwrap(),
            ServerResponse::BufferAck { accepted: false }
        ));
        assert_eq!(host.host_play().room.state, "LOBBY");
        assert_eq!(guest.set_ready().screen, "LOBBY");
        assert_eq!(guest.enter_cinema().screen, "LOBBY");
        assert!(host.snapshot().sync.pending_operation.is_none());

        let url = "https://cinema.example.com/trailer";
        let live = crate::providers::link_capability::RoomLinkScope {
            session_generation: guest_side.session_generation,
            media_id: None,
        };
        let offered = |r: &AppRuntime| {
            r.resolve_link_capability(
                url,
                crate::providers::link_capability::LinkIntent::ManualRoom,
                Some(&live),
                None,
            )
        };
        assert!(
            !offered(&guest).permits(crate::providers::link_capability::LinkAction::OpenExternal),
            "A current manual room cannot advertise a handoff disabled on this device"
        );

        assert!(guest
            .open_manual_website_confirmed(
                url.into(),
                None,
                |_, _| panic!("off: DNS"),
                |_| -> std::future::Ready<bool> { panic!("off: dialog") },
                |_| panic!("off: effect")
            )
            .await
            .unwrap_err()
            .contains("windows are off"));
        let mut pref = guest.browser_preferences();
        pref.allow_official_window = true;
        guest.save_browser_preferences(pref).unwrap();
        assert!(
            offered(&guest).permits(crate::providers::link_capability::LinkAction::OpenExternal)
        );
        assert!(!host.browser_preferences().allow_official_window);
        assert!(guest
            .open_manual_website_confirmed(
                url.into(),
                None,
                |_, _| panic!("cancel: DNS"),
                |shown| std::future::ready({
                    assert_eq!(shown, url);
                    false
                }),
                |_| panic!("declined: effect")
            )
            .await
            .is_ok());
        assert!(guest
            .open_manual_website_confirmed(
                url.into(),
                None,
                |_, _| panic!("retired: DNS"),
                |shown| std::future::ready({
                    assert_eq!(shown, url);
                    guest.set_privacy_mode(true);
                    guest.set_privacy_mode(false);
                    true
                }),
                |_| panic!("retired: effect")
            )
            .await
            .is_err());
        assert!(!host.browser_preferences().allow_official_window);
        let stale = crate::providers::link_capability::RoomLinkScope {
            session_generation: guest_side.session_generation.wrapping_add(1),
            media_id: None,
        };
        let owned = crate::providers::link_capability::RoomLinkScope {
            session_generation: guest_side.session_generation,
            media_id: None,
        };
        assert!(!guest
            .resolve_link_capability(
                "https://cinema.example.com/trailer",
                crate::providers::link_capability::LinkIntent::ManualRoom,
                Some(&stale),
                None,
            )
            .permits(crate::providers::link_capability::LinkAction::OpenExternal));
        assert!(guest
            .open_manual_website_scoped(
                "https://cinema.example.com/trailer".into(),
                Some(&stale),
                |_, _| panic!("old scope reached DNS"),
                |_| panic!("old scope launched browser")
            )
            .await
            .is_err());
        assert!(guest
            .open_manual_website_scoped(
                "https://cinejoy.pk/synthetic".into(),
                Some(&owned),
                |_, _| panic!("blocked site reached DNS"),
                |_| panic!("blocked site launched browser")
            )
            .await
            .unwrap_err()
            .contains("not an approved source"));
        let checked = launches.clone();
        let handed = guest
            .open_manual_website_with(
                "https://cinema.example.com/trailer".into(),
                public_answer,
                move |url| {
                    assert_eq!(url.as_str(), "https://cinema.example.com/trailer");
                    checked.fetch_add(1, Ordering::Relaxed);
                    Ok(()) // This is the injected OS sink, not any installed browser.
                },
            )
            .await
            .unwrap();
        assert_eq!(launches.load(Ordering::Relaxed), 1);
        assert_eq!(handed.session_generation, guest_side.session_generation);
        assert!(!serde_json::to_string(&handed)
            .unwrap()
            .contains("cinema.example.com"));
        host.send_chat_message("Watch on your device".into())
            .await
            .unwrap();
        guest
            .submit_call_signal(
                CallSignal {
                    signal_type: CallSignalType::Offer,
                    data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.into(),
                },
                None,
            )
            .unwrap();
        observe("chat and directed call signaling", || {
            guest
                .snapshot()
                .chat
                .iter()
                .any(|line| line.body == "Watch on your device")
                && host
                    .snapshot()
                    .call_signals
                    .iter()
                    .any(|signal| signal.signal_type == "OFFER")
        })
        .await;

        guest.set_ghost_mode(true);
        assert!(guest.snapshot().ghost_mode && !guest.snapshot().privacy_mode);
        guest.set_privacy_mode(true);
        assert!(guest.snapshot().privacy_mode && guest.snapshot().call_signals.is_empty());
        let invalid = guest
            .open_manual_website_with(
                "https://cinema.example.com/trailer".into(),
                |_, _| panic!("Privacy must refuse before DNS"),
                |_| panic!("Privacy must not open a browser"),
            )
            .await
            .unwrap_err();
        assert!(invalid.starts_with("MP-WEB-002"));
        guest.set_privacy_mode(false);
        assert!(guest.snapshot().ghost_mode);
        guest.set_ghost_mode(false);

        // Resolving after Privacy was enabled (even if disabled again), or
        // after leaving, must not re-use the old one-shot browser approval.
        for leave in [false, true] {
            let (reached_tx, reached) = tokio::sync::oneshot::channel();
            let reached_tx = Mutex::new(Some(reached_tx));
            let (release, wait) = std::sync::mpsc::sync_channel::<()>(1);
            let wait = Mutex::new(wait);
            let guest_copy = guest.clone();
            let postponed = tokio::spawn(async move {
                guest_copy
                    .open_manual_website_with(
                        "https://cinema.example.com/next".into(),
                        move |_, _| {
                            reached_tx.lock().unwrap().take().unwrap().send(()).unwrap();
                            wait.lock()
                                .unwrap()
                                .recv_timeout(Duration::from_secs(3))
                                .unwrap();
                            public_answer("", 443)
                        },
                        |_| panic!("retired handoff cannot open an external website"),
                    )
                    .await
            });
            tokio::time::timeout(Duration::from_secs(3), reached)
                .await
                .unwrap()
                .unwrap();
            if leave {
                guest.leave_party();
            } else {
                guest.set_privacy_mode(true);
                guest.set_privacy_mode(false);
            }
            release.send(()).unwrap();
            assert!(postponed
                .await
                .unwrap()
                .unwrap_err()
                .starts_with("MP-WEB-002"));
        }
        host.leave_party();
    }
}
