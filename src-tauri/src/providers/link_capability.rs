//! W1: one native, no-I/O route decision for locally entered links.
//! It grants no web access or playback entitlement. Every actual effect still
//! uses its existing source, destination, ownership and peer-verification gate.
//! The decision intentionally contains no URL, raw path, query or credential.
use serde::{Deserialize, Serialize};
use url::Url;

use super::{content, destination::is_public_host, generic_source::SafeDestination};
use crate::media::direct::{
    DIRECT_EXACT_CAPABILITY, DIRECT_EXACT_MP4_VERSION, DIRECT_EXACT_WEBM_VERSION,
    DIRECT_HLS_LONG_VERSION, DIRECT_HLS_MASTER_VERSION, DIRECT_HLS_VERSION, DIRECT_VERSION,
    DIRECT_WEBM_VERSION,
};

const MAX_LINK: usize = 8_192;
pub(crate) const SITE_UNAPPROVED: &str =
    "This website is not an approved source. Choose an authorized video or compatible service.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum LinkIntent {
    HostPaste,
    DirectResume,
    DirectRoom,
    ManualRoom,
    OfficialYoutube,
    OfficialExternal,
}
/// Generation and exact expected source from the current desktop projection.
/// A decision for a previous room may not authorize a first-arriving effect.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoomLinkScope {
    pub session_generation: u64,
    pub media_id: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum LinkKind {
    Empty,
    Direct,
    Youtube,
    Website,
    Unknown,
    Unsupported,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum LinkAction {
    CheckDirect,
    PrepareYoutube,
    CreateManual,
    OpenExternal,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Verification {
    NotChecked,
    DirectCheckRequired,
    OfficialPlayerRequired,
    ManualOnly,
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PlatformSupport {
    NativeCandidate,
    OfficialPlayerCandidate,
    ExternalOnly,
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum LinkReason {
    Empty,
    Invalid,
    PrivateAddress,
    SiteUnapproved,
    YoutubeVideoRequired,
    OfficialCandidate,
    ContextChanged,
    ManualOnly,
    WebsiteNotDirect,
    UnsupportedFormat,
    NativeUnavailable,
    HlsPlatform,
    DirectCheck,
    UnknownAddress,
    SameEditionRequired,
    IncompatibleGuest,
    PrivateExternalAddress,
    ProviderTitleRequired,
    SeparateWindowOff,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Edition {
    NotObserved,
    SameVerifiedSourceRequired,
    IndependentAccessRequired,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkDecision {
    pub route: LinkKind,
    pub reason: LinkReason,
    pub platform: &'static str,
    pub platform_support: PlatformSupport,
    pub verification: Verification,
    pub hint: &'static str,
    pub actions: Vec<LinkAction>,
    // This is a classifier, not a player observation. No invented title or
    // operations. Real room/player state remains the verified authority.
    pub title: Option<String>,
    pub edition: Edition,
    pub observed_controls: Vec<&'static str>,
    pub exact_file_check: bool,
}
impl LinkDecision {
    pub fn permits(&self, action: LinkAction) -> bool {
        self.actions.contains(&action)
    }
    pub fn require(&self, action: LinkAction) -> Result<(), String> {
        if self.permits(action) {
            Ok(())
        } else {
            Err(format!("MP-LINK-001 {}", self.hint))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OriginKind {
    Blocked,
    Youtube,
    Subscription,
    VimeoPage,
    Other,
}
fn on_domain(host: &str, domain: &str) -> bool {
    let host = host.trim_end_matches('.');
    host.eq_ignore_ascii_case(domain)
        || host
            .get(..host.len().saturating_sub(domain.len()))
            .is_some_and(|prefix| {
                prefix.ends_with('.')
                    && host
                        .get(prefix.len()..)
                        .is_some_and(|rest| rest.eq_ignore_ascii_case(domain))
            })
}
pub(crate) fn origin_kind(url: &Url) -> OriginKind {
    let host = url.host_str().unwrap_or_default();
    // Reviewed exact origin, including true subdomains only. See dated W1
    // matrix: no verified authorized path and current interim blocking order.
    if on_domain(host, "cinejoy.pk") {
        return OriginKind::Blocked;
    }
    if ["youtube.com", "youtu.be", "youtube-nocookie.com"]
        .iter()
        .any(|d| on_domain(host, d))
    {
        return OriginKind::Youtube;
    }
    if [
        "netflix.com",
        "primevideo.com",
        "amazon.com",
        "hotstar.com",
        "disneyplus.com",
        "hulu.com",
        "max.com",
        "hbomax.com",
        "jiostar.com",
        "jiohotstar.com",
        "jiocinema.com",
    ]
    .iter()
    .any(|d| on_domain(host, d))
    {
        return OriginKind::Subscription;
    }
    // A Vimeo page is not a direct publisher-supplied CDN file or an approved
    // embedded player. No extraction or provider adapter in W1.
    if matches!(host.trim_end_matches('.'), "vimeo.com" | "www.vimeo.com") {
        return OriginKind::VimeoPage;
    }
    OriginKind::Other
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DirectCapabilities {
    pub mp4: Option<u16>,
    pub webm: Option<u16>,
    pub exact: Option<u16>,
    pub hls: Option<u16>,
    pub hls_long: Option<u16>,
    pub hls_master: Option<u16>,
}
impl DirectCapabilities {
    pub(crate) fn local() -> Self {
        let native = cfg!(all(
            feature = "mpv",
            any(target_os = "macos", target_os = "windows")
        ));
        Self {
            mp4: native.then_some(DIRECT_VERSION),
            webm: native.then_some(DIRECT_WEBM_VERSION),
            exact: native.then_some(DIRECT_EXACT_CAPABILITY),
            hls: (native && cfg!(target_os = "macos")).then_some(DIRECT_HLS_VERSION),
            hls_long: (native && cfg!(target_os = "macos")).then_some(DIRECT_HLS_LONG_VERSION),
            hls_master: (native && cfg!(target_os = "macos")).then_some(DIRECT_HLS_MASTER_VERSION),
        }
    }

    pub(crate) fn supports(self, version: u16) -> bool {
        self.mp4 == Some(DIRECT_VERSION)
            && match version {
                DIRECT_VERSION => true,
                DIRECT_WEBM_VERSION => self.webm == Some(DIRECT_WEBM_VERSION),
                DIRECT_EXACT_MP4_VERSION => self.exact == Some(DIRECT_EXACT_CAPABILITY),
                DIRECT_EXACT_WEBM_VERSION => {
                    self.webm == Some(DIRECT_WEBM_VERSION)
                        && self.exact == Some(DIRECT_EXACT_CAPABILITY)
                }
                DIRECT_HLS_VERSION => self.hls == Some(DIRECT_HLS_VERSION),
                DIRECT_HLS_LONG_VERSION => {
                    self.hls == Some(DIRECT_HLS_VERSION)
                        && self.hls_long == Some(DIRECT_HLS_LONG_VERSION)
                }
                DIRECT_HLS_MASTER_VERSION => {
                    self.hls == Some(DIRECT_HLS_VERSION)
                        && self.hls_long == Some(DIRECT_HLS_LONG_VERSION)
                        && self.hls_master == Some(DIRECT_HLS_MASTER_VERSION)
                }
                _ => false,
            }
    }
}

fn make(
    route: LinkKind,
    reason: LinkReason,
    platform_support: PlatformSupport,
    verification: Verification,
    hint: &'static str,
    actions: &[LinkAction],
    edition: Edition,
) -> LinkDecision {
    LinkDecision {
        route,
        reason,
        platform: std::env::consts::OS,
        platform_support,
        verification,
        hint,
        actions: actions.to_vec(),
        title: None,
        edition,
        observed_controls: Vec::new(),
        exact_file_check: false,
    }
}
fn refuse(reason: LinkReason, hint: &'static str) -> LinkDecision {
    make(
        LinkKind::Unsupported,
        reason,
        PlatformSupport::Unavailable,
        Verification::Unavailable,
        hint,
        &[],
        Edition::NotObserved,
    )
}
fn manual(intent: LinkIntent, safe: bool, reason: LinkReason, hint: &'static str) -> LinkDecision {
    if !safe {
        return refuse(
            LinkReason::PrivateExternalAddress,
            "Use a public HTTPS page without sign-in details or private access parameters.",
        );
    }
    let action = match intent {
        LinkIntent::HostPaste => LinkAction::CreateManual,
        LinkIntent::ManualRoom | LinkIntent::OfficialExternal => LinkAction::OpenExternal,
        _ => {
            return refuse(
                LinkReason::WebsiteNotDirect,
                "This is a website, not the same authorized direct file.",
            )
        }
    };
    make(
        LinkKind::Website,
        reason,
        PlatformSupport::ExternalOnly,
        Verification::ManualOnly,
        hint,
        &[action],
        Edition::IndependentAccessRequired,
    )
}

pub(crate) fn unavailable_context() -> LinkDecision {
    refuse(
        LinkReason::ContextChanged,
        "The current playback context changed. Choose the source again.",
    )
}

pub(crate) fn decide_official_title(raw: &str, provider: Option<&str>) -> LinkDecision {
    let candidate = decide(raw, LinkIntent::OfficialExternal, None);
    if candidate.permits(LinkAction::OpenExternal)
        && !provider
            .is_some_and(|id| super::sync::official_provider_destination(id, Some(raw)).is_ok())
    {
        return refuse(LinkReason::ProviderTitleRequired, "Use the exact selected service's HTTPS title link, not a login, search or different provider page.");
    }
    candidate
}

pub(crate) fn authorize_provider(provider: &str, url: &str) -> Result<(), String> {
    super::sync::require_authorized_provider_session(provider)?;
    decide(url, LinkIntent::OfficialYoutube, None).require(LinkAction::PrepareYoutube)
}

pub(crate) fn decide(raw: &str, intent: LinkIntent, expected_version: Option<u16>) -> LinkDecision {
    decide_on(raw, intent, expected_version, DirectCapabilities::local())
}
fn decide_on(
    raw: &str,
    intent: LinkIntent,
    expected_version: Option<u16>,
    native: DirectCapabilities,
) -> LinkDecision {
    let raw = raw.trim();
    if raw.is_empty() {
        return make(
            LinkKind::Empty,
            LinkReason::Empty,
            PlatformSupport::Unavailable,
            Verification::NotChecked,
            "Paste an authorized video or website link.",
            if intent == LinkIntent::HostPaste {
                &[LinkAction::CreateManual]
            } else {
                &[]
            },
            Edition::NotObserved,
        );
    }
    if raw.len() > MAX_LINK || raw.bytes().any(|b| b.is_ascii_control()) {
        return refuse(
            LinkReason::Invalid,
            "Enter a valid HTTP(S) link without sign-in details.",
        );
    }
    let Ok(url) = Url::parse(raw) else {
        return refuse(
            LinkReason::Invalid,
            "Enter a valid HTTP(S) link without sign-in details.",
        );
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
    {
        return refuse(
            LinkReason::Invalid,
            "Enter a valid HTTP(S) link without sign-in details.",
        );
    }
    if !url.host_str().is_some_and(is_public_host) {
        return refuse(
            LinkReason::PrivateAddress,
            "Use a public address, not a private or local network address.",
        );
    }
    let origin = origin_kind(&url);
    if origin == OriginKind::Blocked {
        return refuse(LinkReason::SiteUnapproved, SITE_UNAPPROVED);
    }
    let direct_only = matches!(intent, LinkIntent::DirectResume | LinkIntent::DirectRoom);
    if direct_only && expected_version.is_some_and(|v| !native.supports(v)) {
        return refuse(
            LinkReason::IncompatibleGuest,
            "This build cannot play the required source format. Use a compatible version/device.",
        );
    }
    let https = url.scheme() == "https";
    let safe_manual =
        https && SafeDestination::parse(raw).is_ok_and(|d| d.shareable_address().is_some());
    if intent == LinkIntent::OfficialExternal {
        // The caller's existing explicit provider and canonical-title checks
        // remain mandatory. Only these known official families get this route,
        // never an arbitrary destination or an unapproved origin.
        return manual(
            intent,
            https && matches!(origin, OriginKind::Youtube | OriginKind::Subscription),
            LinkReason::ManualOnly,
            "Open the official service separately. Access and playback are independent.",
        );
    }
    if intent == LinkIntent::ManualRoom {
        return manual(intent, safe_manual, LinkReason::ManualOnly,
            "External playback only. Each viewer verifies access, title and edition; no automatic sync.");
    }
    if origin == OriginKind::Youtube || intent == LinkIntent::OfficialYoutube {
        if !direct_only
            && origin == OriginKind::Youtube
            && content::parse_content("youtube", raw).is_ok()
        {
            return make(
                LinkKind::Youtube,
                LinkReason::OfficialCandidate,
                PlatformSupport::OfficialPlayerCandidate,
                Verification::OfficialPlayerRequired,
                "Official YouTube; title/edition unconfirmed until its player verifies the video.",
                &[LinkAction::PrepareYoutube],
                Edition::NotObserved,
            );
        }
        return refuse(
            LinkReason::YoutubeVideoRequired,
            if direct_only {
                "Use the same authorized direct file, not a YouTube page."
            } else {
                "Choose one valid HTTPS YouTube video, not a channel or playlist."
            },
        );
    }
    if origin == OriginKind::Subscription || origin == OriginKind::VimeoPage {
        return manual(intent, safe_manual, LinkReason::ManualOnly,
            "No approved in-app player for this page. Browser/manual only; each viewer verifies their access.");
    }
    let path = url.path().to_ascii_lowercase();
    if path.ends_with(".mpd") || path.ends_with(".m3u") || (path.ends_with(".m3u8") && !https) {
        return refuse(LinkReason::UnsupportedFormat, "Use authorized MP4/WebM or compatible clear HTTPS fMP4 HLS. No DASH/live/protected stream.");
    }
    if !https && url.query().is_some() {
        return refuse(LinkReason::Invalid, "Access parameters require HTTPS.");
    }
    let website = [".html", ".htm", ".php", ".asp", ".aspx"]
        .iter()
        .any(|s| path.ends_with(s));
    if website && !direct_only {
        return manual(
            intent,
            safe_manual,
            LinkReason::WebsiteNotDirect,
            "This is a webpage, not an approved in-app source. Authorized manual playback only.",
        );
    }
    let version = if path.ends_with(".m3u8") {
        Some(DIRECT_HLS_VERSION)
    } else if path.ends_with(".mp4") {
        Some(DIRECT_VERSION)
    } else if path.ends_with(".webm") {
        Some(DIRECT_WEBM_VERSION)
    } else {
        None
    };
    if version == Some(DIRECT_HLS_VERSION)
        && url
            .fragment()
            .is_some_and(|f| f.get(..6).is_some_and(|v| v.eq_ignore_ascii_case("sha256")))
    {
        return refuse(
            LinkReason::UnsupportedFormat,
            "A playlist cannot use whole-file SHA-256. Use an authorized exact MP4 or WebM.",
        );
    }
    if version == Some(DIRECT_HLS_VERSION) && !native.supports(DIRECT_HLS_VERSION) {
        return refuse(
            LinkReason::HlsPlatform,
            "Clear HLS currently requires Mac + mpv on both devices.",
        );
    }
    if !native.supports(DIRECT_VERSION) || version.is_some_and(|v| !native.supports(v)) {
        return refuse(
            LinkReason::NativeUnavailable,
            "This build has no compatible native decoder for that source.",
        );
    }
    let hint = if version == Some(DIRECT_HLS_VERSION) {
        "Clear HLS candidate; Mac + mpv on both devices. Up to 2048 fragments; over 256 requires v6 support; selected clear master requires v7. Sampled index, not whole-file hash."
    } else if direct_only {
        "Paste an authorized link to the same verified file/edition. No browser is opened."
    } else if version.is_none() {
        "Unrecognized address. Check only if it is an authorized direct video link, not a webpage."
    } else {
        "Native video candidate. File, timeline and edition checked before room publication."
    };
    let kind = if version.is_some() || direct_only {
        LinkKind::Direct
    } else {
        LinkKind::Unknown
    };
    // No auto-navigation or probing on a shape alone. The action is explicit.
    // Generic external-only room remains a separate user choice, with no
    // shared destination or access claim.
    let actions = if intent == LinkIntent::HostPaste && version.is_none() && safe_manual {
        vec![LinkAction::CheckDirect, LinkAction::CreateManual]
    } else {
        vec![LinkAction::CheckDirect]
    };
    let mut decision = make(
        kind,
        if direct_only {
            LinkReason::SameEditionRequired
        } else if version.is_none() {
            LinkReason::UnknownAddress
        } else {
            LinkReason::DirectCheck
        },
        PlatformSupport::NativeCandidate,
        Verification::DirectCheckRequired,
        hint,
        &actions,
        if direct_only {
            Edition::SameVerifiedSourceRequired
        } else {
            Edition::NotObserved
        },
    );
    decision.exact_file_check = version != Some(DIRECT_HLS_VERSION)
        && !matches!(
            expected_version,
            Some(DIRECT_HLS_VERSION | DIRECT_HLS_LONG_VERSION | DIRECT_HLS_MASTER_VERSION)
        );
    decision
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mac() -> DirectCapabilities {
        DirectCapabilities {
            mp4: Some(DIRECT_VERSION),
            webm: Some(DIRECT_WEBM_VERSION),
            exact: Some(DIRECT_EXACT_CAPABILITY),
            hls: Some(DIRECT_HLS_VERSION),
            hls_long: Some(DIRECT_HLS_LONG_VERSION),
            hls_master: Some(DIRECT_HLS_MASTER_VERSION),
        }
    }
    #[test]
    fn w1_blocked_reviewed_origin_is_not_a_probing_or_browser_candidate() {
        for url in [
            "https://cinejoy.pk/",
            "https://CINEJOY.PK./watch",
            "https://sub.cinejoy.pk/synthetic.mp4?token=fixture",
        ] {
            for intent in [
                LinkIntent::HostPaste,
                LinkIntent::DirectResume,
                LinkIntent::DirectRoom,
                LinkIntent::ManualRoom,
                LinkIntent::OfficialYoutube,
                LinkIntent::OfficialExternal,
            ] {
                let decision = decide_on(url, intent, None, mac());
                assert_eq!(decision.reason, LinkReason::SiteUnapproved);
                assert!(decision.actions.is_empty());
                assert!(!serde_json::to_string(&decision)
                    .unwrap()
                    .contains("fixture"));
            }
        }
        for url in [
            "https://owned-cinejoy.pk/synthetic.mp4",
            "https://cinejoy.pk.owned.example/synthetic.mp4",
        ] {
            assert_ne!(
                decide_on(url, LinkIntent::HostPaste, None, mac()).reason,
                LinkReason::SiteUnapproved
            );
        }
    }
    #[test]
    fn w1_no_io_route_matrix_is_not_a_claim_of_playback_or_entitlement() {
        let rows = [
            (
                "https://owned.example/watch",
                LinkKind::Unknown,
                LinkAction::CheckDirect,
            ),
            (
                "https://owned.example/watch.html",
                LinkKind::Website,
                LinkAction::CreateManual,
            ),
            (
                "https://owned.example/watch.mp4",
                LinkKind::Direct,
                LinkAction::CheckDirect,
            ),
            (
                "https://owned.example/direct?fixture-secret=owned",
                LinkKind::Unknown,
                LinkAction::CheckDirect,
            ),
            (
                "https://owned.example/x",
                LinkKind::Unknown,
                LinkAction::CheckDirect,
            ),
            (
                "https://youtu.be/abcdefghijk",
                LinkKind::Youtube,
                LinkAction::PrepareYoutube,
            ),
            (
                "https://www.netflix.com/title/123456",
                LinkKind::Website,
                LinkAction::CreateManual,
            ),
        ];
        for (url, kind, action) in rows {
            let d = decide_on(url, LinkIntent::HostPaste, None, mac());
            assert_eq!(d.route, kind);
            assert!(d.permits(action));
            assert!(d.title.is_none());
            assert!(d.observed_controls.is_empty());
            let serialized = serde_json::to_string(&d).unwrap();
            assert!(!serialized.contains(url));
            assert!(!serialized.contains("fixture-secret"));
        }
        for url in [
            "http://127.0.0.1/synthetic.mp4",
            "http://100.64.0.1/synthetic.mp4",
            "https://owned.example/a.mpd",
            "https://foo:bar@owned.example/movie.mp4",
            "http://owned.example/stream.m3u8",
            "https://www.youtube.com/playlist?list=abcdefghijk",
        ] {
            assert!(
                decide_on(url, LinkIntent::HostPaste, None, mac())
                    .actions
                    .is_empty(),
                "{url}"
            );
        }
    }
    #[test]
    fn w1_official_title_not_login_or_mismatched_catalogue() {
        assert!(decide_official_title(
            "https://www.primevideo.com/detail/B012345678?eid=synthetic",
            Some("prime")
        )
        .permits(LinkAction::OpenExternal));
        assert_eq!(
            decide_official_title("https://www.netflix.com/title/42", Some("prime")).reason,
            LinkReason::ProviderTitleRequired
        );
        assert_eq!(
            decide_official_title("https://www.primevideo.com/login", Some("prime")).reason,
            LinkReason::ProviderTitleRequired
        );
        assert_eq!(
            decide_official_title("https://www.primevideo.com/detail/B012345678", None).reason,
            LinkReason::ProviderTitleRequired
        );
        assert_eq!(
            decide_official_title("https://cinejoy.pk/", Some("prime")).reason,
            LinkReason::SiteUnapproved
        );
    }
    #[test]
    fn w2_master_saved_identity_not_a_local_platform_or_ready_grant() {
        let mut windows = mac();
        windows.hls = None;
        windows.hls_long = None;
        windows.hls_master = None;
        let mut legacy_v5 = mac();
        legacy_v5.hls_long = None;
        legacy_v5.hls_master = None;
        let mut legacy_v6 = mac();
        legacy_v6.hls_master = None;
        for url in [
            "https://owned.example/vod.m3u8",
            "https://owned.example/extensionless",
        ] {
            for unsupported in [windows, legacy_v5, legacy_v6] {
                let decision = decide_on(
                    url,
                    LinkIntent::DirectResume,
                    Some(DIRECT_HLS_MASTER_VERSION),
                    unsupported,
                );
                assert_eq!(decision.reason, LinkReason::IncompatibleGuest);
                assert!(decision.actions.is_empty());
            }
            let current = decide_on(
                url,
                LinkIntent::DirectResume,
                Some(DIRECT_HLS_MASTER_VERSION),
                mac(),
            );
            assert!(current.permits(LinkAction::CheckDirect));
            assert!(!current.exact_file_check);
        }
    }

    #[test]
    fn w1_peer_capabilities_are_exact_versions_and_hls_not_windows() {
        let mut windows = mac();
        windows.hls = None;
        windows.hls_long = None;
        windows.hls_master = None;
        assert!(!windows.supports(DIRECT_HLS_MASTER_VERSION));
        assert!(windows.supports(DIRECT_VERSION));
        assert!(!windows.supports(DIRECT_HLS_VERSION));
        assert!(!windows.supports(DIRECT_HLS_LONG_VERSION));
        let mut old_mac = mac();
        old_mac.hls_long = None;
        assert!(old_mac.supports(DIRECT_HLS_VERSION));
        assert!(!old_mac.supports(DIRECT_HLS_LONG_VERSION));
        assert!(mac().supports(DIRECT_HLS_LONG_VERSION));
        assert!(!old_mac.supports(DIRECT_HLS_MASTER_VERSION));
        let mut old_v6 = mac();
        old_v6.hls_master = None;
        assert!(old_v6.supports(DIRECT_HLS_LONG_VERSION));
        assert!(!old_v6.supports(DIRECT_HLS_MASTER_VERSION));
        assert!(mac().supports(DIRECT_HLS_MASTER_VERSION));
        assert!(!decide_on(
            "https://owned.example/vod.m3u8",
            LinkIntent::DirectResume,
            Some(DIRECT_HLS_MASTER_VERSION),
            old_v6
        )
        .permits(LinkAction::CheckDirect));
        let v7 = decide_on(
            "https://owned.example/extensionless",
            LinkIntent::DirectRoom,
            Some(DIRECT_HLS_MASTER_VERSION),
            mac(),
        );
        assert!(v7.permits(LinkAction::CheckDirect) && !v7.exact_file_check);
        // Saved history v5/v6 is only an opaque identity offer. The native
        // re-supply route has no CheckDirect action on unsupported Windows
        // or old Mac v6, even for extensionless or explicit playlist input.
        for version in [
            DIRECT_HLS_VERSION,
            DIRECT_HLS_LONG_VERSION,
            DIRECT_HLS_MASTER_VERSION,
        ] {
            for url in [
                "https://owned.example/vod.m3u8",
                "https://owned.example/extensionless",
            ] {
                assert_eq!(
                    decide_on(url, LinkIntent::DirectResume, Some(version), windows).reason,
                    LinkReason::IncompatibleGuest
                );
                assert!(
                    !decide_on(url, LinkIntent::DirectResume, Some(version), windows)
                        .permits(LinkAction::CheckDirect)
                );
                assert!(
                    decide_on(url, LinkIntent::DirectResume, Some(version), mac())
                        .permits(LinkAction::CheckDirect)
                );
            }
        }
        assert!(!decide_on(
            "https://owned.example/vod.m3u8",
            LinkIntent::DirectResume,
            Some(DIRECT_HLS_LONG_VERSION),
            old_mac
        )
        .permits(LinkAction::CheckDirect));
        assert!(
            !decide_on(
                "https://owned.example/video.m3u8",
                LinkIntent::HostPaste,
                None,
                mac()
            )
            .exact_file_check
        );
        assert!(
            decide_on(
                "https://owned.example/video.mp4",
                LinkIntent::HostPaste,
                None,
                mac()
            )
            .exact_file_check
        );
        assert!(
            decide_on(
                "https://owned.example/file",
                LinkIntent::HostPaste,
                None,
                mac()
            )
            .exact_file_check
        );
        assert_eq!(
            decide_on(
                "https://owned.example/video.m3u8",
                LinkIntent::HostPaste,
                None,
                windows
            )
            .reason,
            LinkReason::HlsPlatform
        );
        assert_eq!(
            decide_on(
                "https://owned.example/direct",
                LinkIntent::DirectRoom,
                Some(DIRECT_HLS_VERSION),
                windows
            )
            .reason,
            LinkReason::IncompatibleGuest
        );
        let mut old = windows;
        old.exact = None;
        assert!(!old.supports(DIRECT_EXACT_MP4_VERSION));
        assert!(!old.supports(999));
    }
    #[test]
    fn w1_generated_link_decision_contract() {
        use LinkIntent::*;
        // No input here is fetched. The typed output feeds the production React
        // fixture; the independent HTTP tests use owned loopback bytes only.
        let mut inputs = vec![
            (HostPaste, "".to_string()),
            (
                HostPaste,
                "https://media.example/movie.mp4?token=synthetic".into(),
            ),
            (
                HostPaste,
                "https://media.example/movie.mp4?sig=private".into(),
            ),
            (
                HostPaste,
                format!("https://media.example/m.webm#sha256={}", "a".repeat(64)),
            ),
            (HostPaste, "https://media.example/extensionless".into()),
            (HostPaste, "http://media.example/extensionless".into()),
            (HostPaste, "https://media.example/watch.html".into()),
            (HostPaste, "https://media.example/screen.html".into()),
            (
                HostPaste,
                "https://www.youtube.com/watch?v=abcdefghijk".into(),
            ),
            (HostPaste, "https://youtu.be/abcdefghijk".into()),
            (HostPaste, "https://www.netflix.com/title/42".into()),
            (
                HostPaste,
                "https://www.youtube.com/playlist?list=example".into(),
            ),
            (
                HostPaste,
                "https://youtube.com.evil.example/watch?v=abcdefghijk".into(),
            ),
            (
                HostPaste,
                "https://youtube.com/watch?v=abcdefghijk&v=0123456789a".into(),
            ),
            (
                HostPaste,
                "https://www.youtube-nocookie.com/embed/abcdefghijk".into(),
            ),
            (HostPaste, "https://media.example/live.m3u8".into()),
            (HostPaste, "https://media.example/vod.m3u8".into()),
            (HostPaste, "https://media.example/clear.m3u8".into()),
            (HostPaste, "http://media.example/vod.m3u8".into()),
            (HostPaste, "https://media.example/vod.mpd".into()),
            (HostPaste, "https://media.example/clear.mpd".into()),
            (HostPaste, "http://media.example/movie.mp4?private=1".into()),
            (
                HostPaste,
                "https://user:pass@media.example/movie.mp4".into(),
            ),
            (HostPaste, "file:///private/clip.mp4".into()),
            (HostPaste, "https://private-device.local/one".into()),
            (
                HostPaste,
                "https://sensitive-project.example/movie.mp4?token=private".into(),
            ),
            (HostPaste, "https://cinejoy.pk/".into()),
            (
                HostPaste,
                "https://sub.cinejoy.pk/synthetic.mp4?fixture=private".into(),
            ),
            (HostPaste, "https://owned.example/short".into()),
            (HostPaste, "https://owned.example/login.html".into()),
            (HostPaste, "https://vimeo.com/123456".into()),
            (DirectResume, "https://media.example/extensionless".into()),
            (
                DirectResume,
                "https://www.youtube.com/watch?v=abcdefghijk".into(),
            ),
            (DirectResume, "https://www.netflix.com/title/42".into()),
            (
                DirectRoom,
                format!(
                    "https://movie-party-visual.invalid/owned.mp4#sha256={}",
                    "a".repeat(64)
                ),
            ),
            (ManualRoom, "https://owned.example/watch.html".into()),
            (
                OfficialExternal,
                "https://www.primevideo.com/detail/B012345678?eid=synthetic".into(),
            ),
            (
                OfficialExternal,
                "https://www.netflix.com/watch/80100172".into(),
            ),
            (
                OfficialYoutube,
                "https://www.youtube.com/watch?v=abcdefghijk".into(),
            ),
        ];
        for intent in [
            DirectRoom,
            ManualRoom,
            OfficialExternal,
            OfficialYoutube,
            DirectResume,
        ] {
            inputs.push((intent, "https://cinejoy.pk/".into()));
        }
        let rows: Vec<_> = inputs
            .into_iter()
            .map(|(intent, url)| {
                let decision = if intent == OfficialExternal {
                    decide_official_title(
                        &url,
                        if url.contains("primevideo.com") {
                            Some("prime")
                        } else {
                            Some("netflix")
                        },
                    )
                } else {
                    decide(
                        &url,
                        intent,
                        (intent == DirectRoom).then_some(DIRECT_EXACT_MP4_VERSION),
                    )
                };
                assert!(!serde_json::to_string(&decision)
                    .unwrap()
                    .contains("sensitive-project"));
                let intent = match intent {
                    HostPaste => "hostPaste",
                    DirectResume => "directResume",
                    DirectRoom => "directRoom",
                    ManualRoom => "manualRoom",
                    OfficialYoutube => "officialYoutube",
                    OfficialExternal => "officialExternal",
                };
                serde_json::json!({"intent": intent, "url": url, "decision": decision})
            })
            .collect();
        if let Some(path) = std::env::var_os("MP_W1_LINK_WIRE_CAPTURE") {
            std::fs::write(path, serde_json::to_string_pretty(&rows).unwrap() + "\n").unwrap();
        }
        assert_eq!(rows.len(), 44);
    }
}
