//! M18A (M6B completion): the versioned generic website content descriptor,
//! the compatibility rules a guest applies to it, and the generation guard that
//! keeps stale commands away from replacement media.
//!
//! A generic link is an ordinary web page. The host can describe what it is
//! looking at, but it cannot promise that the guest's page is the same movie:
//! opening the same URL may land a different viewer on a trailer, an advert, a
//! region variant or a signed-in library page. So the descriptor carries only
//! what can be compared (a destination, a stable page/media fingerprint where
//! the page offers one, the title, the reported duration, liveness and the
//! measured capabilities of the element) and the guest decides for itself.
//!
//! Nothing here ever carries cookies, authorization headers, session tokens,
//! signed media URLs or browser credentials: the destination keeps the origin
//! and a digest of the path, every media identifier is a digest, and the query
//! string is discarded before it can reach the wire.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::generic::MediaCapabilities;

/// Wire version of [`GenericSourceDescriptor`]. A peer that does not speak this
/// version refuses the source instead of guessing at its fields.
pub const GENERIC_SOURCE_VERSION: u16 = 1;

/// Separates our digests from any other use of the same page facts.
const FINGERPRINT_DOMAIN: &str = "movie-party/generic-source/v1";

/// A title longer than this is page noise, not a movie name.
const MAX_TITLE_CHARS: usize = 200;

/// Two encodes of one movie can differ by seconds (trimmed credits, an ad slot
/// removed). This is a sync tolerance, never an identity test.
pub const DURATION_TOLERANCE_MS: u64 = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GenericSourceError {
    /// The destination is not an http(s) page.
    NotAWebPage,
    /// The URL carried inline credentials; it is refused outright.
    UnsafeDestination,
    /// A peer sent a descriptor version this build does not implement.
    UnsupportedVersion,
    /// The descriptor belongs to another room.
    WrongRoom,
    /// The command was addressed to media that has since been replaced.
    StaleGeneration,
    /// The guest has not opened the page, so it has nothing to select.
    PageNotOpened,
    /// The guest's own discovery found no player element.
    NoPlayer,
    /// The two sides are known to be different content; no click may make the
    /// guest ready.
    ContentMismatch,
    /// The guest was asked to confirm a match, but no metadata match exists.
    NotConfirmable,
    /// Authorization to drive the page was withdrawn.
    Withdrawn,
    /// The guest asked to open the host's page, but the descriptor carried no
    /// address safe to hand over, so the guest has to supply its own.
    DestinationNotShareable,
}

impl GenericSourceError {
    /// Stable machine code for the UI and the issue register.
    pub fn code(self) -> &'static str {
        match self {
            GenericSourceError::NotAWebPage => "MP-GEN-001",
            GenericSourceError::UnsafeDestination => "MP-GEN-002",
            GenericSourceError::UnsupportedVersion => "MP-GEN-003",
            GenericSourceError::WrongRoom => "MP-GEN-004",
            GenericSourceError::StaleGeneration => "MP-GEN-005",
            GenericSourceError::PageNotOpened => "MP-GEN-006",
            GenericSourceError::NoPlayer => "MP-GEN-007",
            GenericSourceError::ContentMismatch => "MP-GEN-008",
            GenericSourceError::NotConfirmable => "MP-GEN-009",
            GenericSourceError::Withdrawn => "MP-GEN-010",
            GenericSourceError::DestinationNotShareable => "MP-GEN-011",
        }
    }

    /// Honest, user-facing copy. None of these blame the other participant.
    pub fn message(self) -> &'static str {
        match self {
            GenericSourceError::NotAWebPage => {
                "This link is not a web page Movie Party can inspect."
            }
            GenericSourceError::UnsafeDestination => {
                "This link embeds its own sign-in details, so Movie Party will not share it."
            }
            GenericSourceError::UnsupportedVersion => {
                "The other Movie Party is a different version and cannot share this source."
            }
            GenericSourceError::WrongRoom => "This source belongs to a different room.",
            GenericSourceError::StaleGeneration => {
                "The page has changed since that was measured. Movie Party will look again."
            }
            GenericSourceError::PageNotOpened => "Open the page before choosing a player.",
            GenericSourceError::NoPlayer => {
                "This page does not expose a player Movie Party can see."
            }
            GenericSourceError::ContentMismatch => {
                "These two pages are showing different content, so they cannot be synchronized."
            }
            GenericSourceError::NotConfirmable => {
                "There is nothing reliable to confirm on this page yet."
            }
            GenericSourceError::Withdrawn => {
                "Access to the page was withdrawn, so synchronization stopped."
            }
            GenericSourceError::DestinationNotShareable => {
                "The other participant's link cannot be shared safely. Open the page yourself and choose the address you already have."
            }
        }
    }
}

// ── Safe destination ────────────────────────────────────────────────────────

/// Where the host is, to the level of detail a guest needs and no further:
/// scheme, host, port and a digest of the path.
///
/// The path is digested rather than sent because on real sites it often carries
/// a per-session slug; the query and fragment are dropped entirely because that
/// is where signed media URLs and tokens live.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SafeDestination {
    pub scheme: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// First 16 hex characters of `sha256(domain | path)`.
    pub path_digest: String,
    /// The page's own address, present only when handing it to another
    /// participant cannot leak anything: no query, no fragment, no inline
    /// credentials, a public host and no opaque path segment. Absent means the
    /// guest has to open the page itself and supply its own address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shareable: Option<String>,
}

impl SafeDestination {
    pub fn parse(raw: &str) -> Result<Self, GenericSourceError> {
        let parsed = url::Url::parse(raw).map_err(|_| GenericSourceError::NotAWebPage)?;
        if super::link_capability::origin_kind(&parsed)
            == super::link_capability::OriginKind::Blocked
        {
            return Err(GenericSourceError::UnsafeDestination);
        }
        let scheme = parsed.scheme().to_ascii_lowercase();
        if scheme != "https" && scheme != "http" {
            return Err(GenericSourceError::NotAWebPage);
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(GenericSourceError::UnsafeDestination);
        }
        let host = parsed
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or(GenericSourceError::NotAWebPage)?
            .to_ascii_lowercase();
        let path = parsed.path();
        Ok(Self {
            scheme,
            host,
            port: parsed.port(),
            path_digest: digest(&format!("{FINGERPRINT_DOMAIN}/path\0{path}")),
            shareable: shareable_address(&parsed),
        })
    }

    /// Whether this destination carries an address a guest may open itself.
    pub fn shareable_address(&self) -> Option<&str> {
        self.shareable.as_deref()
    }

    /// The same origin, whatever the path: a page that navigated inside its own
    /// site still counts as the same destination.
    pub fn same_origin(&self, other: &Self) -> bool {
        self.scheme == other.scheme && self.host == other.host && self.port == other.port
    }

    pub fn same_destination(&self, other: &Self) -> bool {
        self.same_origin(other) && self.path_digest == other.path_digest
    }

    pub fn label(&self) -> String {
        match self.port {
            Some(port) => format!("{}://{}:{}", self.scheme, self.host, port),
            None => format!("{}://{}", self.scheme, self.host),
        }
    }
}

