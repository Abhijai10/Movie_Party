use serde::{Deserialize, Serialize};

use super::{
    chrome::CdpCommand,
    generic::{unsupported_operation, GenericOperation, GenericProviderAdapter, MediaCapabilities},
    hotstar::{self, HotstarAdapter},
    netflix::{self, NetflixAdapter},
    prime::{self, PrimeAdapter},
    youtube::{self, YoutubeAdapter},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderId {
    YouTube,
    Netflix,
    Prime,
    JioHotstar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderSupportLevel {
    Supported,
    Experimental,
    SyncOnly,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProviderReadiness {
    NotStarted,
    Launching,
    LoginRequired,
    Ready,
    Navigating,
    PlaybackReady,
    /// M5B: this account's authorized session cannot play the agreed title in
    /// this region. Distinct from sign-in (`LoginRequired`): sending someone to
    /// a login page cannot fix a licence or entitlement block.
    AccessRestricted,
    Unavailable,
    Error,
}

/// Why a provider refused the title itself, normalized across providers so the
/// room can say something true without quoting provider-specific error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AccessRestriction {
    Region,
    Entitlement,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCapability {
    pub id: String,
    pub display_name: String,
    pub support_level: String,
    pub title_resolution: String,
    pub connection_state: &'static str,
    pub playback_method: &'static str,
    pub sync_available: bool,
    pub shared_available: bool,
    pub shared_reason: String,
    pub verification: String,
    /// Per-operation evidence. `support_level` and `verification` are summaries;
    /// this is the record that may not be optimistic.
    pub actions: Vec<ProviderAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    MacOs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationStatus {
    ExternalVerificationPending,
    Verified,
}

/// How strongly an operation is actually evidenced. Declaring support is only
/// allowed from evidence, never from the fact that code exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ActionEvidence {
    /// Observed on the real provider page or in the real browser on a named OS.
    LiveVerified,
    /// Exercised by an automated test against a fixture, synthetic page or
    /// loopback transport only.
    AutomatedOnly,
    /// Implemented, but nothing has ever observed it working.
    Unverified,
}

/// One provider operation with the evidence behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAction {
    pub operation: &'static str,
    pub evidence: ActionEvidence,
    pub note: &'static str,
}

/// The single source of truth for what each provider's Provider Sync path can
/// honestly claim. Everything here is either an automated test that exists in
/// this repository or a run recorded in a batch report; nothing is inferred
/// from a selector having been written.
#[cfg(test)]
fn provider_actions(provider: ProviderId) -> Vec<ProviderAction> {
    use ActionEvidence::{AutomatedOnly, LiveVerified, Unverified};
    let live = provider == ProviderId::YouTube;
    let youtube_gate = [
        ProviderAction {
            operation: "play_command",
            evidence: AutomatedOnly,
            note: "Real YouTube playback needs a user gesture; the live run asserted pause and seek, not play.",
        },
        ProviderAction {
            operation: "login_gate_detection",
            evidence: Unverified,
            note: "The in-app player never reads provider sign-in state.",
        },
    ];
    let subscription_only = [
        ProviderAction {
            operation: "play_command",
            evidence: Unverified,
            note: "Never exercised on this provider's protected player.",
        },
        ProviderAction {
            operation: "login_gate_detection",
            evidence: Unverified,
            note: "The adapter's selector has never run against a real signed-out page.",
        },
    ];
    let mut actions = vec![
        ProviderAction {
            operation: "managed_chrome_launch",
            evidence: if live { LiveVerified } else { AutomatedOnly },
            note: if live {
                "Real visible Chrome on macOS."
            } else {
                "Real Chrome evidence exists only via YouTube and localhost pages."
            },
        },
        ProviderAction {
            operation: "provider_page_navigation",
            evidence: if live { LiveVerified } else { Unverified },
            note: if live {
                "Live YouTube watch page navigated in the real browser."
            } else {
                "Search and detail URLs are built and validated, never loaded."
            },
        },
        ProviderAction {
            operation: "content_identity_extraction",
            evidence: AutomatedOnly,
            note: "Unit-tested against recorded URLs; the live run only proved a real URL parses.",
        },
        ProviderAction {
            operation: "episode_identity",
            evidence: AutomatedOnly,
            note: if live {
                "YouTube has no episode concept; video IDs are unit-tested."
            } else {
                "Netflix `ep`/`v` and Prime `eid` parsing is unit-tested, never observed on the site."
            },
        },
        ProviderAction {
            operation: "playback_observation",
            evidence: if live { LiveVerified } else { Unverified },
            note: if live {
                "Real finite currentTime observed on the live page."
            } else {
                "Depends on a visible HTML5 <video> existing during protected playback — unconfirmed."
            },
        },
        ProviderAction {
            operation: "pause_command",
            evidence: if live { LiveVerified } else { Unverified },
            note: "Generic HTML5 pause; only YouTube has been observed obeying it.",
        },
        ProviderAction {
            operation: "seek_command",
            evidence: if live { LiveVerified } else { Unverified },
            note: "Live run required the playhead to actually move, not just return true.",
        },
        ProviderAction {
            operation: "content_replacement_detection",
            evidence: AutomatedOnly,
            note: "M5B: the watch loop stops with MP-PROVIDER-008 when the page's identity no longer matches the room's selection. Unit-tested; never observed on a protected player.",
        },
        ProviderAction {
            operation: "manual_sync_mode",
            evidence: AutomatedOnly,
            note: "M5B: the labeled limited mode is host-toggled and gates every automated command. Unit-tested; no protected-player session has used it.",
        },
        ProviderAction {
            operation: "consensus_playback",
            evidence: AutomatedOnly,
            note: "Loopback QUIC with synthetic observations; two physical devices never agreed.",
        },
        ProviderAction {
            operation: "two_device_sync",
            evidence: Unverified,
            note: "No two-device session has ever run for any provider.",
        },
        ProviderAction {
            operation: "entitlement_or_region_failure",
            evidence: Unverified,
            note: "A title unavailable to one account is not yet distinguished from other errors.",
        },
        ProviderAction {
            operation: "session_expiry_recovery",
            evidence: Unverified,
            note: "Never exercised mid-party.",
        },
        ProviderAction {
            operation: "site_change_resilience",
            evidence: Unverified,
            note: "Selectors break silently when a provider redesigns.",
        },
    ];
    actions.extend(if live {
        &youtube_gate[..]
    } else {
        &subscription_only[..]
    });
    actions.sort_by(|a, b| a.operation.cmp(b.operation));
    actions
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompatibilityRecord {
    pub provider: ProviderId,
    pub platform: Platform,
    pub sync_status: Option<ProviderSupportLevel>,
    pub verification: VerificationStatus,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ProviderSyncAction {
    Play,
    Pause,
    Seek { seconds: f64 },
    SetPlaybackRate { rate: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderRecoveryAction {
    Continue,
    StrictGlobalPause,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderRuntimeError {
    LoginRequired,
    MediaNotDetected,
    PlayerCommandRejected,
    ProviderPageClosed,
    CommandTimedOut,
    /// M5B: the provider page is playing content the room never agreed on —
    /// an auto-play "next episode", a participant browsing elsewhere, or a
    /// redirect away from the confirmed title. Never silently resynced.
    ContentReplaced,
    /// M6A: the generic page's media element cannot do what the canonical
    /// command asks (seek, rate change, play/pause). Reported before dispatch
    /// instead of being issued and pretending to succeed.
    UnsupportedOperation,
    Unknown,
}

/// M5B: pure decision for the provider watch worker. When the provider page's
/// own identity report no longer matches the room's confirmed selection, the
/// canonical position is stale and sync must stop loudly instead of silently
/// correcting drift between two different titles.
///
/// Returns `Some` only for a *readable* identity (a parseable report with an
/// id) that differs from the confirmed one: unreadable pages (`None`,
/// malformed JSON) stay `MediaNotDetected`'s job, not this one, so a loading
/// spinner is not mistaken for a content change.
pub fn content_replaced(
    confirmed_provider_id: &str,
    confirmed_content_id: Option<&str>,
    confirmed_title: Option<&str>,
    observed_title: Option<&str>,
    observed_content_id: Option<&str>,
    observed_provider: Option<&str>,
) -> Option<ProviderRuntimeError> {
    let observed_content_id = observed_content_id?;
    if observed_content_id.is_empty() {
        return None;
    }
    let provider_matches = observed_provider
        .map(|observed| observed.eq_ignore_ascii_case(confirmed_provider_id))
        .unwrap_or(true);
    if !provider_matches {
        return Some(ProviderRuntimeError::ContentReplaced);
    }
    if let (Some(confirmed), Some(observed)) = (confirmed_content_id, Some(observed_content_id)) {
        if !confirmed.is_empty() && !confirmed.eq(observed) {
            return Some(ProviderRuntimeError::ContentReplaced);
        }
    }
    // Same provider content: a title change still means the provider moved on
    // (auto-play episode, an ad-free "next up" rail). Word-normalized so the
    // provider's own suffix noise ("| Netflix", "– Watch online") is not a
    // replacement; only providers that keep a stable page title are covered
    // by the id check, and a stuck title is documented as best-effort.
    if let (Some(confirmed), Some(observed)) = (confirmed_title, observed_title) {
        let confirmed_words: Vec<&str> = confirmed.split_whitespace().collect();
        let observed_words: Vec<&str> = observed.split_whitespace().collect();
        if !confirmed_words.is_empty()
            && !observed_words.is_empty()
            && confirmed_words != observed_words
        {
            return Some(ProviderRuntimeError::ContentReplaced);
        }
    }
    None
}

pub fn verify_action_result(
    value: &serde_json::Value,
) -> Result<serde_json::Value, super::chrome::ManagedChromeError> {
    if value["result"]["value"].as_bool() == Some(true) && value.get("exceptionDetails").is_none() {
        Ok(value.clone())
    } else {
        Err(super::chrome::ManagedChromeError::CdpCommand(
            "The provider player rejected the action.".into(),
        ))
    }
}

#[cfg(test)]
mod semantic_action_tests {
    #[test]
    fn transport_success_is_not_player_success() {
        for value in [
            serde_json::json!({"result":{"value":false}}),
            serde_json::json!({"result":{"value":null}}),
            serde_json::json!({"result":{"value":"true"}}),
            serde_json::json!({}),
            serde_json::json!({"result":{"value":true},"exceptionDetails":{"text":"rejected"}}),
        ] {
            assert!(super::verify_action_result(&value).is_err());
        }
        assert!(super::verify_action_result(&serde_json::json!({"result":{"value":true}})).is_ok());
    }
}

pub fn provider_id_from_str(provider_id: &str) -> Option<ProviderId> {
    match provider_id {
        youtube::PROVIDER_ID => Some(ProviderId::YouTube),
        netflix::PROVIDER_ID => Some(ProviderId::Netflix),
        prime::PROVIDER_ID => Some(ProviderId::Prime),
        hotstar::PROVIDER_ID => Some(ProviderId::JioHotstar),
        _ => None,
    }
}

// The old CDP experiment is a historical record, not evidence about the
// currently offered official IFrame adapter.
fn current_embed_actions() -> Vec<ProviderAction> {
    use ActionEvidence::{AutomatedOnly, Unverified};
    [
        (
            "exact_public_video",
            AutomatedOnly,
            "Current IFrame lease, exact ID and playable observation.",
        ),
        (
            "guest_identity_and_ready",
            AutomatedOnly,
            "Independent typed player observations and authenticated local room.",
        ),
        (
            "play_pause_seek",
            AutomatedOnly,
            "Current observation and scoped command-receipt fixtures.",
        ),
        (
            "gesture_and_recovery",
            AutomatedOnly,
            "Blocked, lost and retried player fixtures; room retained.",
        ),
        (
            "live_provider_and_device_acceptance",
            Unverified,
            "Installed IFrame playback and two physical devices not checked.",
        ),
        (
            "account_linking",
            Unverified,
            "No provider login or stored subscription entitlement is offered.",
        ),
    ]
    .into_iter()
    .map(|(operation, evidence, note)| ProviderAction {
        operation,
        evidence,
        note,
    })
    .collect()
}

pub fn provider_capabilities() -> Vec<ProviderCapability> {
    [
        (ProviderId::YouTube, "youtube", "YouTube", "DIRECT_URL"),
        (
            ProviderId::Netflix,
            "netflix",
            "Netflix",
            "EXTERNAL_TITLE_OR_HOME",
        ),
        (
            ProviderId::Prime,
            "prime",
            "Prime Video",
            "EXTERNAL_TITLE_OR_HOME",
        ),
        (
            ProviderId::JioHotstar,
            "jiohotstar",
            "JioHotstar",
            "EXTERNAL_TITLE_OR_HOME",
        ),
    ]
    .into_iter()
    .map(
        |(provider, id, display_name, title_resolution)| ProviderCapability {
            id: id.to_string(),
            display_name: display_name.to_string(),
            support_level: if provider == ProviderId::YouTube {
                "PARTIAL"
            } else {
                "UNAVAILABLE"
            }
            .into(),
            title_resolution: title_resolution.to_string(),
            // Browser pairing or ordinary public YouTube does not link any
            // streaming account. Do not promote either to a known connection.
            connection_state: "UNLINKED",
            playback_method: if provider == ProviderId::YouTube {
                "YOUTUBE_EMBED"
            } else {
                "EXTERNAL_ONLY"
            },
            sync_available: provider == ProviderId::YouTube,
            shared_available: false,
            shared_reason:
                "This build does not share provider video. Each viewer needs their own playback."
                    .to_string(),
            verification: "NOT_LIVE_VERIFIED".into(),
            actions: if provider == ProviderId::YouTube {
                current_embed_actions()
            } else {
                Vec::new()
            },
        },
    )
    .collect()
}

pub fn provider_accepts_url(provider: ProviderId, url: &str) -> bool {
    let parsed = match parse_http_url(url) {
        Some(parsed) => parsed,
        None => return false,
    };

    // Provider domains are DNS names, so a literal address can never match one.
    // Refusing it here — rather than comparing `127.0.0.1` as text — keeps the
    // allowlist a domain allowlist.
    let host = match parsed.host() {
        Some(url::Host::Domain(name)) => name.trim_end_matches('.').to_ascii_lowercase(),
        Some(url::Host::Ipv4(_)) | Some(url::Host::Ipv6(_)) => return false,
        None => return false,
    };

    match provider {
        ProviderId::YouTube => youtube::is_youtube_url(url),
        ProviderId::Netflix => host == "netflix.com" || host.ends_with(".netflix.com"),
        ProviderId::Prime => {
            host == "primevideo.com"
                || host.ends_with(".primevideo.com")
                || host == "amazon.com"
                || host.ends_with(".amazon.com")
        }
        ProviderId::JioHotstar => {
            host == "hotstar.com"
                || host.ends_with(".hotstar.com")
                || host == "jiocinema.com"
                || host.ends_with(".jiocinema.com")
        }
    }
}

/// Which URL to launch the managed browser with.
///
/// ## Why this exists
///
/// The UI sends the page URL from its own snapshot. By the time the user presses
/// "Create party" that copy can be **stale or empty** — for example if they
/// changed the provider dropdown after opening the browser, or if room creation
/// tore the session down and the UI kept the old value. The old code then
/// rejected a flow that was actually valid, with
/// `MP-PROVIDER-002 provider URL mismatch`, and the user saw a button that did
/// nothing.
///
/// The backend's own record of the page it opened is authoritative **provided it
/// belongs to the same provider the user is creating the party for**. That
/// condition is the safety boundary: we never accept a stored URL from a
/// different provider, and we never accept a URL outside the allowlist.
///
/// Returns `None` when neither URL is acceptable; the caller turns that into
/// `MP-PROVIDER-002`.
pub fn resolve_provider_launch_url(
    provider: ProviderId,
    incoming: &str,
    stored_provider_id: Option<&str>,
    stored_url: Option<&str>,
    selected_provider_id: &str,
) -> Option<String> {
    if provider_accepts_url(provider, incoming) {
        return Some(incoming.to_string());
    }
    // Only trust the stored URL when it was opened for this same provider.
    if stored_provider_id != Some(selected_provider_id) {
        return None;
    }
    let stored = stored_url?;
    if provider_accepts_url(provider, stored) {
        Some(stored.to_string())
    } else {
        None
    }
}

/// Outcome of validating a requested provider mode on the stable path.
///
/// F56/F57: this is the security boundary that keeps Provider Shared out of the
/// stable app, and it is deliberately TWO checks. The experimental mode must
/// clear the per-device diagnostic gate, and every mode must then be exactly
/// `PROVIDER_SYNC` to proceed — so even a device whose diagnostic verified
/// capture still cannot enter the experimental path from a stable build.
pub enum ProviderModeGate {
    /// `PROVIDER_SYNC` — the supported provider path.
    Stable,
    /// `PROVIDER_SHARED` without a verified diagnostic on this device.
    SharedUnverified,
    /// Anything else, including `PROVIDER_SHARED` that cleared the diagnostic.
    Unsupported,
}

/// Decide whether a requested provider mode may proceed (F56/F57).
pub fn provider_mode_gate(mode: &str, shared_verified_on_device: bool) -> ProviderModeGate {
    if mode == "PROVIDER_SHARED" && !shared_verified_on_device {
        return ProviderModeGate::SharedUnverified;
    }
    if mode != "PROVIDER_SYNC" {
        return ProviderModeGate::Unsupported;
    }
    ProviderModeGate::Stable
}

/// True when a pasted generic link is one Movie Party should open.
///
/// Generic links are handed to a real managed Chrome instance, so a link that
/// resolves to the user's own machine or LAN would turn that browser into a
/// way to probe local services. The host must therefore be a public
/// destination (F46). The scheme is left as-is: plaintext `http` to a public
/// host is an intended use (see the `media.example` case below), so the
/// restriction stays on the destination rather than narrowing the feature.
pub fn generic_link_accepts_url(url: &str) -> bool {
    let parsed = match parse_http_url(url) {
        Some(parsed) => parsed,
        None => return false,
    };

    if super::link_capability::origin_kind(&parsed) == super::link_capability::OriginKind::Blocked {
        return false;
    }
    match parsed.host() {
        Some(host) => is_public_destination(&host),
        None => false,
    }
}

/// True when `host` names a destination outside the local machine and LAN.
///
/// Rejects loopback, unspecified, private, link-local, CGNAT and reserved
/// addresses, `localhost`, mDNS `.local` names, and single-label names.
///
/// The numeric shorthand forms (`127.1`, `2130706433`, `0x7f.1`) no longer
/// need a special case: the URL parser normalises them to an `Ipv4` host
/// before this function sees them, so they are judged as the address they
/// denote rather than as a name.
fn is_public_destination(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Ipv4(address) => is_public_address(std::net::IpAddr::V4(*address)),
        url::Host::Ipv6(address) => is_public_address(std::net::IpAddr::V6(*address)),
        url::Host::Domain(name) => is_public_domain(name),
    }
}

/// True when `name` is a public DNS name.
fn is_public_domain(name: &str) -> bool {
    crate::providers::destination::is_public_domain(name)
}

fn is_public_address(address: std::net::IpAddr) -> bool {
    crate::providers::destination::is_public_ip(address)
}

/// Parse an absolute `http`/`https` URL with a real URL parser.
///
/// Splitting the authority by hand is what let `https://x@127.0.0.1:8080/`
/// read as the host `x@127.0.0.1` — not an `IpAddr`, containing a dot, and not
/// all digits, so it satisfied the "public destination" test (MP-19). A parser
/// separates userinfo, host and port structurally, so the *host* is the only
/// thing left to validate.
///
/// Note this is a destination check, not a provider-domain check: the same
/// helper feeds the generic-link path and the provider allowlist, but the
/// allowlist itself is unchanged — it still matches on the true host, so
/// `https://netflix.com@evil.example/` is judged as `evil.example`.
fn parse_http_url(url: &str) -> Option<url::Url> {
    let parsed = url::Url::parse(url.trim()).ok()?;

    // `Url::parse` also accepts `file:`, `data:`, `javascript:` and similar.
    // Only the two schemes this app opens are allowed.
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }

    // The WHATWG parser infers an authority for some inputs (`http:example.com`
    // becomes `http://example.com/`), which is intended behaviour. An input
    // that still has no host is not usable.
    parsed.host()?;

    Some(parsed)
}

/// Official landing page opened in the managed provider browser before any
/// Movie Party navigation. This is where the user authenticates on the
/// provider's own page; Movie Party never collects provider credentials.
pub fn provider_home_url(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::YouTube => "https://www.youtube.com/",
        ProviderId::Netflix => "https://www.netflix.com/browse",
        ProviderId::Prime => "https://www.primevideo.com/",
        ProviderId::JioHotstar => "https://www.hotstar.com/in",
    }
}

/// Public provider start pages, not an account linking or entitlement API.
pub fn official_provider_site(id: &str) -> Result<&'static str, &'static str> {
    provider_id_from_str(id)
        .map(provider_home_url)
        .ok_or("MP-PROVIDER-002 Unknown streaming service.")
}

pub fn official_provider_destination(id: &str, video_url: Option<&str>) -> Result<String, String> {
    let home = official_provider_site(id)?;
    match video_url {
        None => Ok(home.into()),
        // Opening a locally supplied, provider-owned title URL is an explicit
        // external handoff only. Reuse the strict canonical content parser;
        // strip tracking/access parameters and never synthesize a provider
        // ID from a catalogue record, treat a URL as entitlement, or launch
        // a controlled browser. The official site may still reject playback.
        Some(video_url) => Ok(super::content::parse_content(id, video_url)?.allowed_url),
    }
}

pub fn require_authorized_provider_session(id: &str) -> Result<(), String> {
    if id == "youtube" {
        Ok(())
    } else {
        Err(
            "MP-PROVIDER-004 BROWSER_ONLY This provider plays in your browser only. Use a manual website room."
                .into(),
        )
    }
}

/// Provider search/navigation URL for a user-entered title. Returns `None`
/// for an empty title so Movie Party never navigates on a blank query. The
/// provider's own search page remains authoritative for catalogue results;
/// Movie Party does not scrape or resolve provider catalogues itself.
pub fn provider_search_url(provider: ProviderId, title: &str) -> Option<String> {
    let query = urlencode_query(title.trim());
    if query.is_empty() {
        return None;
    }
    match provider {
        ProviderId::YouTube => Some(format!(
            "https://www.youtube.com/results?search_query={query}"
        )),
        ProviderId::Netflix => Some(format!("https://www.netflix.com/search?q={query}")),
        ProviderId::Prime => Some(format!(
            "https://www.primevideo.com/search/ref=atv_nb_sr?phrase={query}"
        )),
        ProviderId::JioHotstar => Some(format!("https://www.hotstar.com/in/search?q={query}")),
    }
}

/// Maps the honest CDP detection signals to the provider readiness state.
///
/// A real media element on the provider page means playback is ready; a login
/// page means the user must authenticate on the provider's own page; otherwise
/// the authenticated session/browser is simply ready for navigation. `READY`
/// is never derived from Chrome launching alone — it always reflects the page
/// the managed browser actually reached.
///
/// M5B adds one more honest answer: a provider that says the title is blocked
/// for *this* account or region is `AccessRestricted`, not signed out. The
/// restriction wins over sign-in only when no login page is shown, because a
/// login page is the earlier and more actionable problem.
pub fn readiness_from_detection(login_required: bool, media_detected: bool) -> ProviderReadiness {
    readiness_from_detection_with_access(login_required, None, media_detected)
}

pub fn readiness_from_detection_with_access(
    login_required: bool,
    access: Option<AccessRestriction>,
    media_detected: bool,
) -> ProviderReadiness {
    if media_detected {
        ProviderReadiness::PlaybackReady
    } else if login_required {
        ProviderReadiness::LoginRequired
    } else if access.is_some() {
        ProviderReadiness::AccessRestricted
    } else {
        ProviderReadiness::Ready
    }
}

/// Human-readable description of a readiness state for the provider snapshot.
pub fn readiness_description(readiness: ProviderReadiness) -> &'static str {
    match readiness {
        ProviderReadiness::NotStarted => "Not started",
        ProviderReadiness::Launching => "Launching provider browser",
        ProviderReadiness::LoginRequired => "Sign in to the provider on its own page",
        ProviderReadiness::Ready => "Provider authenticated and ready",
        ProviderReadiness::Navigating => "Opening the title in the provider",
        ProviderReadiness::PlaybackReady => "Playback ready",
        ProviderReadiness::AccessRestricted => "This title is not available on this account",
        ProviderReadiness::Unavailable => "Provider unavailable",
        ProviderReadiness::Error => "Provider error",
    }
}

/// M5B: one true sentence for a title the provider will not play, in the second
/// person and without provider jargon. It names what to do next, which differs
/// between a region block and a plan/entitlement block.
pub fn access_restriction_message(restriction: AccessRestriction) -> &'static str {
    match restriction {
        AccessRestriction::Region => {
            "This title is not available in this participant's region. Choose another title."
        }
        AccessRestriction::Entitlement => {
            "This title is not included in this participant's subscription. Choose another title, or rent it on the provider's own page."
        }
    }
}

/// Reads the provider's own answer to "may this account play this here?".
/// A probe that fails or answers with an unknown string is treated as no
/// restriction, so an adapter bug can never block a title that plays fine.
pub fn access_restriction_from_wire(
    value: Option<&serde_json::Value>,
) -> Option<AccessRestriction> {
    match value.and_then(|v| v.as_str()) {
        Some("region") => Some(AccessRestriction::Region),
        Some("entitlement") => Some(AccessRestriction::Entitlement),
        _ => None,
    }
}

/// Percent-encodes a free-form title for use as a URL query value.
fn urlencode_query(input: &str) -> String {
    let mut out = String::new();
    for byte in input.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn unverified_compatibility_matrix() -> Vec<CompatibilityRecord> {
    [
        ProviderId::YouTube,
        ProviderId::Netflix,
        ProviderId::Prime,
        ProviderId::JioHotstar,
    ]
    .into_iter()
    .flat_map(|provider| {
        [Platform::Windows, Platform::MacOs]
            .into_iter()
            .map(move |platform| CompatibilityRecord {
                provider,
                platform,
                sync_status: None,
                verification: VerificationStatus::ExternalVerificationPending,
            })
    })
    .collect()
}

pub fn command_for_action(
    provider: ProviderId,
    command_id: u64,
    action: ProviderSyncAction,
) -> CdpCommand {
    match provider {
        ProviderId::YouTube => youtube_command(command_id, action),
        ProviderId::Netflix | ProviderId::Prime | ProviderId::JioHotstar => {
            generic_command(command_id, action)
        }
    }
}

/// map a CANONICAL coordinator commit to the provider
/// adapter action it implies. This is the bridge between the sync
/// engine's commit kinds ("PLAY"/"PAUSE"/"SEEK", position in ms) and the
/// provider CDP commands (actions with positions in seconds). None
/// means the commit does not drive the provider (unknown kind).
///
/// The coordinator remains the single authority (§15): providers
/// never see guest-originated actions directly — only canonical commits
/// produced by the host.
pub fn provider_sync_action_for_commit(
    commit_kind: &str,
    target_position_ms: u64,
) -> Option<ProviderSyncAction> {
    match commit_kind {
        "PLAY" => Some(ProviderSyncAction::Play),
        "PAUSE" => Some(ProviderSyncAction::Pause),
        "SEEK" => Some(ProviderSyncAction::Seek {
            seconds: target_position_ms as f64 / 1_000.0,
        }),
        _ => None,
    }
}

/// map a CDP/adapter execution failure to the honest runtime
/// error (§29 — no silent fallback; the user must see the
/// provider-mode failure, never a fake local playback). Mirrors
/// `map_provider_error`'s taxonomy for the command-execution path.
pub fn command_error_to_runtime_error(
    error: &crate::providers::chrome::ManagedChromeError,
) -> ProviderRuntimeError {
    match error {
        // The browser died or was closed: the page cannot accept commands.
        crate::providers::chrome::ManagedChromeError::Process(_) => {
            ProviderRuntimeError::ProviderPageClosed
        }
        // CDP-level failures on a live browser: the command was rejected
        // (page state does not accept it, player missing mid-navigation).
        crate::providers::chrome::ManagedChromeError::CdpCommand(_) => {
            ProviderRuntimeError::PlayerCommandRejected
        }
        crate::providers::chrome::ManagedChromeError::MalformedCdpResponse
        | crate::providers::chrome::ManagedChromeError::CdpTimeout
        | crate::providers::chrome::ManagedChromeError::Io(_) => ProviderRuntimeError::Unknown,
        // Launch/config errors cannot occur on an already-running session
        // but map honestly rather than silently succeeding.
        crate::providers::chrome::ManagedChromeError::ProfileBusy
        | crate::providers::chrome::ManagedChromeError::Profile(_)
        | crate::providers::chrome::ManagedChromeError::ConfirmationRequired
        | crate::providers::chrome::ManagedChromeError::ChromeUnavailable
        | crate::providers::chrome::ManagedChromeError::NonLocalCdpBind
        | crate::providers::chrome::ManagedChromeError::InvalidProviderProfile
        | crate::providers::chrome::ManagedChromeError::InvalidCdpPort => {
            ProviderRuntimeError::Unknown
        }
    }
}

/// the user-facing error code + description for a provider
/// runtime failure (stable MP-PROVIDER codes, §23). Shared-mode
/// fallback is never implied — Provider Sync failures surface as
/// Provider Sync failures.
pub fn provider_runtime_error_response(error: ProviderRuntimeError) -> (&'static str, String) {
    match error {
        ProviderRuntimeError::LoginRequired => (
            "MP-PROVIDER-004 sign in to the provider before starting playback",
            "Login required".to_string(),
        ),
        ProviderRuntimeError::MediaNotDetected => (
            "MP-PROVIDER-003 no playable media is open in the provider",
            "Media not detected".to_string(),
        ),
        ProviderRuntimeError::PlayerCommandRejected => (
            "MP-PROVIDER-003 the provider rejected the playback command",
            "Command rejected".to_string(),
        ),
        ProviderRuntimeError::ProviderPageClosed => (
            "MP-PROVIDER-003 the provider browser is closed",
            "Provider browser closed".to_string(),
        ),
        ProviderRuntimeError::CommandTimedOut => (
            "MP-PROVIDER-003 the provider command timed out",
            "The player did not answer in time. Check playback and retry.".into(),
        ),
        ProviderRuntimeError::ContentReplaced => (
            "MP-PROVIDER-008 the provider is now playing different content",
            "Content changed in the provider. Auto-play may have moved to the next episode, or someone picked another title. Return both players to the agreed title, then retry.".to_string(),
        ),
        ProviderRuntimeError::UnsupportedOperation => (
            "MP-PROVIDER-011 this page cannot do that playback operation",
            "This page's player does not support that operation. Playback continues without it.".to_string(),
        ),
        ProviderRuntimeError::Unknown => (
            "MP-PROVIDER-003 provider command failed",
            "Provider command failed".to_string(),
        ),
    }
}

pub fn login_required_command(provider: ProviderId, command_id: u64) -> CdpCommand {
    match provider {
        ProviderId::YouTube => GenericProviderAdapter.detect_page(command_id),
        ProviderId::Netflix => NetflixAdapter::default().login_required(command_id),
        ProviderId::Prime => PrimeAdapter::default().login_required(command_id),
        ProviderId::JioHotstar => HotstarAdapter::default().login_required(command_id),
    }
}

pub fn detect_media_command(provider: ProviderId, command_id: u64) -> CdpCommand {
    match provider {
        ProviderId::YouTube => YoutubeAdapter::default().detect_player(command_id),
        ProviderId::Netflix => NetflixAdapter::default().detect_media(command_id),
        ProviderId::Prime => PrimeAdapter::default().detect_media(command_id),
        ProviderId::JioHotstar => HotstarAdapter::default().detect_media(command_id),
    }
}

pub fn media_identity_command(provider: ProviderId, command_id: u64) -> CdpCommand {
    match provider {
        ProviderId::YouTube => GenericProviderAdapter.identify_media(command_id),
        ProviderId::Netflix => NetflixAdapter::default().media_identity(command_id),
        ProviderId::Prime => PrimeAdapter::default().media_identity(command_id),
        ProviderId::JioHotstar => HotstarAdapter::default().media_identity(command_id),
    }
}

/// M5B: asks the provider page whether it is refusing the title for this
/// account or region. YouTube answers through its own player error surface; the
/// subscription providers each have a different one, so the probe lives in the
/// adapter. Nothing here reads an account, a cookie or a token.
pub fn access_restriction_command(provider: ProviderId, command_id: u64) -> CdpCommand {
    match provider {
        ProviderId::YouTube => YoutubeAdapter::default().access_restriction(command_id),
        ProviderId::Netflix => NetflixAdapter::default().access_restriction(command_id),
        ProviderId::Prime => PrimeAdapter::default().access_restriction(command_id),
        ProviderId::JioHotstar => HotstarAdapter::default().access_restriction(command_id),
    }
}

pub fn position_command(provider: ProviderId, command_id: u64) -> CdpCommand {
    match provider {
        ProviderId::YouTube => YoutubeAdapter::default().get_position(command_id),
        ProviderId::Netflix | ProviderId::Prime | ProviderId::JioHotstar => {
            GenericProviderAdapter.get_position(command_id)
        }
    }
}

pub fn buffer_command(provider: ProviderId, command_id: u64) -> CdpCommand {
    match provider {
        ProviderId::YouTube => YoutubeAdapter::default().get_buffer_state(command_id),
        ProviderId::Netflix | ProviderId::Prime | ProviderId::JioHotstar => {
            GenericProviderAdapter.get_buffer_state(command_id)
        }
    }
}

pub fn map_provider_error(
    login_required: bool,
    media_detected: bool,
    target_open: bool,
) -> Option<ProviderRuntimeError> {
    if !target_open {
        return Some(ProviderRuntimeError::ProviderPageClosed);
    }
    if login_required {
        return Some(ProviderRuntimeError::LoginRequired);
    }
    if !media_detected {
        return Some(ProviderRuntimeError::MediaNotDetected);
    }
    None
}

pub fn recovery_action(
    buffer_ahead_seconds: Option<f64>,
    peer_connected: bool,
) -> ProviderRecoveryAction {
    if !peer_connected {
        return ProviderRecoveryAction::StrictGlobalPause;
    }

    match buffer_ahead_seconds {
        Some(seconds) if seconds >= 3.0 => ProviderRecoveryAction::Continue,
        _ => ProviderRecoveryAction::StrictGlobalPause,
    }
}

fn youtube_command(command_id: u64, action: ProviderSyncAction) -> CdpCommand {
    let adapter = YoutubeAdapter::default();
    let generic = GenericProviderAdapter;

    match action {
        ProviderSyncAction::Play => adapter.play(command_id),
        ProviderSyncAction::Pause => adapter.pause(command_id),
        ProviderSyncAction::Seek { seconds } => adapter.seek(command_id, seconds),
        ProviderSyncAction::SetPlaybackRate { rate } => generic.set_playback_rate(command_id, rate),
    }
}

fn generic_command(command_id: u64, action: ProviderSyncAction) -> CdpCommand {
    let adapter = GenericProviderAdapter;

    match action {
        ProviderSyncAction::Play => adapter.play(command_id),
        ProviderSyncAction::Pause => adapter.pause(command_id),
        ProviderSyncAction::Seek { seconds } => adapter.seek(command_id, seconds),
        ProviderSyncAction::SetPlaybackRate { rate } => adapter.set_playback_rate(command_id, rate),
    }
}

/// M3B: a GENERIC_LINK room has no subscription provider id, so its canonical
/// commands must be built from the generic adapter directly instead of being
/// dropped for want of a `ProviderId`.
pub fn generic_command_for_action(command_id: u64, action: ProviderSyncAction) -> CdpCommand {
    generic_command(command_id, action)
}

/// M3B: generic-link position poll (see [`generic_command_for_action`]).
pub fn generic_position_command(command_id: u64) -> CdpCommand {
    GenericProviderAdapter.get_position(command_id)
}

/// M3B: generic-link buffer poll (see [`generic_command_for_action`]).
pub fn generic_buffer_command(command_id: u64) -> CdpCommand {
    GenericProviderAdapter.get_buffer_state(command_id)
}

/// M6A: the same commands, addressed to the element the user (or discovery)
/// selected. A token that no longer resolves fails explicitly instead of
/// landing on whatever element the page happens to expose next.
pub fn generic_command_for_target(
    command_id: u64,
    action: ProviderSyncAction,
    token: &str,
) -> CdpCommand {
    let adapter = GenericProviderAdapter;

    match action {
        ProviderSyncAction::Play => adapter.play_for(command_id, token),
        ProviderSyncAction::Pause => adapter.pause_for(command_id, token),
        ProviderSyncAction::Seek { seconds } => adapter.seek_for(command_id, token, seconds),
        ProviderSyncAction::SetPlaybackRate { rate } => {
            adapter.set_playback_rate_for(command_id, token, rate)
        }
    }
}

pub fn generic_position_command_for(command_id: u64, token: &str) -> CdpCommand {
    GenericProviderAdapter.get_position_for(command_id, token)
}

pub fn generic_buffer_command_for(command_id: u64, token: &str) -> CdpCommand {
    GenericProviderAdapter.get_buffer_state_for(command_id, token)
}

pub fn generic_discovery_command(command_id: u64) -> CdpCommand {
    GenericProviderAdapter.discovery(command_id)
}

pub fn generic_capability_command(command_id: u64, token: &str) -> CdpCommand {
    GenericProviderAdapter.capability_probe(command_id, token)
}

/// M6A: the honest reason a canonical action cannot run on this page, or
/// `None` when it can. Unsupported operations are reported, never issued.
pub fn generic_unsupported_action(
    action: &ProviderSyncAction,
    capabilities: &MediaCapabilities,
) -> Option<&'static str> {
    let operation = match action {
        ProviderSyncAction::Play => GenericOperation::Play,
        ProviderSyncAction::Pause => GenericOperation::Pause,
        ProviderSyncAction::Seek { .. } => GenericOperation::Seek,
        ProviderSyncAction::SetPlaybackRate { .. } => GenericOperation::SetRate,
    };
    unsupported_operation(capabilities, operation)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expression(command: &CdpCommand) -> &str {
        command.params["expression"]
            .as_str()
            .expect("expression string")
    }

    #[test]
    fn compatibility_matrix_does_not_claim_untested_support() {
        let matrix = unverified_compatibility_matrix();

        assert_eq!(matrix.len(), 8);
        assert!(matrix.iter().all(|record| record.sync_status.is_none()));
        assert!(matrix
            .iter()
            .all(|record| record.verification == VerificationStatus::ExternalVerificationPending));
    }

    #[test]
    fn provider_ids_map_locked_provider_modules() {
        assert_eq!(provider_id_from_str("youtube"), Some(ProviderId::YouTube));
        assert_eq!(provider_id_from_str("netflix"), Some(ProviderId::Netflix));
        assert_eq!(provider_id_from_str("prime"), Some(ProviderId::Prime));
        assert_eq!(
            provider_id_from_str("jiohotstar"),
            Some(ProviderId::JioHotstar)
        );
        assert_eq!(provider_id_from_str("unknown"), None);
    }

    #[test]
    fn p3_official_handoff_only_knows_public_provider_destinations() {
        for id in ["netflix", "prime", "jiohotstar"] {
            assert!(official_provider_destination(id, None)
                .unwrap()
                .starts_with("https://"));
            assert!(require_authorized_provider_session(id).is_err());
            assert!(official_provider_destination(
                id,
                Some("https://www.youtube.com/watch?v=abcdefghijk")
            )
            .is_err());
        }
        assert!(official_provider_destination("unknown", None).is_err());
        assert_eq!(
            official_provider_destination("youtube", Some("https://youtu.be/abcdefghijk")).unwrap(),
            "https://www.youtube.com/watch?v=abcdefghijk"
        );
        assert!(require_authorized_provider_session("youtube").is_ok());
    }

    #[test]
    fn m38_explicit_official_title_links_are_local_manual_destinations() {
        for (provider, link, expected) in [
            (
                "netflix",
                "https://www.netflix.com/watch/12345678?ep=12345679&token=private",
                "https://www.netflix.com/watch/12345678?ep=12345679",
            ),
            (
                "prime",
                "https://www.primevideo.com/detail/B012345678?eid=episode2&auth=private#private",
                "https://www.primevideo.com/detail/B012345678?eid=episode2",
            ),
            (
                "jiohotstar",
                "https://www.hotstar.com/in/shows/fixture/1234567890?key=private",
                "https://www.hotstar.com/in/shows/fixture/1234567890",
            ),
        ] {
            assert_eq!(
                official_provider_destination(provider, Some(link)).unwrap(),
                expected
            );
            assert!(require_authorized_provider_session(provider).is_err());
        }
        for link in [
            "https://netflix.com.evil.example/watch/12345678",
            "https://www.netflix.com@evil.example/watch/12345678",
            "https://user:pass@www.netflix.com/watch/12345678",
            "https://www.netflix.com:444/watch/12345678",
            "http://www.netflix.com/watch/12345678",
            "https://www.netflix.com/browse",
            "https://www.netflix.com/watch/12345678?ep=a&ep=b",
        ] {
            assert!(official_provider_destination("netflix", Some(link)).is_err());
        }
    }

    #[test]
    fn browser_only_services_refuse_control_regardless_of_signin_and_never_offer_capture_as_unlock()
    {
        for name in ["netflix", "prime", "jiohotstar"] {
            assert!(require_authorized_provider_session(name)
                .unwrap_err()
                .starts_with("MP-PROVIDER-004 BROWSER_ONLY"));
        }
        for capability in provider_capabilities() {
            assert!(!capability.shared_available);
            assert_eq!(capability.connection_state, "UNLINKED");
            assert!(capability
                .shared_reason
                .contains("does not share provider video"));
        }
        assert!(matches!(
            provider_mode_gate("PROVIDER_SHARED", false),
            ProviderModeGate::SharedUnverified
        ));
        assert!(matches!(
            provider_mode_gate("PROVIDER_SHARED", true),
            ProviderModeGate::Unsupported
        ));
    }
    #[test]
    fn p3_capabilities_only_expose_official_embed_as_sync_candidate() {
        let capabilities = provider_capabilities();

        assert_eq!(capabilities.len(), 4);
        for capability in &capabilities {
            let youtube = capability.id == "youtube";
            assert_eq!(capability.sync_available, youtube);
            assert_eq!(
                capability.playback_method,
                if youtube {
                    "YOUTUBE_EMBED"
                } else {
                    "EXTERNAL_ONLY"
                }
            );
            assert_eq!(capability.actions.is_empty(), !youtube);
        }
        assert!(capabilities
            .iter()
            .all(|capability| capability.connection_state == "UNLINKED"
                && !capability.shared_available
                && capability
                    .actions
                    .iter()
                    .all(|record| record.evidence != ActionEvidence::LiveVerified)));
        assert_eq!(
            capabilities
                .iter()
                .map(|capability| capability.verification.as_str())
                .collect::<Vec<_>>(),
            vec!["NOT_LIVE_VERIFIED"; 4]
        );
        assert!(capabilities
            .iter()
            .all(|capability| capability.support_level
                == if capability.id == "youtube" {
                    "PARTIAL"
                } else {
                    "UNAVAILABLE"
                }));
        assert_eq!(
            capabilities
                .iter()
                .find(|capability| capability.id == "youtube")
                .map(|capability| capability.title_resolution.as_str()),
            Some("DIRECT_URL")
        );
        assert!(capabilities
            .iter()
            .filter(|capability| capability.id != "youtube")
            .all(|capability| capability.title_resolution == "EXTERNAL_TITLE_OR_HOME"));
    }

    #[test]
    fn evidence_never_claims_two_device_entitlement_or_recovery_support() {
        for provider in [
            ProviderId::YouTube,
            ProviderId::Netflix,
            ProviderId::Prime,
            ProviderId::JioHotstar,
        ] {
            let actions = provider_actions(provider);
            for name in [
                "two_device_sync",
                "entitlement_or_region_failure",
                "session_expiry_recovery",
                "site_change_resilience",
            ] {
                let action = actions
                    .iter()
                    .find(|record| record.operation == name)
                    .unwrap_or_else(|| panic!("{provider:?} omits {name}"));
                assert_eq!(
                    action.evidence,
                    ActionEvidence::Unverified,
                    "{name} claims evidence it does not have"
                );
            }
        }
    }

    #[test]
    fn live_evidence_is_confined_to_operations_the_macos_run_observed() {
        let live = |provider: ProviderId| -> Vec<&'static str> {
            provider_actions(provider)
                .iter()
                .filter(|record| record.evidence == ActionEvidence::LiveVerified)
                .map(|record| record.operation)
                .collect()
        };
        assert_eq!(
            live(ProviderId::YouTube),
            vec![
                "managed_chrome_launch",
                "pause_command",
                "playback_observation",
                "provider_page_navigation",
                "seek_command",
            ]
        );
        for provider in [
            ProviderId::Netflix,
            ProviderId::Prime,
            ProviderId::JioHotstar,
        ] {
            assert!(
                live(provider).is_empty(),
                "{provider:?} has no real-page run to claim"
            );
        }
    }

    #[test]
    fn every_operation_is_listed_once_with_a_reason_for_its_tier() {
        for provider in [
            ProviderId::YouTube,
            ProviderId::Netflix,
            ProviderId::Prime,
            ProviderId::JioHotstar,
        ] {
            let actions = provider_actions(provider);
            assert!(!actions.is_empty());
            let mut names: Vec<&str> = actions.iter().map(|record| record.operation).collect();
            names.sort_unstable();
            let before = names.len();
            names.dedup();
            assert_eq!(names.len(), before, "duplicate operation");
            assert!(
                actions
                    .iter()
                    .all(|record| !record.note.trim().is_empty() && !record.note.contains('{')),
                "each tier needs an untemplated reason"
            );
        }
    }

    #[test]
    fn provider_home_urls_are_https_and_never_empty() {
        for provider in [
            ProviderId::YouTube,
            ProviderId::Netflix,
            ProviderId::Prime,
            ProviderId::JioHotstar,
        ] {
            let url = provider_home_url(provider);
            assert!(
                url.starts_with("https://"),
                "home URL for {provider:?} must be https"
            );
            assert!(!url.is_empty());
        }
    }

    #[test]
    fn provider_search_url_returns_none_for_empty_title() {
        for provider in [
            ProviderId::YouTube,
            ProviderId::Netflix,
            ProviderId::Prime,
            ProviderId::JioHotstar,
        ] {
            assert_eq!(provider_search_url(provider, ""), None);
            assert_eq!(provider_search_url(provider, "   "), None);
        }
    }

    #[test]
    fn provider_search_url_encodes_non_empty_title() {
        for provider in [
            ProviderId::YouTube,
            ProviderId::Netflix,
            ProviderId::Prime,
            ProviderId::JioHotstar,
        ] {
            let url = provider_search_url(provider, "Inception 2010").unwrap();
            assert!(url.starts_with("https://"));
            assert!(url.contains("Inception"));
            assert!(url.contains('+') || url.contains("%20"));
        }
    }

    // ── canonical-commit dispatch + error mapping ─────

    #[test]
    fn canonical_commits_map_to_provider_actions_with_second_positions() {
        assert_eq!(
            provider_sync_action_for_commit("PLAY", 0),
            Some(ProviderSyncAction::Play)
        );
        assert_eq!(
            provider_sync_action_for_commit("PAUSE", 42_000),
            Some(ProviderSyncAction::Pause)
        );
        assert_eq!(
            provider_sync_action_for_commit("SEEK", 90_000),
            Some(ProviderSyncAction::Seek { seconds: 90.0 })
        );
        // Unknown commit kinds drive nothing (never a guessed action).
        assert_eq!(provider_sync_action_for_commit("REWIND", 1_000), None);
        assert_eq!(provider_sync_action_for_commit("", 0), None);
    }

    #[test]
    fn command_errors_map_to_honest_runtime_errors() {
        use crate::providers::chrome::ManagedChromeError;
        // A dead browser is a closed page, never a silent success.
        assert_eq!(
            command_error_to_runtime_error(&ManagedChromeError::Process("exited".into())),
            ProviderRuntimeError::ProviderPageClosed
        );
        // A rejected CDP command is a rejected player command.
        assert_eq!(
            command_error_to_runtime_error(&ManagedChromeError::CdpCommand("no player".into())),
            ProviderRuntimeError::PlayerCommandRejected
        );
        // Transport-level failures stay Unknown (no false specificity).
        assert_eq!(
            command_error_to_runtime_error(&ManagedChromeError::CdpTimeout),
            ProviderRuntimeError::Unknown
        );
        assert_eq!(
            command_error_to_runtime_error(&ManagedChromeError::MalformedCdpResponse),
            ProviderRuntimeError::Unknown
        );
    }

    #[test]
    fn runtime_error_responses_use_stable_provider_codes() {
        let (code, _) = provider_runtime_error_response(ProviderRuntimeError::LoginRequired);
        assert!(
            code.starts_with("MP-PROVIDER-004"),
            "login gate code: {code}"
        );
        for error in [
            ProviderRuntimeError::MediaNotDetected,
            ProviderRuntimeError::PlayerCommandRejected,
            ProviderRuntimeError::ProviderPageClosed,
            ProviderRuntimeError::Unknown,
        ] {
            let (code, _) = provider_runtime_error_response(error);
            assert!(code.starts_with("MP-PROVIDER-003"), "code: {code}");
        }
        let (code, description) =
            provider_runtime_error_response(ProviderRuntimeError::UnsupportedOperation);
        assert!(code.starts_with("MP-PROVIDER-011"), "code: {code}");
        assert!(description.contains("does not support"));
    }

    #[test]
    fn every_provider_dispatches_through_the_same_adapter_interface() {
        // The coordinator's dispatch is provider-agnostic: the same action
        // produces a CDP command for every provider (§8 — no
        // provider-specific logic outside adapters).
        for provider in [
            ProviderId::YouTube,
            ProviderId::Netflix,
            ProviderId::Prime,
            ProviderId::JioHotstar,
        ] {
            let play = command_for_action(provider, 1, ProviderSyncAction::Play);
            let pause = command_for_action(provider, 2, ProviderSyncAction::Pause);
            let seek = command_for_action(provider, 3, ProviderSyncAction::Seek { seconds: 12.5 });
            assert!(play.method.starts_with("Runtime."), "{provider:?}");
            assert!(pause.method.starts_with("Runtime."), "{provider:?}");
            assert!(seek.method.starts_with("Runtime."), "{provider:?}");
        }
    }

    #[test]
    fn readiness_from_detection_is_truthful_and_distinct() {
        assert_eq!(
            readiness_from_detection(false, false),
            ProviderReadiness::Ready
        );
        assert_eq!(
            readiness_from_detection(true, false),
            ProviderReadiness::LoginRequired
        );
        assert_eq!(
            readiness_from_detection(false, true),
            ProviderReadiness::PlaybackReady
        );
        assert_eq!(
            readiness_from_detection(true, true),
            ProviderReadiness::PlaybackReady
        );
    }

    /// M5B: a title the account/region cannot play is not a sign-in problem.
    /// The probe's answer must win over "Ready" but never over real playback,
    /// and an unknown or missing answer must never block a title.
    #[test]
    fn access_restriction_is_its_own_readiness_state() {
        assert_eq!(
            readiness_from_detection_with_access(false, Some(AccessRestriction::Region), false),
            ProviderReadiness::AccessRestricted
        );
        assert_eq!(
            readiness_from_detection_with_access(
                false,
                Some(AccessRestriction::Entitlement),
                false
            ),
            ProviderReadiness::AccessRestricted
        );
        // Sign-in is the earlier, more actionable problem.
        assert_eq!(
            readiness_from_detection_with_access(true, Some(AccessRestriction::Region), false),
            ProviderReadiness::LoginRequired
        );
        // A playing title is proof, whatever a stale notice says.
        assert_eq!(
            readiness_from_detection_with_access(false, Some(AccessRestriction::Entitlement), true),
            ProviderReadiness::PlaybackReady
        );
        assert_eq!(
            readiness_from_detection_with_access(false, None, false),
            ProviderReadiness::Ready
        );
    }

    #[test]
    fn access_restriction_wire_values_normalize_safely() {
        assert_eq!(
            access_restriction_from_wire(Some(&serde_json::json!("region"))),
            Some(AccessRestriction::Region)
        );
        assert_eq!(
            access_restriction_from_wire(Some(&serde_json::json!("entitlement"))),
            Some(AccessRestriction::Entitlement)
        );
        assert_eq!(
            access_restriction_from_wire(Some(&serde_json::json!("something-new"))),
            None
        );
        assert_eq!(
            access_restriction_from_wire(Some(&serde_json::Value::Null)),
            None
        );
        assert_eq!(access_restriction_from_wire(None), None);
        assert!(access_restriction_message(AccessRestriction::Region).contains("region"));
        assert!(access_restriction_message(AccessRestriction::Entitlement).contains("subscription"));
    }

    /// Every provider must answer the access probe, including the generic
    /// fallback, or one provider would silently lose the detection.
    #[test]
    fn every_provider_has_an_access_probe() {
        for provider in [
            ProviderId::YouTube,
            ProviderId::Netflix,
            ProviderId::Prime,
            ProviderId::JioHotstar,
        ] {
            let command = access_restriction_command(provider, 9);
            assert_eq!(command.method, "Runtime.evaluate", "{provider:?}");
            let source = command.params["expression"].as_str().unwrap();
            assert!(source.contains("region"), "{provider:?}");
            assert!(source.contains("entitlement"), "{provider:?}");
        }
    }

    #[test]
    fn readiness_description_maps_every_variant() {
        for variant in [
            ProviderReadiness::NotStarted,
            ProviderReadiness::Launching,
            ProviderReadiness::LoginRequired,
            ProviderReadiness::Ready,
            ProviderReadiness::Navigating,
            ProviderReadiness::PlaybackReady,
            ProviderReadiness::AccessRestricted,
            ProviderReadiness::Unavailable,
            ProviderReadiness::Error,
        ] {
            let desc = readiness_description(variant);
            assert!(
                !desc.is_empty(),
                "description for {variant:?} must not be empty"
            );
        }
    }

    #[test]
    fn generic_links_require_an_http_url_with_a_host() {
        assert!(generic_link_accepts_url("https://example.com/movie.mp4"));
        assert!(generic_link_accepts_url("http://media.example/movie.m3u8"));
        assert!(!generic_link_accepts_url("movieparty://join/room"));
        assert!(!generic_link_accepts_url("not-a-url"));
    }

    // ── F46: generic links must not point at the local machine or LAN ────

    #[test]
    fn f46_generic_link_accepts_public_destinations() {
        for url in [
            "https://example.com/movie.mp4",
            "https://media.example/watch/1",
            "http://media.example/movie.m3u8",
            "https://www.netflix.com/watch/1",
            "https://a.b.c.example.co.uk/x",
        ] {
            assert!(generic_link_accepts_url(url), "{url} must be accepted");
        }
    }

    #[test]
    fn f46_generic_link_refuses_loopback_destinations() {
        for url in [
            "http://localhost/admin",
            "https://localhost:8443/",
            "http://LOCALHOST/",
            "http://sub.localhost/x",
            "http://127.0.0.1:8080/admin",
            "https://127.0.0.1/",
            "http://127.1/",
            "http://2130706433/",
            "http://[::1]/",
            "http://[::1]:9000/",
            "http://[::ffff:127.0.0.1]/",
        ] {
            assert!(
                !generic_link_accepts_url(url),
                "{url} resolves to the local machine and must be refused"
            );
        }
    }

    #[test]
    fn f46_generic_link_refuses_private_and_local_networks() {
        for url in [
            "http://10.0.0.5/admin",
            "http://192.168.1.1/",
            "http://172.16.4.4/",
            "http://169.254.169.254/latest/meta-data/",
            "http://100.64.0.7:8080/",
            "http://0.0.0.0/",
            "http://printer.local/",
            "http://[fe80::1]/",
            "http://[fd00::1]/",
        ] {
            assert!(
                !generic_link_accepts_url(url),
                "{url} is a private/local destination and must be refused"
            );
        }
    }

    #[test]
    fn m29a_generic_link_refuses_cgnat_multicast_reserved_and_mapped_ipv6() {
        for url in [
            "http://100.127.255.254/",
            "http://[::ffff:100.64.0.7]/",
            "http://[::127.0.0.1]/",
            "http://[ff02::1]/",
            "http://224.0.0.1/",
            "http://[2001:db8::1]/",
            "http://198.18.0.1/",
            "http://192.0.0.1/",
            "http://192.0.2.1/",
            "http://[64:ff9b::7f00:1]/",
            "http://[2002:7f00:1::]/",
            "http://router.internal/",
            "http://intranet/",
        ] {
            assert!(
                !generic_link_accepts_url(url),
                "{url} is not a public destination and must be refused"
            );
        }
        for url in [
            "https://example.com/watch/42",
            "http://[::ffff:8.8.8.8]/",
            "http://100.63.255.255/",
            "http://100.128.0.0/",
            "http://198.20.0.1/",
        ] {
            assert!(
                generic_link_accepts_url(url),
                "{url} is a public destination and must stay accepted"
            );
        }
    }

    #[test]
    fn f46_generic_link_refuses_malformed_and_unsupported_input() {
        for url in [
            "",
            "   ",
            "not-a-url",
            "example.com/watch",
            "movieparty://join/room",
            "file:///Users/me/movie.mp4",
            "javascript:alert(1)",
            "https://",
            "http:///path",
            "https:///",
        ] {
            assert!(
                !generic_link_accepts_url(url),
                "{url:?} must not be accepted"
            );
        }
    }

    #[test]
    fn f46_supported_provider_urls_are_unaffected() {
        // The hardening must not disturb the allow-listed provider path.
        assert!(provider_accepts_url(
            ProviderId::Netflix,
            "https://www.netflix.com/watch/1"
        ));
        assert!(provider_accepts_url(
            ProviderId::YouTube,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        ));
    }

    // ── MP-19: the destination is the *parsed* host, not the authority text ──

    #[test]
    fn mp19_userinfo_cannot_masquerade_as_a_public_destination() {
        // The reported bypass. Hand-splitting the authority read
        // `https://x@127.0.0.1:8080/` as the host `x@127.0.0.1` — not an
        // `IpAddr`, containing a dot, and not all digits — so it satisfied the
        // public-destination test while Chrome would navigate to loopback.
        for url in [
            "https://x@127.0.0.1:8080/",
            "https://x@127.0.0.1/",
            "http://user@localhost/",
            "http://user:pass@127.0.0.1:9000/admin",
            "https://anything@[::1]/",
            "https://user@192.168.1.10/",
            "https://user@10.0.0.1/",
            "https://user@printer.local/",
            "https://user@100.64.0.7/",
        ] {
            assert!(
                !generic_link_accepts_url(url),
                "{url} reaches the local machine or LAN through userinfo and must be refused"
            );
        }
    }

    #[test]
    fn mp19_userinfo_on_a_public_host_remains_accepted() {
        // A no-narrowing guard, and an honest record of what changed: the
        // pre-MP-19 parser accepted this too (its string test let
        // `x@example.com` through), and so does the parsed-host version. The
        // destination really is `example.com`, which is public, so nothing
        // outside the public internet becomes reachable either way.
        //
        // Verified against the old parser as a control: this test passes on
        // both, which is exactly why the finding is a *local-destination*
        // bypass and not a provider-domain bypass.
        assert!(generic_link_accepts_url("https://x@example.com/movie.mp4"));
    }

    #[test]
    fn mp19_provider_allowlist_is_judged_on_the_parsed_host() {
        // A non-provider host wearing a provider name in its userinfo must not
        // be admitted. This is NOT a provider-domain bypass in the shipped
        // code — the previous parser refused these too, because it compared the
        // raw authority text and `netflix.com@evil.example` matches no provider
        // suffix — but the reason must not rest on that accident.
        for url in [
            "https://netflix.com@evil.example/watch/1",
            "https://www.netflix.com@evil.example/",
            "https://evil.example/?netflix.com",
            "https://evil.example/#netflix.com",
            "https://netflix.com.evil.example/watch/1",
            "https://notnetflix.com/watch/1",
        ] {
            assert!(
                !provider_accepts_url(ProviderId::Netflix, url),
                "{url} is not a netflix.com destination and must be refused"
            );
        }

        // A literal address is never a provider domain.
        for url in ["https://127.0.0.1/watch/1", "https://[::1]/watch/1"] {
            assert!(
                !provider_accepts_url(ProviderId::Netflix, url),
                "{url} is an address, not a provider domain"
            );
        }

        // Genuine destinations are untouched.
        for url in [
            "https://netflix.com/watch/1",
            "https://www.netflix.com/watch/1",
            "https://netflix.com/",
        ] {
            assert!(
                provider_accepts_url(ProviderId::Netflix, url),
                "{url} is a genuine netflix.com URL and must be accepted"
            );
        }
    }

    #[test]
    fn mp19_numeric_host_shorthands_are_normalised_to_their_address() {
        // These denote loopback without parsing as an `Ipv4Addr` from text.
        // The URL parser normalises them, so they are judged as addresses.
        for url in [
            "http://127.1/",
            "http://2130706433/",
            "http://0x7f.1/",
            "http://0177.0.0.1/",
            "http://127.0.0.1./",
        ] {
            assert!(
                !generic_link_accepts_url(url),
                "{url} denotes a loopback address and must be refused"
            );
        }
    }

    #[test]
    fn provider_launch_rejects_mismatched_urls() {
        assert!(provider_accepts_url(
            ProviderId::YouTube,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        ));
        assert!(provider_accepts_url(
            ProviderId::Netflix,
            "https://www.netflix.com/watch/1"
        ));
        assert!(!provider_accepts_url(
            ProviderId::Netflix,
            "https://example.com/watch/1"
        ));
        assert!(!provider_accepts_url(
            ProviderId::YouTube,
            "https://www.youtube.com/watch?v=too-short"
        ));
    }

    #[test]
    fn sync_actions_build_host_committed_media_commands() {
        let play = command_for_action(ProviderId::YouTube, 1, ProviderSyncAction::Play);
        let seek = command_for_action(
            ProviderId::Netflix,
            2,
            ProviderSyncAction::Seek { seconds: 120.0 },
        );

        assert!(expression(&play).contains(".play()"));
        assert!(expression(&seek).contains("currentTime = 120"));
    }

    #[test]
    fn provider_runtime_commands_cover_detection_identity_position_and_buffer() {
        for provider in [
            ProviderId::YouTube,
            ProviderId::Netflix,
            ProviderId::Prime,
            ProviderId::JioHotstar,
        ] {
            assert_eq!(
                login_required_command(provider, 1).method,
                "Runtime.evaluate"
            );
            assert_eq!(detect_media_command(provider, 2).method, "Runtime.evaluate");
            assert_eq!(
                media_identity_command(provider, 3).method,
                "Runtime.evaluate"
            );
            assert_eq!(position_command(provider, 4).method, "Runtime.evaluate");
            assert_eq!(buffer_command(provider, 5).method, "Runtime.evaluate");
        }
    }

    #[test]
    fn targeted_generic_commands_address_the_selected_element() {
        let token = "mp:t:movie1";
        for action in [
            ProviderSyncAction::Play,
            ProviderSyncAction::Pause,
            ProviderSyncAction::Seek { seconds: 12.0 },
            ProviderSyncAction::SetPlaybackRate { rate: 1.25 },
        ] {
            let command = generic_command_for_target(1, action, token);
            assert_eq!(command.method, "Runtime.evaluate");
            assert!(expression(&command).contains(token));
        }

        assert!(expression(&generic_position_command_for(2, token)).contains(token));
        assert!(expression(&generic_buffer_command_for(3, token)).contains(token));
        assert!(expression(&generic_capability_command(4, token)).contains("durationFinite"));
        assert!(expression(&generic_discovery_command(5)).contains("candidates"));
    }

    #[test]
    fn unsupported_generic_operations_are_named_before_dispatch() {
        let plain = MediaCapabilities {
            position: true,
            play_pause: true,
            ..Default::default()
        };

        assert_eq!(
            generic_unsupported_action(&ProviderSyncAction::Seek { seconds: 4.0 }, &plain),
            Some("this player does not allow seeking")
        );
        assert_eq!(
            generic_unsupported_action(&ProviderSyncAction::SetPlaybackRate { rate: 2.0 }, &plain),
            Some("this player does not allow playback-rate changes")
        );
        assert!(generic_unsupported_action(&ProviderSyncAction::Play, &plain).is_none());
        assert!(generic_unsupported_action(
            &ProviderSyncAction::Seek { seconds: 4.0 },
            &MediaCapabilities {
                seekable: true,
                ..plain
            }
        )
        .is_none());
    }

    #[test]
    fn maps_provider_runtime_errors_without_claiming_support() {
        assert_eq!(
            map_provider_error(false, true, false),
            Some(ProviderRuntimeError::ProviderPageClosed)
        );
        assert_eq!(
            map_provider_error(true, false, true),
            Some(ProviderRuntimeError::LoginRequired)
        );
        assert_eq!(
            map_provider_error(false, false, true),
            Some(ProviderRuntimeError::MediaNotDetected)
        );
        assert_eq!(map_provider_error(false, true, true), None);
    }

    #[test]
    fn buffer_or_disconnect_requires_strict_global_pause() {
        assert_eq!(
            recovery_action(Some(5.0), true),
            ProviderRecoveryAction::Continue
        );
        assert_eq!(
            recovery_action(Some(2.9), true),
            ProviderRecoveryAction::StrictGlobalPause
        );
        assert_eq!(
            recovery_action(None, true),
            ProviderRecoveryAction::StrictGlobalPause
        );
        assert_eq!(
            recovery_action(Some(10.0), false),
            ProviderRecoveryAction::StrictGlobalPause
        );
    }

    // ── F56/F57: the Provider Shared boundary ────────────────────────────

    #[test]
    fn f56_stable_provider_sync_mode_is_allowed() {
        assert!(matches!(
            provider_mode_gate("PROVIDER_SYNC", false),
            ProviderModeGate::Stable
        ));
        // A verified diagnostic must not change that — the stable path is the
        // stable path either way.
        assert!(matches!(
            provider_mode_gate("PROVIDER_SYNC", true),
            ProviderModeGate::Stable
        ));
    }

    #[test]
    fn f56_shared_mode_is_refused_without_a_verified_diagnostic() {
        assert!(matches!(
            provider_mode_gate("PROVIDER_SHARED", false),
            ProviderModeGate::SharedUnverified
        ));
    }

    #[test]
    fn f57_shared_mode_stays_refused_even_on_a_verified_device() {
        // The second half of the double gate: the experimental path is
        // unreachable from a stable build no matter what the diagnostic says.
        assert!(matches!(
            provider_mode_gate("PROVIDER_SHARED", true),
            ProviderModeGate::Unsupported
        ));
    }

    #[test]
    fn f56_unknown_modes_are_refused() {
        for mode in [
            "",
            "OFF",
            "SHARED",
            "provider_shared",
            "PROVIDER_SYNC ",
            "GENERIC_LINK",
        ] {
            assert!(
                matches!(
                    provider_mode_gate(mode, false),
                    ProviderModeGate::Unsupported
                ),
                "{mode:?} must not open a provider path"
            );
        }
    }

    #[test]
    fn f57_no_mode_other_than_sync_ever_reaches_the_stable_path() {
        // Exhaustive over the modes the app can name, in both diagnostic
        // states: only PROVIDER_SYNC proceeds.
        for mode in ["PROVIDER_SYNC", "PROVIDER_SHARED", "", "OFF", "junk"] {
            for verified in [false, true] {
                let gate = provider_mode_gate(mode, verified);
                assert_eq!(
                    matches!(gate, ProviderModeGate::Stable),
                    mode == "PROVIDER_SYNC",
                    "{mode:?} verified={verified} must not be Stable"
                );
            }
        }
    }

    // ── Provider launch URL ──────────────────────────────────────────────
    //
    // Regression guards for the "Create party does nothing" defect.
    //
    // The fact these pin, which is easy to miss: for YouTube
    // `provider_accepts_url` requires a real 11-character VIDEO id, so the home
    // page the app itself opens (`https://www.youtube.com/`) is rejected BY
    // DESIGN. The fall-through path therefore cannot carry a YouTube room at
    // all — the flow only works through `launch_provider`'s "reuse the open
    // session" branch. Room creation used to destroy that session, which is
    // exactly why the button did nothing.

    const YT_VIDEO: &str = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";

    #[test]
    fn provider_launch_url_prefers_the_incoming_url_when_it_matches() {
        let resolved = resolve_provider_launch_url(
            ProviderId::YouTube,
            YT_VIDEO,
            Some("youtube"),
            Some("https://www.youtube.com/"),
            "youtube",
        );
        assert_eq!(resolved.as_deref(), Some(YT_VIDEO));
    }

    #[test]
    fn provider_launch_url_falls_back_to_the_page_the_backend_opened() {
        for incoming in ["", "not a url", "https://www.netflix.com/watch/1"] {
            let resolved = resolve_provider_launch_url(
                ProviderId::YouTube,
                incoming,
                Some("youtube"),
                Some(YT_VIDEO),
                "youtube",
            );
            assert_eq!(
                resolved.as_deref(),
                Some(YT_VIDEO),
                "incoming {incoming:?} should fall back to the page the backend opened"
            );
        }
    }

    #[test]
    fn provider_launch_url_accepts_a_provider_home_page_for_host_based_providers() {
        // Netflix/Prime/JioHotstar are host-based, so the page the app opens is
        // itself an acceptable launch destination.
        let resolved = resolve_provider_launch_url(
            ProviderId::Netflix,
            "https://www.netflix.com/browse",
            None,
            None,
            "netflix",
        );
        assert_eq!(resolved.as_deref(), Some("https://www.netflix.com/browse"));
    }

    #[test]
    fn provider_launch_url_refuses_a_stored_url_from_another_provider() {
        // Safety boundary: the stored page belongs to Netflix while the user is
        // creating a YouTube party. It must never be borrowed.
        let resolved = resolve_provider_launch_url(
            ProviderId::YouTube,
            "",
            Some("netflix"),
            Some("https://www.netflix.com/watch/1"),
            "youtube",
        );
        assert_eq!(resolved, None);
    }

    #[test]
    fn provider_launch_url_refuses_when_nothing_is_acceptable() {
        // No stored record at all -> a hard failure, not a silent guess.
        assert_eq!(
            resolve_provider_launch_url(ProviderId::YouTube, "", None, None, "youtube"),
            None
        );
        // Stored provider matches, but its URL is outside the allowlist.
        assert_eq!(
            resolve_provider_launch_url(
                ProviderId::YouTube,
                "",
                Some("youtube"),
                Some("https://example.com/not-a-provider"),
                "youtube",
            ),
            None
        );
    }

    /// M5B: the watch loop must notice that the provider page moved on — an
    /// auto-played next episode, a participant choosing another title, or a
    /// redirect — instead of silently drift-correcting two different titles.
    #[test]
    fn content_replacement_is_detected_by_id_or_title() {
        use ProviderRuntimeError::ContentReplaced;

        // Same title, same id: nothing changed.
        assert_eq!(
            content_replaced(
                "netflix",
                Some("80100172"),
                Some("Stranger Things | Netflix"),
                Some("Stranger Things | Netflix"),
                Some("80100172"),
                Some("netflix"),
            ),
            None
        );
        // Episode auto-advance on a provider that keeps the show id: the page
        // title changes (episode name), so the replacement is caught.
        assert_eq!(
            content_replaced(
                "netflix",
                Some("80100172"),
                Some("Stranger Things | Netflix"),
                Some("The Vanishing of Will Byers | Netflix"),
                Some("80100172"),
                Some("netflix"),
            ),
            Some(ContentReplaced)
        );
        // A different id on the same provider is always a replacement.
        assert_eq!(
            content_replaced(
                "prime",
                Some("0ABCDEF"),
                Some("The Boys"),
                Some("The Boys"),
                Some("0GHIJKL"),
                Some("prime"),
            ),
            Some(ContentReplaced)
        );
        // Leaving the provider entirely (redirect to a search page) is caught
        // even when the id cannot be parsed there.
        assert_eq!(
            content_replaced(
                "jiohotstar",
                Some("1260012345"),
                None,
                Some("Search - JioHotstar"),
                Some("1260012345"),
                Some("youtube"),
            ),
            Some(ContentReplaced)
        );
        // Unreadable identity is MediaNotDetected's job, not a replacement.
        assert_eq!(
            content_replaced("netflix", Some("80100172"), None, Some(""), None, None,),
            None
        );
    }

    #[test]
    fn content_replaced_error_names_the_recovery() {
        let (code, message) =
            provider_runtime_error_response(ProviderRuntimeError::ContentReplaced);
        assert!(code.contains("MP-PROVIDER-008"));
        assert!(message.contains("next episode"));
        assert!(message.contains("agreed title"));
    }

    /// Documents WHY the fix is "keep the session alive" rather than "loosen the
    /// allowlist": the page the app itself opens for YouTube is not an
    /// acceptable launch URL, so the reuse branch is the only viable path.
    #[test]
    fn youtube_home_page_is_not_a_launch_url_by_design() {
        assert!(!provider_accepts_url(
            ProviderId::YouTube,
            "https://www.youtube.com/"
        ));
        assert!(provider_accepts_url(ProviderId::YouTube, YT_VIDEO));
    }
}
