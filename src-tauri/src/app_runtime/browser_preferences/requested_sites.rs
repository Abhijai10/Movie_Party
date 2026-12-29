//! User's local watch-site wishlist. Not an allowlist. No DNS, HTTP, browser or room calls.
use super::*;
use crate::providers::{
    destination::is_public_host,
    link_capability::{origin_kind, OriginKind},
};
use std::collections::BTreeSet;
use std::io::{Read, Write};
const MAX: usize = 24;
const MAX_BYTES: u64 = 8192;
const INPUT: &str =
    "Use a public HTTPS homepage only, without a port, path, query or sign-in details.";
const STORAGE: &str = "Could not read the saved website list. No changes were made.";
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum RequestedSiteEdit {
    List,
    Add { homepage: String },
    Remove { homepage: String },
}
fn homepage(s: &str) -> Result<String, String> {
    let s = s.trim();
    // Require the literal bare homepage, not a URL that only normalizes to one.
    let (_, rest) = s
        .split_once("://")
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("https"))
        .ok_or(INPUT)?;
    let raw = rest.strip_suffix('/').unwrap_or(rest);
    if raw.len() > 253
        || raw.ends_with('.')
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(INPUT.into());
    }
    let lower = raw.to_ascii_lowercase();
    let u = url::Url::parse(&format!("https://{lower}/")).map_err(|_| INPUT)?;
    if !matches!(u.host(),Some(url::Host::Domain(name)) if name==lower && is_public_host(name))
        || lower.split('.').any(|l| l.starts_with("xn--"))
        || [
            ".arpa",
            ".test",
            ".invalid",
            ".localhost",
            ".example",
            ".onion",
            ".ts.net",
            ".corp",
            ".home",
        ]
        .iter()
        .any(|s| lower.ends_with(s))
    {
        return Err(INPUT.into());
    }
    if matches!(origin_kind(&u), OriginKind::Blocked) {
        return Err("This site is excluded from Movie Party.".into());
    }
    Ok(format!("https://{lower}"))
}
/// Only the existing exact local route classifier is used. A saved homepage
/// never grants playback, browser permission, title readiness or an account.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RequestedSiteRoute {
    OfficialVideoLinkRequired,
    ManualWebsiteOnly,
    PublisherIntegrationUnavailable,
    UnverifiedOrigin,
}
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RequestedSiteView {
    homepage: String,
    route: RequestedSiteRoute,
    contacted: bool,
    in_cinema_enabled: bool,
}
fn site_view(stored: String) -> Result<RequestedSiteView, String> {
    if homepage(&stored)? != stored {
        return Err(STORAGE.into());
    }
    let url = url::Url::parse(&stored).map_err(|_| STORAGE)?;
    let route = match origin_kind(&url) {
        OriginKind::Blocked => return Err("This site is excluded from Movie Party.".into()),
        OriginKind::Youtube => RequestedSiteRoute::OfficialVideoLinkRequired,
        OriginKind::Subscription => RequestedSiteRoute::ManualWebsiteOnly,
        OriginKind::VimeoPage => RequestedSiteRoute::PublisherIntegrationUnavailable,
        OriginKind::Other => RequestedSiteRoute::UnverifiedOrigin,
    };
    Ok(RequestedSiteView {
        homepage: stored,
        route,
        contacted: false,
        in_cinema_enabled: false,
    })
}