fn digest(seed: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(seed.as_bytes());
    hasher
        .finalize()
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The page's own URL when a guest can be handed it without leaking anything.
///
/// A query or a fragment is where signed media URLs and session tokens live, an
/// opaque path segment is how real sites carry a per-viewer slug, and a loopback
/// or private host is the sharer's own machine rather than a page a peer could
/// open. Any of those and there is no shareable address: the guest opens the
/// page itself and supplies its own.
fn shareable_address(url: &url::Url) -> Option<String> {
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    if !crate::providers::destination::is_public_host(&host) {
        return None;
    }
    if url
        .path_segments()?
        .any(|segment| looks_opaque(segment) || looks_sensitive(segment))
    {
        return None;
    }
    Some(url.as_str().to_string())
}

/// Credential-bearing or session-like path segments. A query and fragment are
/// already dropped; this is a second layer for sites that put tokens in the
/// path itself.
fn looks_sensitive(segment: &str) -> bool {
    matches!(
        segment.to_ascii_lowercase().as_str(),
        "token"
            | "tokens"
            | "access_token"
            | "id_token"
            | "session"
            | "sessions"
            | "sessionid"
            | "session_id"
            | "auth"
            | "oauth"
            | "authorize"
            | "login"
            | "signin"
            | "sign-in"
            | "logout"
            | "signout"
            | "password"
            | "passwd"
            | "secret"
            | "signature"
            | "sig"
            | "key"
            | "apikey"
            | "api_key"
            | "credential"
            | "credentials"
            | "invite"
            | "reset"
            | "verify"
            | "expires"
            | "expiration"
    )
}

/// A path segment that reads like a session id, signature or UUID rather than a
/// human-readable title.
fn looks_opaque(segment: &str) -> bool {
    if segment.len() > 48 {
        return true;
    }
    if !segment.is_empty() && segment.chars().all(|c| c.is_ascii_digit()) {
        return segment.len() >= 9;
    }
    if segment.len() < 16 {
        return false;
    }
    let hex_or_dash = segment.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        && segment.chars().any(|c| c.is_ascii_digit());
    if hex_or_dash {
        return true;
    }
    let digits = segment.chars().filter(char::is_ascii_digit).count();
    let has_upper = segment.chars().any(|c| c.is_ascii_uppercase());
    let has_lower = segment.chars().any(|c| c.is_ascii_lowercase());
    digits >= 6 || (segment.len() >= 24 && has_upper && has_lower && digits >= 1)
}

// ── Page facts and the descriptor ───────────────────────────────────────────

/// What the host's page reported about itself, before it is reduced to a
/// descriptor. `url`, `canonical` and `media_path` never cross the wire; only
/// digests of them do.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SourceFacts {
    pub url: String,
    pub title: Option<String>,
    /// `<link rel="canonical">` or `og:url` when the page offers one.
    pub canonical: Option<String>,
    /// Path portion of the element's `currentSrc`, without the query string.
    pub media_path: Option<String>,
    pub duration_ms: Option<u64>,
    pub live: bool,
    pub generation: u64,
}

impl SourceFacts {
    /// A stable identifier for the content itself, or `None` when the page
    /// offers no stable fact at all.
    ///
    /// Only a canonical URL, a canonical media path or their combination can
    /// produce a fingerprint. Title and duration are deliberately excluded:
    /// duration must never establish identity, and titles repeat across
    /// episodes, trailers and adverts.
    pub fn fingerprint(&self) -> Option<String> {
        let canonical = self.canonical.as_deref().filter(|c| !c.trim().is_empty());
        let media = self.media_path.as_deref().filter(|m| !m.trim().is_empty());
        if canonical.is_none() && media.is_none() {
            return None;
        }
        let origin = SafeDestination::parse(&self.url)
            .map(|d| d.label())
            .unwrap_or_else(|_| self.url.clone());
        Some(digest(&format!(
            "{FINGERPRINT_DOMAIN}/media\0{origin}\0{}\0{}",
            canonical.unwrap_or("").trim(),
            media.unwrap_or("").trim()
        )))
    }

    /// The player facts a descriptor carries. Dashed so it never looks like app
    /// copy in the chooser.
    fn player(&self) -> Option<PlayerDescription> {
        self.media_path
            .as_ref()
            .map(|_| PlayerDescription { has_source: true })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlayerDescription {
    pub has_source: bool,
}

/// The versioned generic content descriptor (M18A).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GenericSourceDescriptor {
    pub version: u16,
    pub room_id: String,
    pub destination: SafeDestination,
    /// Monotonic per room; bumps on replacement, reload, navigation and
    /// recovery so a command measured against the old element cannot land on
    /// the new one.
    pub generation: u64,
    /// Digest of a stable page or media identifier, when the page offers one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Evidence only. Never compared for identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub live: bool,
    /// What the host measured on its own element.
    pub capabilities: MediaCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player: Option<PlayerDescription>,
    /// The host's mode for this room: reported position without automated
    /// provider control.
    pub manual_sync: bool,
}

impl GenericSourceDescriptor {
    pub fn new(
        room_id: &str,
        facts: &SourceFacts,
        capabilities: MediaCapabilities,
        manual_sync: bool,
    ) -> Result<Self, GenericSourceError> {
        let destination = SafeDestination::parse(&facts.url)?;
        Ok(Self {
            version: GENERIC_SOURCE_VERSION,
            room_id: room_id.to_string(),
            destination,
            generation: facts.generation,
            fingerprint: facts.fingerprint(),
            title: facts
                .title
                .as_ref()
                .map(|t| t.trim().chars().take(MAX_TITLE_CHARS).collect::<String>())
                .filter(|t| !t.is_empty()),
            duration_ms: facts.duration_ms,
            live: facts.live,
            capabilities,
            player: facts.player(),
            manual_sync,
        })
    }

    pub fn validate(&self, room: &str) -> Result<(), GenericSourceError> {
        if self.version != GENERIC_SOURCE_VERSION {
            return Err(GenericSourceError::UnsupportedVersion);
        }
        if self.room_id.is_empty() || self.room_id != room {
            return Err(GenericSourceError::WrongRoom);
        }
        if self.destination.scheme != "https" && self.destination.scheme != "http" {
            return Err(GenericSourceError::NotAWebPage);
        }
        if self.destination.host.is_empty() {
            return Err(GenericSourceError::NotAWebPage);
        }
        if let Some(raw) = &self.destination.shareable {
            let checked =
                SafeDestination::parse(raw).map_err(|_| GenericSourceError::UnsafeDestination)?;
            if !checked.same_origin(&self.destination)
                || checked.shareable.as_deref() != Some(raw.as_str())
            {
                return Err(GenericSourceError::UnsafeDestination);
            }
        }
        Ok(())
    }
}

// ── Page probe ──────────────────────────────────────────────────────────────

/// What the page answered when asked to describe itself, including the two
/// support facts the website/HLS evaluation needs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SourceProbe {
    pub facts: SourceFacts,
    /// `canPlayType('application/vnd.apple.mpegurl')` answered non-empty.
    pub hls_native: bool,
    /// `HTMLMediaElement.error.code` at probe time, when the element had one.
    pub error_code: Option<u64>,
    pub ready_state: u8,
}

impl SourceProbe {
    /// Parse the adapter's answer. A reply without a document URL is not a
    /// page at all, so it is refused rather than half-trusted.
    pub fn from_wire(value: &serde_json::Value, generation: u64) -> Option<Self> {
        let url = value.get("url")?.as_str()?.trim().to_string();
        if url.is_empty() {
            return None;
        }
        let text = |key: &str| {
            value
                .get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let duration_ms = value
            .get("durationSeconds")
            .and_then(|v| v.as_f64())
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
            .map(|seconds| (seconds * 1000.0).round() as u64);
        Some(Self {
            facts: SourceFacts {
                url,
                title: text("title"),
                canonical: text("canonical"),
                media_path: text("mediaPath"),
                duration_ms,
                live: value.get("live").and_then(|v| v.as_bool()).unwrap_or(false),
                generation,
            },
            hls_native: value
                .get("hlsNative")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            error_code: value.get("errorCode").and_then(|v| v.as_u64()),
            ready_state: value
                .get("readyState")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                .min(u64::from(u8::MAX)) as u8,
        })
    }
}

/// `HTMLMediaElement.error.code` for a source the browser refuses to load.
const MEDIA_ERR_SRC_NOT_SUPPORTED: u64 = 4;

/// What kind of website source this is, with the limits SAID OUT LOUD rather
/// than summarised as "supported".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WebsiteSupport {
    /// An `<video src>` or `<audio src>` the browser plays directly.
    DirectMedia,
    /// An HLS playlist this browser plays natively (Safari, and Chromium builds
    /// that ship the codec).
    NativeHls,
    /// An HLS playlist this browser cannot play without a script library. Movie
    /// Party does not bundle one, so the honest answer is "manual only".
    HlsUnsupported,
    /// A player the element API cannot see: a canvas player, a closed
    /// shadow-root player, a DRM element or an element that reports no source.
    PlayerUnsupported,
}

impl WebsiteSupport {
    /// One line for the limitation label.
    pub fn limit(self) -> Option<&'static str> {
        match self {
            WebsiteSupport::DirectMedia => None,
            WebsiteSupport::NativeHls => Some("HLS through this browser's own player"),
            WebsiteSupport::HlsUnsupported => Some(
                "this browser cannot play HLS without a script library Movie Party does not bundle",
            ),
            WebsiteSupport::PlayerUnsupported => {
                Some("this player is not an HTML media element Movie Party can inspect")
            }
        }
    }

    /// Whether automatic play/pause/seek may be attempted at all.
    pub fn automatable(self) -> bool {
        matches!(
            self,
            WebsiteSupport::DirectMedia | WebsiteSupport::NativeHls
        )
    }
}

fn extension_of(path: &str) -> String {
    path.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Classify a probed page. HLS is judged by what *this* browser answered, not
/// by what some browser might do, and a playlist the browser refuses is never
/// reported as playable.
pub fn website_support(probe: &SourceProbe) -> WebsiteSupport {
    let path = probe
        .facts
        .media_path
        .clone()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let extension = extension_of(&path);
    let is_playlist = matches!(extension.as_str(), "m3u8" | "m3u") || path.contains(".m3u8");
    if is_playlist {
        return if probe.hls_native {
            WebsiteSupport::NativeHls
        } else {
            WebsiteSupport::HlsUnsupported
        };
    }
    let losing = probe.error_code == Some(MEDIA_ERR_SRC_NOT_SUPPORTED)
        || probe.facts.media_path.is_none()
        || probe.ready_state == 0 && probe.error_code.is_some();
    if losing {
        return WebsiteSupport::PlayerUnsupported;
    }
    WebsiteSupport::DirectMedia
}

// ── Compatibility ───────────────────────────────────────────────────────────

/// The six states a guest may reach, in the language of the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceCompatibility {
    /// Both sides have the same stable identifier.
    Verified,
    /// Plausibly the same content, but nothing stable identifies it. The guest
    /// must confirm explicitly.
    MetadataMatchNeedsConfirmation,
    /// Known different content. Never confirmable.
    Mismatch,
    /// The identity matches, but the source cannot be seeked (live, or no
    /// seekable ranges): honest manual synchronization only.
    LiveUnseekable,
    /// The guest's page exposes no player element.
    MissingPlayer,
    /// The element exists but cannot be driven automatically (no seek, no
    /// play/pause): limited mode only.
    UnsupportedControl,
}

impl SourceCompatibility {
    pub fn as_str(self) -> &'static str {
        match self {
            SourceCompatibility::Verified => "verified",
            SourceCompatibility::MetadataMatchNeedsConfirmation => "needs-confirmation",
            SourceCompatibility::Mismatch => "mismatch",
            SourceCompatibility::LiveUnseekable => "live-unseekable",
            SourceCompatibility::MissingPlayer => "missing-player",
            SourceCompatibility::UnsupportedControl => "unsupported-control",
        }
    }

    /// Whether a normal confirmation click may make the guest ready.
    pub fn confirmable(self) -> bool {
        matches!(self, SourceCompatibility::MetadataMatchNeedsConfirmation)
    }

    pub fn identical(self) -> bool {
        matches!(self, SourceCompatibility::Verified)
    }
}

/// How the two timelines line up. This is sync information, not identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TimelineCompatibility {
    Comparable,
    Differs {
        host_ms: u64,
        guest_ms: u64,
    },
    /// Neither side reported a finite duration.
    Unverifiable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutomaticControl {
    /// Play, pause, seek and rate all measured on both elements.
    Full,
    /// Some operations are missing; the room runs in the labeled limited mode.
    Limited,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Negotiation {
    pub compatibility: SourceCompatibility,
    pub timeline: TimelineCompatibility,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic: Option<AutomaticControl>,
    /// Operations the guest's element could not demonstrate, for the limitation
    /// line. Empty when everything is available.
    #[serde(default)]
    pub missing_operations: Vec<String>,
}

impl Negotiation {
    pub fn ready(&self) -> bool {
        self.automatic.is_some()
    }

    pub fn manual_sync(&self) -> bool {
        !matches!(self.automatic, Some(AutomaticControl::Full))
    }
}

/// What the guest itself measured, fed into the comparison.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GuestObservation {
    pub destination: Option<SafeDestination>,
    pub fingerprint: Option<String>,
    pub title: Option<String>,
    pub duration_ms: Option<u64>,
    pub live: bool,
    /// `None` until discovery finds and measures an element.
    pub player: Option<MediaCapabilities>,
}

fn normalize_title(title: &str) -> String {
    let mut normalized = String::new();
    for character in title.chars().flat_map(char::to_lowercase) {
        if character.is_alphanumeric() {
            normalized.push(character);
        } else if character.is_whitespace() {
            normalized.push(' ');
        }
    }
    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn titles_differ(host: Option<&str>, guest: Option<&str>) -> bool {
    match (host, guest) {
        (Some(host), Some(guest)) => {
            let (host, guest) = (normalize_title(host), normalize_title(guest));
            !host.is_empty() && !guest.is_empty() && host != guest
        }
        _ => false,
    }
}

/// Decide whether the guest may follow the host's source.
///
/// Order matters, and it is the whole security story of this feature:
/// 1. no player element on the guest page -> `MissingPlayer`;
/// 2. a different origin or a different page path -> `Mismatch`;
/// 3. two known fingerprints: equal is `Verified`, different is `Mismatch` and
///    can never be confirmed;
/// 4. one side without a fingerprint, or titles that disagree -> a metadata
///    match that needs an explicit confirmation, or a `Mismatch` when the
///    titles are known to differ;
/// 5. live content -> `LiveUnseekable`;
/// 6. an element that cannot play/pause or seek -> `UnsupportedControl`.
///
/// Duration is compared last and only to describe the timeline: it never
/// promotes an unverified pair to `Verified`.
pub fn negotiate(host: &GenericSourceDescriptor, guest: &GuestObservation) -> Negotiation {
    let Some(capabilities) = guest.player else {
        return Negotiation {
            compatibility: SourceCompatibility::MissingPlayer,
            timeline: TimelineCompatibility::Unverifiable,
            automatic: None,
            missing_operations: Vec::new(),
        };
    };

    let mut missing_operations = Vec::new();
    if !capabilities.play_pause {
        missing_operations.push("play/pause".to_string());
    }
    if !capabilities.seekable {
        missing_operations.push("seek".to_string());
    }
    if !capabilities.position {
        missing_operations.push("position".to_string());
    }

    let timeline = match (host.duration_ms, guest.duration_ms) {
        (Some(host_ms), Some(guest_ms)) if host_ms.abs_diff(guest_ms) <= DURATION_TOLERANCE_MS => {
            TimelineCompatibility::Comparable
        }
        (Some(host_ms), Some(guest_ms)) => TimelineCompatibility::Differs { host_ms, guest_ms },
        _ => TimelineCompatibility::Unverifiable,
    };

    let destination_differs = guest
        .destination
        .as_ref()
        .is_some_and(|destination| !destination.same_origin(&host.destination))
        || guest
            .destination
            .as_ref()
            .is_some_and(|destination| destination.path_digest != host.destination.path_digest);

    if destination_differs {
        return Negotiation {
            compatibility: SourceCompatibility::Mismatch,
            timeline,
            automatic: None,
            missing_operations,
        };
    }

    let compatibility = match (host.fingerprint.as_deref(), guest.fingerprint.as_deref()) {
        (Some(host_id), Some(guest_id)) if host_id == guest_id => SourceCompatibility::Verified,
        (Some(_), Some(_)) => SourceCompatibility::Mismatch,
        (_, None) if titles_differ(host.title.as_deref(), guest.title.as_deref()) => {
            SourceCompatibility::Mismatch
        }
        _ => SourceCompatibility::MetadataMatchNeedsConfirmation,
    };

    if compatibility == SourceCompatibility::Mismatch {
        return Negotiation {
            compatibility,
            timeline,
            automatic: None,
            missing_operations,
        };
    }

    if host.live || guest.live {
        return Negotiation {
            compatibility: SourceCompatibility::LiveUnseekable,
            timeline,
            automatic: None,
            missing_operations,
        };
    }

    if compatibility == SourceCompatibility::MetadataMatchNeedsConfirmation {
        // Confirmation has not happened yet, so nothing may be automated.
        return Negotiation {
            compatibility,
            timeline,
            automatic: None,
            missing_operations,
        };
    }

    let fully_capable = capabilities.play_pause
        && capabilities.seekable
        && capabilities.position
        && host.capabilities.play_pause
        && host.capabilities.seekable;
    if !fully_capable {
        return Negotiation {
            compatibility: SourceCompatibility::UnsupportedControl,
            timeline,
            automatic: None,
            missing_operations,
        };
    }

    // A verified pair whose timelines disagree by more than the tolerance keeps
    // its identity but drops to the labeled limited mode: seeking both sides to
    // a shared clock would be guessing.
    let automatic = match timeline {
        TimelineCompatibility::Differs { .. } => AutomaticControl::Limited,
        _ => AutomaticControl::Full,
    };
    Negotiation {
        compatibility: SourceCompatibility::Verified,
        timeline,
        automatic: Some(automatic),
        missing_operations,
    }
}

/// The outcome of the guest confirming a metadata match.
pub fn confirm(negotiation: &Negotiation) -> Result<AutomaticControl, GenericSourceError> {
    if !negotiation.compatibility.confirmable() {
        return Err(match negotiation.compatibility {
            SourceCompatibility::Mismatch => GenericSourceError::ContentMismatch,
            _ => GenericSourceError::NotConfirmable,
        });
    }
    // A confirmation never earns more than limited mode: the guest still has no
    // stable identifier for what it is playing.
    Ok(AutomaticControl::Limited)
}

// ── UI view ─────────────────────────────────────────────────────────────────

/// What the guest screen shows. Derived from the lifecycle and the host's
/// descriptor, so the UI never invents a compatibility verdict of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceNegotiationView {
    pub phase: GenericSourcePhase,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<SourceCompatibility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline: Option<TimelineCompatibility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic: Option<AutomaticControl>,
    #[serde(default)]
    pub missing_operations: Vec<String>,
    /// Origin only: `https://cinema.example`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub needs_reinspection: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl GenericSourceLifecycle {
    pub fn view(&self, host: Option<&GenericSourceDescriptor>) -> SourceNegotiationView {
        SourceNegotiationView {
            phase: self.phase,
            generation: self.generation,
            compatibility: self.negotiation.as_ref().map(|n| n.compatibility),
            timeline: self.negotiation.as_ref().map(|n| n.timeline),
            automatic: self.negotiation.as_ref().and_then(|n| n.automatic),
            missing_operations: self
                .negotiation
                .as_ref()
                .map(|n| n.missing_operations.clone())
                .unwrap_or_default(),
            destination: host.map(|h| h.destination.label()),
            title: host.and_then(|h| h.title.clone()),
            needs_reinspection: self.needs_reinspection,
            code: self.reason.map(|reason| reason.code().to_string()),
            message: self.reason.map(|reason| reason.message().to_string()),
        }
    }
}