fn apply(path: &Path, edit: RequestedSiteEdit) -> Result<Vec<String>, String> {
    let mut sites: BTreeSet<String> = match std::fs::File::open(path) {
        Ok(f) => {
            let mut bytes = vec![];
            f.take(MAX_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| STORAGE)?;
            if bytes.len() as u64 > MAX_BYTES {
                return Err(STORAGE.into());
            }
            let entries: Vec<String> = serde_json::from_slice(&bytes).map_err(|_| STORAGE)?;
            let canonical: BTreeSet<_> = entries.iter().cloned().collect();
            if entries.len() > MAX
                || canonical.len() != entries.len()
                || entries.iter().any(|s| homepage(s).as_ref() != Ok(s))
            {
                return Err(STORAGE.into());
            }
            canonical
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeSet::new(),
        Err(_) => return Err(STORAGE.into()),
    };
    let changed = match edit {
        RequestedSiteEdit::List => false,
        RequestedSiteEdit::Add { homepage: s } => {
            let v = homepage(&s)?;
            if sites.len() >= MAX && !sites.contains(&v) {
                return Err("The local list is full. Remove a site first.".into());
            }
            sites.insert(v)
        }
        RequestedSiteEdit::Remove { homepage: s } => sites.remove(&homepage(&s)?),
    };
    if changed {
        let parent = path.parent().ok_or(STORAGE)?;
        std::fs::create_dir_all(parent).map_err(|_| STORAGE)?;
        let tmp = parent.join(format!("requested-sites-{}.tmp", uuid::Uuid::now_v7()));
        let mut opts = std::fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).map_err(|_| STORAGE)?;
        let res = (|| -> std::io::Result<()> {
            f.write_all(&serde_json::to_vec(&sites)?)?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, path)
        })();
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
            return Err(STORAGE.into());
        }
    }
    Ok(sites.into_iter().collect())
}
impl AppRuntime {
    pub fn requested_sites(&self, edit: RequestedSiteEdit) -> Result<Vec<String>, String> {
        let store = self
            .inner
            .browser_preferences
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let base = store.path.as_ref().ok_or(STORAGE)?;
        apply(&base.with_file_name("requested-sites-v1.json"), edit)
    }
    pub fn requested_site_statuses(
        &self,
        edit: RequestedSiteEdit,
    ) -> Result<Vec<RequestedSiteView>, String> {
        self.requested_sites(edit)?
            .into_iter()
            .map(site_view)
            .collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn site_registry_accepts_only_literal_public_homepages() {
        assert_eq!(
            homepage(" HTTPS://WWW.Example.ORG/ ").unwrap(),
            "https://www.example.org"
        );
        for v in [
            "http://example.org",
            "https://s.example.org/watch",
            "https://example.org?private=yes",
            "https://example.org#f",
            "https://x@example.org",
            "https://example.org:443/",
            "https://127.0.0.1",
            "https://8.8.8.8",
            "https://127.1",
            "https://[::1]",
            "https://mydevice.ts.net",
            "https://private.local",
            "https://example.org/../",
            "https://*.example.org",
            "https://sub.cinejoy.pk",
            "https://not.owned.invalid",
            "https://a.corp",
            "https://x.example.org.",
            "https://xn--bcher-kva.de",
            "https://a\\b.org",
        ] {
            assert!(homepage(v).is_err(), "{v}");
        }
    }
    #[test]
    fn requested_site_status_is_static_exact_origin_evidence_never_a_playback_grant() {
        use RequestedSiteRoute::*;
        for (origin, expected) in [
            ("https://www.youtube.com", OfficialVideoLinkRequired),
            ("https://www.netflix.com", ManualWebsiteOnly),
            ("https://vimeo.com", PublisherIntegrationUnavailable),
            ("https://example.org", UnverifiedOrigin),
            ("https://youtube.com.example.org", UnverifiedOrigin),
            ("https://netflix.com.example.org", UnverifiedOrigin),
        ] {
            let view = site_view(origin.into()).unwrap();
            assert_eq!(view.route, expected);
            assert!(!view.contacted && !view.in_cinema_enabled);
            let data = serde_json::to_value(view).unwrap();
            assert_eq!(data["homepage"], origin);
            assert_eq!(data["contacted"], false);
            assert_eq!(data["inCinemaEnabled"], false);
        }
        assert!(site_view("https://cinejoy.pk".into()).is_err());
        assert!(site_view("https://example.org/secret?token=x".into()).is_err());
    }
    #[test]
    fn site_registry_changes_only_the_separate_local_store() {
        let dir = std::env::temp_dir().join(uuid::Uuid::now_v7().to_string());
        let p = dir.join("sites.json");
        assert!(apply(&p, RequestedSiteEdit::List).unwrap().is_empty());
        assert!(!dir.exists());
        let add = |s: &str| RequestedSiteEdit::Add { homepage: s.into() };
        for v in ["https://example.org", "https://EXAMPLE.org/"] {
            assert_eq!(apply(&p, add(v)).unwrap(), ["https://example.org"]);
        }
        for n in 1..MAX {
            apply(&p, add(&format!("https://watch{n}.example.org"))).unwrap();
        }
        let prior = std::fs::read(&p).unwrap();
        assert!(apply(&p, add("https://last.example.org")).is_err());
        assert_eq!(std::fs::read(&p).unwrap(), prior);
        assert_eq!(
            apply(
                &p,
                RequestedSiteEdit::Remove {
                    homepage: "https://example.org".into()
                }
            )
            .unwrap()
            .len(),
            MAX - 1
        );
        std::fs::write(&p, b"bad").unwrap();
        assert!(apply(&p, add("https://example.org")).is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"bad");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