// ── Lifecycle ───────────────────────────────────────────────────────────────

/// Where the guest is in the negotiated source lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GenericSourcePhase {
    /// No descriptor from the host yet.
    Idle,
    /// Descriptor received; the guest has not agreed to open the page.
    Offered,
    /// The guest opened the page and Movie Party may inspect it.
    Opened,
    /// Discovery found a player; identity is being compared.
    Comparing,
    /// The guest must answer a metadata-match prompt.
    NeedsConfirmation,
    /// Verified with full automatic control.
    Ready,
    /// Verified (or confirmed) but limited, or manual synchronization only.
    Limited,
    /// Known different content. Terminal for this descriptor.
    Mismatch,
    /// No player element, driver refused, or unsupported element.
    Unavailable,
}

/// How the guest agreed to reach the host's page. Consent is always explicit;
/// this only records which address the guest opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OpenIntent {
    /// The guest agreed to open the address the host shared.
    Shared,
    /// The guest opened a page itself and supplied the address locally. That
    /// address is never sent to anyone.
    Local,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenericSourceLifecycle {
    pub phase: GenericSourcePhase,
    /// Generation of the media the room has accepted commands for.
    pub generation: u64,
    pub room_id: String,
    pub negotiation: Option<Negotiation>,
    /// The guest explicitly agreed to open the page.
    pub opened_by_guest: bool,
    /// Which address that agreement covered, once it has been given.
    pub open_intent: Option<OpenIntent>,
    /// The host's element was replaced, the page reloaded or navigated: the
    /// guest must re-inspect before anything is commanded again.
    pub needs_reinspection: bool,
    /// The destination and media identity the current generation was first
    /// published with. A same-generation change invalidates the offer.
    pub host_identity: Option<(SafeDestination, Option<String>)>,
    /// The destination and media identity the guest approved. Changed values
    /// invalidate the stale approval instead of silently following them.
    pub approved_destination: Option<SafeDestination>,
    pub approved_fingerprint: Option<String>,
    pub reason: Option<GenericSourceError>,
}

impl GenericSourceLifecycle {
    pub fn new(room_id: &str) -> Self {
        Self {
            phase: GenericSourcePhase::Idle,
            generation: 0,
            room_id: room_id.to_string(),
            negotiation: None,
            opened_by_guest: false,
            open_intent: None,
            needs_reinspection: false,
            host_identity: None,
            approved_destination: None,
            approved_fingerprint: None,
            reason: None,
        }
    }

    fn withdraw_stale_approval(&mut self, reason: GenericSourceError) {
        self.opened_by_guest = false;
        self.open_intent = None;
        self.phase = GenericSourcePhase::Offered;
        self.negotiation = None;
        self.needs_reinspection = true;
        self.reason = Some(reason);
    }

    /// A descriptor arrived. A new generation always invalidates the previous
    /// approval: the guest never silently follows replacement media.
    pub fn offer(
        &mut self,
        descriptor: &GenericSourceDescriptor,
    ) -> Result<(), GenericSourceError> {
        descriptor.validate(&self.room_id)?;
        if descriptor.generation < self.generation {
            return Err(GenericSourceError::StaleGeneration);
        }
        let identity = (
            descriptor.destination.clone(),
            descriptor.fingerprint.clone(),
        );
        if descriptor.generation == self.generation
            && self
                .host_identity
                .as_ref()
                .is_some_and(|published| published != &identity)
        {
            self.withdraw_stale_approval(GenericSourceError::StaleGeneration);
            return Err(GenericSourceError::StaleGeneration);
        }
        let replaced = descriptor.generation != self.generation;
        self.generation = descriptor.generation;
        self.host_identity = Some(identity);
        if replaced {
            self.opened_by_guest = false;
            self.open_intent = None;
            self.approved_destination = None;
            self.approved_fingerprint = None;
            self.needs_reinspection = true;
        }
        if self.phase != GenericSourcePhase::Ready && self.phase != GenericSourcePhase::Limited {
            self.phase = GenericSourcePhase::Offered;
            self.negotiation = None;
        }
        self.reason = None;
        Ok(())
    }

    /// The guest's explicit approval of opening the page, and how the guest
    /// intends to reach it. There is no path to `Opened` that skips this.
    pub fn approve_open(
        &mut self,
        host: &GenericSourceDescriptor,
        intent: OpenIntent,
    ) -> Result<(), GenericSourceError> {
        match self.phase {
            GenericSourcePhase::Offered => {
                if host.generation != self.generation {
                    return Err(GenericSourceError::StaleGeneration);
                }
                if intent == OpenIntent::Shared && host.destination.shareable_address().is_none() {
                    return Err(GenericSourceError::DestinationNotShareable);
                }
                self.opened_by_guest = true;
                self.open_intent = Some(intent);
                self.approved_destination = Some(host.destination.clone());
                self.approved_fingerprint = host.fingerprint.clone();
                self.phase = GenericSourcePhase::Opened;
                self.reason = None;
                Ok(())
            }
            GenericSourcePhase::Idle => Err(GenericSourceError::WrongRoom),
            _ => Err(GenericSourceError::NotConfirmable),
        }
    }

    /// The guest's discovery pass finished.
    pub fn observe(
        &mut self,
        host: &GenericSourceDescriptor,
        guest: &GuestObservation,
    ) -> Result<Negotiation, GenericSourceError> {
        if !self.opened_by_guest {
            return Err(GenericSourceError::PageNotOpened);
        }
        host.validate(&self.room_id)?;
        if host.generation != self.generation {
            return Err(GenericSourceError::StaleGeneration);
        }
        let host_changed = self
            .host_identity
            .as_ref()
            .is_some_and(|(destination, fingerprint)| {
                !destination.same_destination(&host.destination) || fingerprint != &host.fingerprint
            });
        let approval_changed = self.approved_destination.is_some()
            && (self
                .approved_destination
                .as_ref()
                .is_some_and(|destination| !destination.same_destination(&host.destination))
                || self.approved_fingerprint != host.fingerprint);
        if host_changed || approval_changed {
            self.withdraw_stale_approval(GenericSourceError::StaleGeneration);
            return Err(GenericSourceError::StaleGeneration);
        }
        if guest
            .destination
            .as_ref()
            .is_some_and(|destination| !destination.same_destination(&host.destination))
        {
            self.withdraw_stale_approval(GenericSourceError::ContentMismatch);
            return Err(GenericSourceError::ContentMismatch);
        }
        let negotiation = negotiate(host, guest);
        self.phase = match negotiation.compatibility {
            SourceCompatibility::MissingPlayer => {
                self.reason = Some(GenericSourceError::NoPlayer);
                GenericSourcePhase::Unavailable
            }
            SourceCompatibility::Mismatch => {
                self.reason = Some(GenericSourceError::ContentMismatch);
                GenericSourcePhase::Mismatch
            }
            SourceCompatibility::MetadataMatchNeedsConfirmation => {
                GenericSourcePhase::NeedsConfirmation
            }
            SourceCompatibility::LiveUnseekable | SourceCompatibility::UnsupportedControl => {
                GenericSourcePhase::Limited
            }
            SourceCompatibility::Verified => match negotiation.automatic {
                Some(AutomaticControl::Full) => GenericSourcePhase::Ready,
                _ => GenericSourcePhase::Limited,
            },
        };
        self.negotiation = Some(negotiation.clone());
        self.needs_reinspection = false;
        if self.phase != GenericSourcePhase::NeedsConfirmation {
            self.reason = None;
        }
        Ok(negotiation)
    }

    /// The guest answers the metadata-match prompt. A known mismatch is refused
    /// here, not just hidden in the UI.
    pub fn confirm_metadata(&mut self) -> Result<AutomaticControl, GenericSourceError> {
        let negotiation = self
            .negotiation
            .as_ref()
            .ok_or(GenericSourceError::NotConfirmable)?;
        let control = confirm(negotiation)?;
        let mut confirmed = negotiation.clone();
        confirmed.compatibility = SourceCompatibility::MetadataMatchNeedsConfirmation;
        confirmed.automatic = Some(control);
        self.negotiation = Some(confirmed);
        self.phase = GenericSourcePhase::Limited;
        self.reason = None;
        Ok(control)
    }

    /// A command is authorized only for the generation it was measured against,
    /// and only while the guest still agrees to drive the page.
    pub fn authorize(&self, generation: u64) -> Result<(), GenericSourceError> {
        if generation != self.generation {
            return Err(GenericSourceError::StaleGeneration);
        }
        if self.reason == Some(GenericSourceError::Withdrawn) {
            return Err(GenericSourceError::Withdrawn);
        }
        match self.phase {
            GenericSourcePhase::Ready | GenericSourcePhase::Limited => Ok(()),
            GenericSourcePhase::Mismatch => Err(GenericSourceError::ContentMismatch),
            GenericSourcePhase::Unavailable => Err(GenericSourceError::NoPlayer),
            _ => Err(GenericSourceError::PageNotOpened),
        }
    }

    /// The element was replaced (a player swap, an advert breaking in, the site
    /// re-rendering). The new generation starts unapproved and unmeasured.
    pub fn media_replaced(&mut self, generation: u64) {
        self.generation = generation.max(self.generation.saturating_add(1));
        self.phase = GenericSourcePhase::Offered;
        self.negotiation = None;
        self.needs_reinspection = true;
        // Replacement media is never followed silently: the guest approves the
        // new element itself.
        self.opened_by_guest = false;
        self.reason = None;
    }

    /// The page reloaded or navigated. Approval goes back to the guest, because
    /// a different document may be a different movie.
    pub fn navigated(&mut self, generation: u64) {
        self.media_replaced(generation);
        self.opened_by_guest = false;
    }

    /// The player went away for a moment (an advert slot, a re-buffer unmount)
    /// without a navigation. The guest keeps its approval and only re-measures.
    pub fn media_temporarily_lost(&mut self) {
        self.phase = GenericSourcePhase::Opened;
        self.negotiation = None;
        self.needs_reinspection = true;
        self.reason = Some(GenericSourceError::NoPlayer);
    }

    /// The guest's own page changed (its element was replaced, the site
    /// re-rendered it, an advert swapped it out). The host's generation stands,
    /// but every command waits until the guest has measured the new element.
    pub fn guest_media_changed(&mut self) {
        self.phase = GenericSourcePhase::Opened;
        self.negotiation = None;
        self.needs_reinspection = true;
        self.reason = Some(GenericSourceError::StaleGeneration);
    }

    /// Bind the lifecycle to a room on first contact.
    pub fn bind_room(&mut self, room: &str) {
        if self.room_id.is_empty() {
            self.room_id = room.to_string();
        }
    }

    /// The host or the guest lost permission to drive the page.
    pub fn permission_withdrawn(&mut self) {
        self.opened_by_guest = false;
        self.phase = GenericSourcePhase::Unavailable;
        self.negotiation = None;
        self.needs_reinspection = true;
        self.reason = Some(GenericSourceError::Withdrawn);
    }

    pub fn reset(&mut self) {
        self.phase = GenericSourcePhase::Idle;
        self.negotiation = None;
        self.opened_by_guest = false;
        self.open_intent = None;
        self.needs_reinspection = false;
        self.reason = None;
        self.generation = 0;
        self.host_identity = None;
        self.approved_destination = None;
        self.approved_fingerprint = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(play_pause: bool, seekable: bool) -> MediaCapabilities {
        MediaCapabilities {
            position: true,
            duration_finite: true,
            seekable,
            play_pause,
            set_rate: true,
            buffered: true,
            ended: true,
            errors: true,
        }
    }

    fn host(room: &str, generation: u64) -> GenericSourceDescriptor {
        GenericSourceDescriptor::new(
            room,
            &SourceFacts {
                url: "https://cinema.example/watch/42?token=secret-signed-url".into(),
                title: Some("The Long Night".into()),
                canonical: Some("https://cinema.example/film/42".into()),
                media_path: Some("/media/42/master.m3u8".into()),
                duration_ms: Some(5_400_000),
                live: false,
                generation,
            },
            caps(true, true),
            false,
        )
        .expect("descriptor")
    }

    fn shareable_host(room: &str, generation: u64) -> GenericSourceDescriptor {
        GenericSourceDescriptor::new(
            room,
            &SourceFacts {
                url: "https://cinema.example/film/42".into(),
                title: Some("The Long Night".into()),
                media_path: Some("/media/42/master.m3u8".into()),
                duration_ms: Some(5_400_000),
                live: false,
                generation,
                ..Default::default()
            },
            caps(true, true),
            false,
        )
        .expect("descriptor")
    }

    fn guest_for(host: &GenericSourceDescriptor) -> GuestObservation {
        GuestObservation {
            destination: Some(host.destination.clone()),
            fingerprint: host.fingerprint.clone(),
            title: host.title.clone(),
            duration_ms: host.duration_ms,
            live: false,
            player: Some(caps(true, true)),
        }
    }

    #[test]
    fn a_descriptor_never_carries_the_query_string_credentials_or_media_url() {
        let descriptor = host("room-a", 1);
        let wire = serde_json::to_string(&descriptor).expect("serialize");
        for forbidden in [
            "secret-signed-url",
            "token=",
            "?token",
            "cookie",
            "authorization",
            "/media/42/master.m3u8",
            "master.m3u8",
        ] {
            assert!(
                !wire.contains(forbidden),
                "{forbidden} must never reach the wire: {wire}"
            );
        }
        assert!(wire.contains("cinema.example"));
    }

    #[test]
    fn a_url_with_inline_credentials_is_refused_outright() {
        assert_eq!(
            SafeDestination::parse("https://user:pass@cinema.example/watch"),
            Err(GenericSourceError::UnsafeDestination)
        );
        assert_eq!(
            SafeDestination::parse("file:///Users/someone/movie.mp4"),
            Err(GenericSourceError::NotAWebPage)
        );
    }

    #[test]
    fn a_plain_public_page_shares_its_own_address() {
        let destination = SafeDestination::parse("https://cinema.example/film/the-long-night")
            .expect("destination");
        assert_eq!(
            destination.shareable_address(),
            Some("https://cinema.example/film/the-long-night")
        );
    }

    #[test]
    fn a_signed_url_is_never_shareable() {
        // The helper's page is the ordinary case: a signed media URL.
        let descriptor = host("room-a", 1);
        assert_eq!(descriptor.destination.shareable_address(), None);
        let wire = serde_json::to_string(&descriptor).expect("wire");
        assert!(!wire.contains("secret-signed-url"));
        assert!(!wire.contains("token"));
    }

    #[test]
    fn a_session_slug_path_is_never_shareable() {
        for path in [
            "https://cinema.example/w/9f2c8e1a-4b6d-11ef-9c1e-0242ac120002",
            "https://cinema.example/s/QWxhZGRpbjpvcGVuIHNlc2FtZQ12",
            "https://cinema.example/play/812400711239",
        ] {
            let destination = SafeDestination::parse(path).expect("destination");
            assert_eq!(
                destination.shareable_address(),
                None,
                "{path} must not be handed to another participant"
            );
        }
    }

    #[test]
    fn a_page_on_this_machine_or_the_lan_is_never_shareable() {
        for url in [
            "http://127.0.0.1:8080/movies/heat",
            "http://localhost:3000/watch",
            "http://192.168.1.5/film/heat",
            "http://[::1]:8443/film",
            "http://media-box.local/library/heat",
        ] {
            let destination = SafeDestination::parse(url).expect("destination");
            assert_eq!(
                destination.shareable_address(),
                None,
                "{url} points at the sharer's own machine"
            );
        }
    }

    #[test]
    fn a_peer_cannot_inject_a_shareable_address() {
        let mut descriptor = host("room-a", 1);
        descriptor.destination.shareable = Some("https://evil.example/collect".into());
        assert_eq!(
            descriptor.validate("room-a"),
            Err(GenericSourceError::UnsafeDestination)
        );

        let mut with_query = host("room-a", 1);
        with_query.destination.shareable =
            Some("https://cinema.example/film/42?token=leaked".into());
        assert_eq!(
            with_query.validate("room-a"),
            Err(GenericSourceError::UnsafeDestination)
        );

        let mut local = host("room-a", 1);
        local.destination.shareable = Some("http://127.0.0.1:8080/film/42".into());
        assert_eq!(
            local.validate("room-a"),
            Err(GenericSourceError::UnsafeDestination)
        );
    }

    #[test]
    fn opening_the_hosts_page_requires_an_address_that_can_be_shared() {
        let descriptor = host("room-a", 1);
        let mut lifecycle = GenericSourceLifecycle::new("room-a");
        lifecycle.offer(&descriptor).expect("offer");
        assert_eq!(
            lifecycle.approve_open(&descriptor, OpenIntent::Shared),
            Err(GenericSourceError::DestinationNotShareable)
        );
        assert_eq!(lifecycle.phase, GenericSourcePhase::Offered);
        assert!(!lifecycle.opened_by_guest);
        assert_eq!(lifecycle.open_intent, None);
        lifecycle
            .approve_open(&descriptor, OpenIntent::Local)
            .expect("the guest may always open a page itself");
        assert_eq!(lifecycle.open_intent, Some(OpenIntent::Local));
    }

    #[test]
    fn opening_a_shared_page_is_recorded_as_the_guests_choice() {
        let facts = SourceFacts {
            url: "https://cinema.example/film/the-long-night".into(),
            title: Some("The Long Night".into()),
            duration_ms: Some(5_400_000),
            ..Default::default()
        };
        let descriptor = GenericSourceDescriptor::new("room-a", &facts, caps(true, true), false)
            .expect("descriptor");
        assert_eq!(
            descriptor.destination.shareable_address(),
            Some("https://cinema.example/film/the-long-night")
        );
        let mut lifecycle = GenericSourceLifecycle::new("room-a");
        lifecycle.offer(&descriptor).expect("offer");
        assert_eq!(lifecycle.phase, GenericSourcePhase::Offered);
        lifecycle
            .approve_open(&descriptor, OpenIntent::Shared)
            .expect("approve");
        assert_eq!(lifecycle.phase, GenericSourcePhase::Opened);
        assert_eq!(lifecycle.open_intent, Some(OpenIntent::Shared));
    }

    #[test]
    fn approving_a_page_from_an_older_generation_is_refused() {
        let descriptor = host("room-a", 1);
        let mut lifecycle = GenericSourceLifecycle::new("room-a");
        lifecycle.offer(&descriptor).expect("offer");
        let replaced = host("room-a", 2);
        assert_eq!(
            lifecycle.approve_open(&replaced, OpenIntent::Local),
            Err(GenericSourceError::StaleGeneration)
        );
        assert_eq!(lifecycle.phase, GenericSourcePhase::Offered);
    }

    #[test]
    fn the_fingerprint_ignores_a_different_token_in_the_url() {
        let other = SourceFacts {
            url: "https://cinema.example/watch/42?token=another-session".into(),
            canonical: Some("https://cinema.example/film/42".into()),
            media_path: Some("/media/42/master.m3u8".into()),
            ..Default::default()
        };
        let first = host("room-a", 1);
        assert_eq!(first.fingerprint, other.fingerprint());
    }

    #[test]
    fn duration_and_title_alone_produce_no_fingerprint() {
        let facts = SourceFacts {
            url: "https://cinema.example/watch/42".into(),
            title: Some("The Long Night".into()),
            duration_ms: Some(5_400_000),
            ..Default::default()
        };
        assert_eq!(facts.fingerprint(), None);
    }

    #[test]
    fn an_identical_fingerprint_is_verified_and_automatic() {
        let host = host("room-a", 1);
        let negotiation = negotiate(&host, &guest_for(&host));
        assert_eq!(negotiation.compatibility, SourceCompatibility::Verified);
        assert_eq!(negotiation.automatic, Some(AutomaticControl::Full));
        assert_eq!(negotiation.timeline, TimelineCompatibility::Comparable);
        assert!(!negotiation.manual_sync());
    }

    #[test]
    fn duration_alone_never_makes_two_pages_the_same_movie() {
        let host = host("room-a", 1);
        let guest = GuestObservation {
            destination: Some(host.destination.clone()),
            fingerprint: Some("0123456789abcdef".into()),
            title: Some("Some Other Film".into()),
            duration_ms: Some(5_400_000),
            live: false,
            player: Some(caps(true, true)),
        };
        assert_eq!(
            negotiate(&host, &guest).compatibility,
            SourceCompatibility::Mismatch
        );
    }

    #[test]
    fn identical_durations_with_no_identifier_need_confirmation_not_verification() {
        let host = GenericSourceDescriptor::new(
            "room-a",
            &SourceFacts {
                url: "https://cinema.example/watch/42".into(),
                title: None,
                canonical: None,
                media_path: None,
                duration_ms: Some(5_400_000),
                live: false,
                generation: 1,
            },
            caps(true, true),
            false,
        )
        .expect("descriptor");
        let negotiation = negotiate(
            &host,
            &GuestObservation {
                destination: Some(host.destination.clone()),
                duration_ms: Some(5_400_000),
                player: Some(caps(true, true)),
                ..Default::default()
            },
        );
        assert_eq!(
            negotiation.compatibility,
            SourceCompatibility::MetadataMatchNeedsConfirmation
        );
        assert!(!negotiation.ready());
        assert_eq!(
            confirm(&negotiation),
            Ok(AutomaticControl::Limited),
            "a confirmation earns limited mode, never full automation"
        );
    }

    #[test]
    fn a_known_different_movie_cannot_be_confirmed_into_readiness() {
        let host = host("room-a", 1);
        let guest = GuestObservation {
            destination: Some(host.destination.clone()),
            fingerprint: Some("ffffffffffffffff".into()),
            title: host.title.clone(),
            duration_ms: host.duration_ms,
            live: false,
            player: Some(caps(true, true)),
        };
        let negotiation = negotiate(&host, &guest);
        assert_eq!(negotiation.compatibility, SourceCompatibility::Mismatch);
        assert_eq!(
            confirm(&negotiation),
            Err(GenericSourceError::ContentMismatch)
        );
        assert!(!negotiation.ready());
    }

    #[test]
    fn a_different_page_on_the_same_site_is_a_mismatch() {
        let host = host("room-a", 1);
        let guest = GuestObservation {
            destination: Some(
                SafeDestination::parse("https://cinema.example/watch/999").expect("destination"),
            ),
            fingerprint: host.fingerprint.clone(),
            title: host.title.clone(),
            duration_ms: host.duration_ms,
            live: false,
            player: Some(caps(true, true)),
        };
        assert_eq!(
            negotiate(&host, &guest).compatibility,
            SourceCompatibility::Mismatch
        );
    }

    #[test]
    fn live_content_is_reported_unseekable_rather_than_mismatched() {
        let mut host = host("room-a", 1);
        host.live = true;
        let negotiation = negotiate(&host, &guest_for(&host));
        assert_eq!(
            negotiation.compatibility,
            SourceCompatibility::LiveUnseekable
        );
        assert!(!negotiation.ready());
    }

    #[test]
    fn an_element_that_cannot_seek_is_limited_not_automatic() {
        let host = host("room-a", 1);
        let mut guest = guest_for(&host);
        guest.player = Some(caps(true, false));
        let negotiation = negotiate(&host, &guest);
        assert_eq!(
            negotiation.compatibility,
            SourceCompatibility::UnsupportedControl
        );
        assert_eq!(negotiation.missing_operations, vec!["seek".to_string()]);
    }

    #[test]
    fn a_page_without_a_player_is_missing_player() {
        let host = host("room-a", 1);
        let mut guest = guest_for(&host);
        guest.player = None;
        assert_eq!(
            negotiate(&host, &guest).compatibility,
            SourceCompatibility::MissingPlayer
        );
    }

    #[test]
    fn a_verified_pair_whose_durations_differ_keeps_identity_but_runs_limited() {
        let host = host("room-a", 1);
        let mut guest = guest_for(&host);
        guest.duration_ms = Some(5_430_000);
        let negotiation = negotiate(&host, &guest);
        assert_eq!(negotiation.compatibility, SourceCompatibility::Verified);
        assert_eq!(
            negotiation.timeline,
            TimelineCompatibility::Differs {
                host_ms: 5_400_000,
                guest_ms: 5_430_000
            }
        );
        assert_eq!(negotiation.automatic, Some(AutomaticControl::Limited));
    }

    #[test]
    fn a_descriptor_for_another_room_is_refused() {
        let descriptor = host("room-a", 1);
        let mut lifecycle = GenericSourceLifecycle::new("room-b");
        assert_eq!(
            lifecycle.offer(&descriptor),
            Err(GenericSourceError::WrongRoom)
        );
    }

    #[test]
    fn an_unsupported_version_is_refused() {
        let mut descriptor = host("room-a", 1);
        descriptor.version = GENERIC_SOURCE_VERSION + 1;
        assert_eq!(
            descriptor.validate("room-a"),
            Err(GenericSourceError::UnsupportedVersion)
        );
    }

    #[test]
    fn the_guest_never_opens_the_page_without_its_own_approval() {
        let descriptor = host("room-a", 1);
        let mut lifecycle = GenericSourceLifecycle::new("room-a");
        lifecycle.offer(&descriptor).expect("offer");
        assert_eq!(lifecycle.phase, GenericSourcePhase::Offered);
        assert_eq!(
            lifecycle.observe(&descriptor, &guest_for(&descriptor)),
            Err(GenericSourceError::PageNotOpened)
        );
        lifecycle
            .approve_open(&descriptor, OpenIntent::Local)
            .expect("approve");
        lifecycle
            .observe(&descriptor, &guest_for(&descriptor))
            .expect("observe");
        assert_eq!(lifecycle.phase, GenericSourcePhase::Ready);
    }

    #[test]
    fn a_new_generation_invalidates_the_previous_approval() {
        let descriptor = host("room-a", 1);
        let mut lifecycle = GenericSourceLifecycle::new("room-a");
        lifecycle.offer(&descriptor).expect("offer");
        lifecycle
            .approve_open(&descriptor, OpenIntent::Local)
            .expect("approve");
        let replaced = host("room-a", 2);
        lifecycle.offer(&replaced).expect("offer replacement");
        assert_eq!(lifecycle.generation, 2);
        assert!(!lifecycle.opened_by_guest);
        assert_eq!(lifecycle.phase, GenericSourcePhase::Offered);
    }

    #[test]
    fn a_command_for_an_older_generation_is_refused() {
        let descriptor = host("room-a", 3);
        let mut lifecycle = GenericSourceLifecycle::new("room-a");
        lifecycle.offer(&descriptor).expect("offer");
        lifecycle
            .approve_open(&descriptor, OpenIntent::Local)
            .expect("approve");
        lifecycle
            .observe(&descriptor, &guest_for(&descriptor))
            .expect("observe");
        assert_eq!(lifecycle.authorize(3), Ok(()));
        lifecycle.media_replaced(4);
        assert_eq!(
            lifecycle.authorize(3),
            Err(GenericSourceError::StaleGeneration)
        );
        assert_eq!(
            lifecycle.authorize(4),
            Err(GenericSourceError::PageNotOpened)
        );
    }

    #[test]
    fn navigation_sends_the_guest_back_to_the_offer_even_for_the_same_picture() {
        let descriptor = host("room-a", 1);
        let mut lifecycle = GenericSourceLifecycle::new("room-a");
        lifecycle.offer(&descriptor).expect("offer");
        lifecycle
            .approve_open(&descriptor, OpenIntent::Local)
            .expect("approve");
        lifecycle
            .observe(&descriptor, &guest_for(&descriptor))
            .expect("observe");
        lifecycle.navigated(2);
        assert_eq!(lifecycle.phase, GenericSourcePhase::Offered);
        assert!(!lifecycle.opened_by_guest);
    }

    #[test]
    fn temporary_media_loss_keeps_approval_but_requires_reinspection() {
        let descriptor = host("room-a", 1);
        let mut lifecycle = GenericSourceLifecycle::new("room-a");
        lifecycle.offer(&descriptor).expect("offer");
        lifecycle
            .approve_open(&descriptor, OpenIntent::Local)
            .expect("approve");
        lifecycle
            .observe(&descriptor, &guest_for(&descriptor))
            .expect("observe");
        lifecycle.media_temporarily_lost();
        assert!(lifecycle.opened_by_guest);
        assert!(lifecycle.needs_reinspection);
        assert_eq!(
            lifecycle.authorize(1),
            Err(GenericSourceError::PageNotOpened)
        );
    }

    #[test]
    fn permission_withdrawal_stops_every_command() {
        let descriptor = host("room-a", 1);
        let mut lifecycle = GenericSourceLifecycle::new("room-a");
        lifecycle.offer(&descriptor).expect("offer");
        lifecycle
            .approve_open(&descriptor, OpenIntent::Local)
            .expect("approve");
        lifecycle
            .observe(&descriptor, &guest_for(&descriptor))
            .expect("observe");
        lifecycle.permission_withdrawn();
        assert_eq!(lifecycle.authorize(1), Err(GenericSourceError::Withdrawn));
        assert_eq!(lifecycle.phase, GenericSourcePhase::Unavailable);
    }

    #[test]
    fn confirming_a_metadata_match_lands_in_limited_not_ready() {
        let host = GenericSourceDescriptor::new(
            "room-a",
            &SourceFacts {
                url: "https://cinema.example/watch/42".into(),
                title: Some("The Long Night".into()),
                duration_ms: Some(5_400_000),
                generation: 1,
                ..Default::default()
            },
            caps(true, true),
            false,
        )
        .expect("descriptor");
        let guest = GuestObservation {
            destination: Some(host.destination.clone()),
            title: host.title.clone(),
            duration_ms: host.duration_ms,
            player: Some(caps(true, true)),
            ..Default::default()
        };
        let mut lifecycle = GenericSourceLifecycle::new("room-a");
        lifecycle.offer(&host).expect("offer");
        lifecycle
            .approve_open(&host, OpenIntent::Local)
            .expect("approve");
        lifecycle.observe(&host, &guest).expect("observe");
        assert_eq!(lifecycle.phase, GenericSourcePhase::NeedsConfirmation);
        lifecycle.confirm_metadata().expect("confirm");
        assert_eq!(lifecycle.phase, GenericSourcePhase::Limited);
        assert!(lifecycle
            .negotiation
            .as_ref()
            .is_some_and(|n| n.automatic == Some(AutomaticControl::Limited)));
    }

    #[test]
    fn a_signed_query_string_never_reaches_the_probe_or_the_descriptor() {
        let wire = serde_json::json!({
            "url": "https://cinema.example/watch/42?token=abc&sig=zzz",
            "title": "The Long Night",
            "canonical": "https://cinema.example/film/42",
            "mediaPath": "/media/42/master.m3u8",
            "durationSeconds": 5400.0,
            "live": false,
            "hlsNative": true,
            "errorCode": null,
            "readyState": 4
        });
        let probe = SourceProbe::from_wire(&wire, 7).expect("probe");
        assert_eq!(probe.facts.generation, 7);
        assert_eq!(probe.facts.duration_ms, Some(5_400_000));
        let descriptor =
            GenericSourceDescriptor::new("room-a", &probe.facts, caps(true, true), false)
                .expect("descriptor");
        let encoded = serde_json::to_string(&descriptor).expect("serialize");
        assert!(!encoded.contains("abc"));
        assert!(!encoded.contains("sig="));
    }

    #[test]
    fn hls_is_judged_by_what_this_browser_answered() {
        let mut probe = SourceProbe {
            hls_native: false,
            ready_state: 4,
            ..Default::default()
        };
        probe.facts.media_path = Some("/hls/master.m3u8".into());
        assert_eq!(website_support(&probe), WebsiteSupport::HlsUnsupported);
        assert!(!website_support(&probe).automatable());
        probe.hls_native = true;
        assert_eq!(website_support(&probe), WebsiteSupport::NativeHls);
        assert!(website_support(&probe).automatable());
    }

    #[test]
    fn a_player_the_element_api_cannot_see_is_reported_unsupported() {
        let probe = SourceProbe {
            facts: SourceFacts {
                url: "https://cinema.example/watch".into(),
                ..Default::default()
            },
            hls_native: false,
            error_code: Some(MEDIA_ERR_SRC_NOT_SUPPORTED),
            ready_state: 0,
        };
        assert_eq!(website_support(&probe), WebsiteSupport::PlayerUnsupported);
        assert!(website_support(&probe).limit().is_some());
    }

    #[test]
    fn direct_media_is_the_only_case_with_no_limitation_line() {
        let probe = SourceProbe {
            facts: SourceFacts {
                url: "https://cinema.example/watch".into(),
                media_path: Some("/media/42.mp4".into()),
                ..Default::default()
            },
            hls_native: false,
            error_code: None,
            ready_state: 4,
        };
        assert_eq!(website_support(&probe), WebsiteSupport::DirectMedia);
        assert_eq!(website_support(&probe).limit(), None);
    }

    #[test]
    fn m29a_shareable_address_refuses_cgnat_multicast_reserved_and_mapped_ipv6() {
        for url in [
            "https://100.64.0.7/watch/42",
            "https://100.127.255.254/watch/42",
            "https://[::ffff:100.64.0.7]/watch/42",
            "https://[::ffff:127.0.0.1]/watch/42",
            "https://[::ffff:10.0.0.1]/watch/42",
            "https://[::127.0.0.1]/watch/42",
            "https://[ff02::1]/watch/42",
            "https://224.0.0.1/watch/42",
            "https://239.255.255.250/watch/42",
            "https://240.0.0.1/watch/42",
            "https://198.18.0.1/watch/42",
            "https://192.0.0.1/watch/42",
            "https://[2001:db8::1]/watch/42",
            "https://[64:ff9b::7f00:1]/watch/42",
            "https://[2002:7f00:1::]/watch/42",
            "https://router.internal/watch/42",
            "https://intranet/watch/42",
        ] {
            let destination = SafeDestination::parse(url).expect("structurally a page");
            assert_eq!(destination.shareable_address(), None, "{url}");
        }
        let mapped_public =
            SafeDestination::parse("https://[::ffff:93.184.216.34]/watch/42").expect("page");
        assert!(mapped_public.shareable_address().is_some());
    }

    #[test]
    fn m29a_shareable_address_refuses_credential_bearing_path_segments() {
        for url in [
            "https://cinema.example/token/abc",
            "https://cinema.example/film/session/42",
            "https://cinema.example/film/reset/42",
            "https://cinema.example/oauth/authorize",
            "https://cinema.example/auth/42",
            "https://cinema.example/film/key/42",
            "https://cinema.example/film/signature/42",
        ] {
            let destination = SafeDestination::parse(url).expect("structurally a page");
            assert_eq!(destination.shareable_address(), None, "{url}");
        }
        let ordinary =
            SafeDestination::parse("https://cinema.example/film/the-long-night").expect("page");
        assert!(ordinary.shareable_address().is_some());
    }

    #[test]
    fn m29a_remote_destination_verification_checks_every_resolved_address() {
        use crate::providers::destination::remote_destination_is_public;
        use std::net::IpAddr;

        let public: IpAddr = "93.184.216.34".parse().expect("ip");
        let cgnat: IpAddr = "100.64.0.7".parse().expect("ip");
        let mapped_private: IpAddr = "::ffff:127.0.0.1".parse().expect("ip");
        let remote = url::Url::parse("https://cdn.cinema.example/film/42").expect("url");
        for (resolved, expected) in [
            (vec![public], true),
            (vec![cgnat], false),
            (vec![public, cgnat], false),
            (vec![mapped_private], false),
            (Vec::new(), false),
        ] {
            assert_eq!(
                remote_destination_is_public(&remote, &|_, _| resolved.clone()),
                expected,
                "resolved {resolved:?}"
            );
        }
        let userinfo = url::Url::parse("https://user@cinema.example/film/42").expect("url");
        assert!(!remote_destination_is_public(&userinfo, &|_, _| vec![
            public
        ]));
        let literal_private = url::Url::parse("http://127.0.0.1/film/42").expect("url");
        assert!(!remote_destination_is_public(
            &literal_private,
            &|_, _| vec![public]
        ));
        let literal_mapped = url::Url::parse("http://[::ffff:100.64.0.1]/film/42").expect("url");
        assert!(!remote_destination_is_public(
            &literal_mapped,
            &|_, _| vec![public]
        ));
    }

    #[test]
    fn m29a_changed_destination_or_fingerprint_invalidates_approval() {
        let mut lifecycle = GenericSourceLifecycle::new("room-a");
        let original = shareable_host("room-a", 1);
        lifecycle.offer(&original).expect("offer");
        lifecycle
            .approve_open(&original, OpenIntent::Shared)
            .expect("approve");
        lifecycle
            .observe(&original, &guest_for(&original))
            .expect("observe");

        let mut changed_destination = original.clone();
        changed_destination.destination =
            SafeDestination::parse("https://cinema.example/film/43").expect("destination");
        assert_eq!(
            lifecycle.offer(&changed_destination),
            Err(GenericSourceError::StaleGeneration)
        );
        assert!(!lifecycle.opened_by_guest);
        assert_eq!(lifecycle.open_intent, None);
        assert_eq!(lifecycle.phase, GenericSourcePhase::Offered);
        assert!(lifecycle.authorize(1).is_err());

        let mut fingerprint_lifecycle = GenericSourceLifecycle::new("room-a");
        fingerprint_lifecycle.offer(&original).expect("offer");
        fingerprint_lifecycle
            .approve_open(&original, OpenIntent::Shared)
            .expect("approve");
        fingerprint_lifecycle
            .observe(&original, &guest_for(&original))
            .expect("observe");
        let mut changed_fingerprint = original.clone();
        changed_fingerprint.fingerprint = Some("different-media-identity".into());
        assert_eq!(
            fingerprint_lifecycle.offer(&changed_fingerprint),
            Err(GenericSourceError::StaleGeneration)
        );
        assert!(!fingerprint_lifecycle.opened_by_guest);

        let mut new_generation = original.clone();
        new_generation.generation = 2;
        new_generation.destination =
            SafeDestination::parse("https://cinema.example/film/44").expect("destination");
        fingerprint_lifecycle
            .offer(&new_generation)
            .expect("new generation may replace the page");
        assert_eq!(fingerprint_lifecycle.approved_destination, None);
        assert_eq!(fingerprint_lifecycle.approved_fingerprint, None);
        assert!(!fingerprint_lifecycle.opened_by_guest);
    }

    #[test]
    fn m29a_guest_navigation_to_another_destination_withdraws_approval() {
        let mut lifecycle = GenericSourceLifecycle::new("room-a");
        let original = shareable_host("room-a", 1);
        lifecycle.offer(&original).expect("offer");
        lifecycle
            .approve_open(&original, OpenIntent::Shared)
            .expect("approve");
        lifecycle
            .observe(&original, &guest_for(&original))
            .expect("observe");
        let mut redirected = guest_for(&original);
        redirected.destination =
            Some(SafeDestination::parse("https://elsewhere.example/film/42").expect("destination"));
        assert_eq!(
            lifecycle.observe(&original, &redirected),
            Err(GenericSourceError::ContentMismatch)
        );
        assert!(!lifecycle.opened_by_guest);
        assert_eq!(lifecycle.open_intent, None);
        assert_eq!(lifecycle.phase, GenericSourcePhase::Offered);
        assert!(lifecycle.authorize(1).is_err());
    }
}
