//! M14: phone remote model.
//!
//! The desktop app is the server and the only authority. It serves one small
//! page on its Tailscale address, the phone pairs with a short code shown on
//! the desktop, and every remote command is dispatched into the same runtime
//! methods the desktop UI calls. Nothing is stored in a cloud, no account is
//! required and the phone can never be the source of truth for room state.
//!
//! This module holds the parts that must be testable without a socket: the
//! pairing code, the device credential and the capability mask. The server and
//! its routes live in `app_runtime::mobile`, and the wire format in
//! [`http`].

pub mod http;

use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

/// One protocol revision. A page from an older or newer build must not be
/// trusted to speak the same command names.
pub const PROTOCOL_VERSION: u8 = 1;

/// How long the code shown on the desktop stays usable.
pub const PAIRING_TTL: Duration = Duration::from_secs(5 * 60);

/// Guesses allowed against one code before the desktop has to issue another.
/// Six digits with five guesses is a 1-in-200,000 chance per code.
pub const MAX_PAIRING_ATTEMPTS: u8 = 5;

/// Devices one desktop remembers. A household needs one or two phones; a bound
/// keeps the settings list readable and the device table small.
pub const MAX_DEVICES: usize = 8;

/// Largest request body accepted. The phone sends short JSON objects.
pub const MAX_BODY_BYTES: usize = 16 * 1024;

/// A paired device unseen for this long is forgotten on start, so a lost phone
/// does not keep remote access forever.
pub const DEVICE_IDLE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Fixed listener port: the phone's bookmark and the desktop's instructions
/// can name one number, and the URL survives a restart.
pub const DEFAULT_PORT: u16 = 47_820;

/// A remote device is online when it polled recently (the page polls every 2 s).
pub const ONLINE_WINDOW_MS: i64 = 10_000;

/// What a paired phone may do. Each capability gates one command family, so the
/// desktop can hand out a chat-only phone or a small child's read-only view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Capability {
    /// See the room, the people in it, the queue and the schedule.
    ViewRoom,
    /// Play, pause and seek. The runtime still applies host/guest authority.
    ControlPlayback,
    SendChat,
    React,
    /// Read the shared watchlist and tick an entry as watched.
    Watchlist,
    /// Respond to a schedule invitation (guest) or cancel a planned watch
    /// (host). The runtime still applies the room role.
    Schedule,
}

impl Capability {
    pub const ALL: [Capability; 6] = [
        Capability::ViewRoom,
        Capability::ControlPlayback,
        Capability::SendChat,
        Capability::React,
        Capability::Watchlist,
        Capability::Schedule,
    ];

    pub fn bit(self) -> u8 {
        match self {
            Capability::ViewRoom => 1,
            Capability::ControlPlayback => 2,
            Capability::SendChat => 4,
            Capability::React => 8,
            Capability::Watchlist => 16,
            Capability::Schedule => 32,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Capability::ViewRoom => "viewRoom",
            Capability::ControlPlayback => "controlPlayback",
            Capability::SendChat => "sendChat",
            Capability::React => "react",
            Capability::Watchlist => "watchlist",
            Capability::Schedule => "schedule",
        }
    }

    pub fn parse(raw: &str) -> Option<Capability> {
        Capability::ALL
            .into_iter()
            .find(|capability| capability.as_str() == raw)
    }

    /// What a phone gets when it pairs without a per-capability decision: it can
    /// see the room, drive playback, talk and react. The watchlist starts
    /// read-only, which is why it is included too.
    pub fn default_grant() -> u8 {
        mask(&Capability::ALL)
    }
}

pub fn mask(capabilities: &[Capability]) -> u8 {
    capabilities
        .iter()
        .fold(0u8, |acc, capability| acc | capability.bit())
}

pub fn capabilities_from_mask(mask: u8) -> Vec<Capability> {
    Capability::ALL
        .into_iter()
        .filter(|capability| mask & capability.bit() != 0)
        .collect()
}

/// Unknown bits are dropped rather than trusted: a mask is data from storage
/// and from the UI, so it is narrowed to the capabilities this build knows.
pub fn has(mask: u8, capability: Capability) -> bool {
    mask & capability.bit() != 0
}

/// A phone the desktop has paired, as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedDevice {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    /// SHA-256 of the bearer token, hex. The token itself is never stored, so a
    /// copied database does not hand anyone remote control.
    pub token_hash: String,
    pub capabilities: u8,
    pub created_at_ms: i64,
    pub last_seen_at_ms: i64,
}

/// The device as the desktop settings page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub capabilities: Vec<Capability>,
    pub created_at_ms: i64,
    pub last_seen_at_ms: i64,
    pub online: bool,
}

impl DeviceView {
    pub fn of(device: &PairedDevice, now_ms: i64) -> DeviceView {
        DeviceView {
            device_id: device.device_id.clone(),
            name: device.name.clone(),
            platform: device.platform.clone(),
            capabilities: capabilities_from_mask(device.capabilities),
            created_at_ms: device.created_at_ms,
            last_seen_at_ms: device.last_seen_at_ms,
            online: now_ms.saturating_sub(device.last_seen_at_ms) <= ONLINE_WINDOW_MS,
        }
    }
}

/// What the desktop settings page needs to render the section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileStatus {
    pub enabled: bool,
    pub address: Option<String>,
    pub port: u16,
    pub url: Option<String>,
    pub pairing_code: Option<String>,
    pub pairing_seconds_left: Option<u64>,
    pub devices: Vec<DeviceView>,
    pub protocol_version: u8,
    pub max_devices: usize,
    pub error: Option<String>,
}

impl MobileStatus {
    pub fn off(error: Option<String>) -> MobileStatus {
        MobileStatus {
            enabled: false,
            address: None,
            port: 0,
            url: None,
            pairing_code: None,
            pairing_seconds_left: None,
            devices: Vec::new(),
            protocol_version: PROTOCOL_VERSION,
            max_devices: MAX_DEVICES,
            error,
        }
    }
}

/// The short code a person reads off the desktop and types on the phone.
#[derive(Debug, Clone)]
pub struct PairingCode {
    pub code: String,
    issued: Instant,
}

impl Default for PairingCode {
    fn default() -> PairingCode {
        PairingCode::new()
    }
}

impl PairingCode {
    pub fn new() -> PairingCode {
        PairingCode {
            code: generate_code(),
            issued: Instant::now(),
        }
    }

    pub fn expired(&self) -> bool {
        self.issued.elapsed() >= PAIRING_TTL
    }

    pub fn seconds_left(&self) -> u64 {
        PAIRING_TTL.saturating_sub(self.issued.elapsed()).as_secs()
    }

    /// Comparing normalized digits keeps a code typed with a space or a dash
    /// from being refused for cosmetics.
    pub fn matches(&self, typed: &str) -> bool {
        let typed = normalize_code(typed);
        !typed.is_empty() && constant_time_eq(typed.as_bytes(), self.code.as_bytes())
    }
}

pub fn generate_code() -> String {
    let mut raw = [0u8; 6];
    rand::rng().fill_bytes(&mut raw);
    let code: String = raw
        .iter()
        .map(|byte| char::from(b'0' + byte % 10))
        .collect();
    // A code of six zeroes is valid but indistinguishable from an empty field
    // for a person; nudge it to something they can read back.
    if code == "000000" {
        "730591".to_string()
    } else {
        code
    }
}

pub fn normalize_code(raw: &str) -> String {
    raw.chars().filter(char::is_ascii_digit).take(6).collect()
}

pub fn generate_token() -> String {
    let mut raw = [0u8; 32];
    rand::rng().fill_bytes(&mut raw);
    base64_url(&raw)
}

pub fn base64_url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(triple >> 18) as usize & 63] as char);
        out.push(ALPHABET[(triple >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(triple >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[triple as usize & 63] as char);
        }
    }
    out
}

pub fn token_hash(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A timing-independent comparison for two same-length byte strings. Both
/// inputs here are fixed-length digests or digits, so the length check leaks
/// nothing useful.
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Device names are typed by a person and appear in the desktop list, so
/// control characters and markup are dropped rather than escaped downstream.
pub fn sanitize_device_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|ch| {
            ch.is_alphanumeric()
                || matches!(ch, ' ' | '-' | '_' | '.' | '\'' | '(' | ')' | '&' | '+')
        })
        .take(40)
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        "Phone".to_string()
    } else {
        cleaned
    }
}

/// A coarse platform label for the device list. The full user agent is never
/// stored: the desktop only needs to recognise the phone.
pub fn platform_from_user_agent(user_agent: &str) -> String {
    let ua = user_agent.to_ascii_lowercase();
    if ua.contains("iphone") || ua.contains("ipad") {
        "iOS".to_string()
    } else if ua.contains("android") {
        "Android".to_string()
    } else if ua.contains("mobile") {
        "Mobile".to_string()
    } else {
        "Browser".to_string()
    }
}

/// Stable, user-facing error codes. The phone shows the message; the desktop
/// log and tests key on the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// The desktop has not turned the remote on.
    Disabled,
    /// No Tailscale address to serve on, so the phone could not reach it.
    NoTailnetAddress,
    /// The fixed port is held by something else.
    PortUnavailable,
    /// The code shown on the desktop ran out.
    PairingExpired,
    /// Wrong code, or too many wrong guesses on this one.
    PairingRefused,
    /// Token missing, unknown or revoked.
    Unauthorized,
    /// The device is paired but the desktop did not grant this command.
    CapabilityDenied,
    /// Already at `MAX_DEVICES`.
    TooManyDevices,
    /// The runtime refused: not the host, no media, party over.
    RoomRefused,
    /// Not a request this server understands.
    BadRequest,
    /// Too many pairing attempts from one address recently.
    RateLimited,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::Disabled => "MP-MOB-001",
            ErrorCode::NoTailnetAddress => "MP-MOB-002",
            ErrorCode::PortUnavailable => "MP-MOB-003",
            ErrorCode::PairingExpired => "MP-MOB-004",
            ErrorCode::PairingRefused => "MP-MOB-005",
            ErrorCode::Unauthorized => "MP-MOB-006",
            ErrorCode::CapabilityDenied => "MP-MOB-007",
            ErrorCode::TooManyDevices => "MP-MOB-008",
            ErrorCode::RoomRefused => "MP-MOB-009",
            ErrorCode::BadRequest => "MP-MOB-010",
            ErrorCode::RateLimited => "MP-MOB-011",
        }
    }

    pub fn status(self) -> u16 {
        match self {
            ErrorCode::Unauthorized => 401,
            ErrorCode::CapabilityDenied => 403,
            ErrorCode::PairingRefused | ErrorCode::PairingExpired | ErrorCode::RoomRefused => 409,
            ErrorCode::TooManyDevices | ErrorCode::RateLimited => 429,
            ErrorCode::Disabled => 503,
            ErrorCode::BadRequest => 400,
            ErrorCode::NoTailnetAddress | ErrorCode::PortUnavailable => 500,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            ErrorCode::Disabled => "The phone remote is off on the desktop.",
            ErrorCode::NoTailnetAddress => {
                "Tailscale is not connected, so the phone has no private way in."
            }
            ErrorCode::PortUnavailable => "Another app is using the remote's port.",
            ErrorCode::PairingExpired => "That code expired. Ask the desktop for a new one.",
            ErrorCode::PairingRefused => "That code is not right.",
            ErrorCode::Unauthorized => "This phone is not paired, or its access was removed.",
            ErrorCode::CapabilityDenied => "The desktop does not let this phone do that.",
            ErrorCode::TooManyDevices => "Too many phones are paired. Remove one on the desktop.",
            ErrorCode::RoomRefused => "The desktop could not do that right now.",
            ErrorCode::BadRequest => "That request was not understood.",
            ErrorCode::RateLimited => "Too many attempts. Wait a minute and try again.",
        }
    }
}

#[derive(Debug, Clone)]
pub struct MobileError {
    pub code: ErrorCode,
    pub message: String,
}

impl MobileError {
    pub fn new(code: ErrorCode) -> MobileError {
        MobileError {
            code,
            message: code.message().to_string(),
        }
    }

    pub fn with_message(code: ErrorCode, message: impl Into<String>) -> MobileError {
        MobileError {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for MobileError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} {}", self.code.as_str(), self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_six_digits_and_single_use_shape() {
        let code = generate_code();
        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|ch| ch.is_ascii_digit()));
        assert_ne!(code, "000000");
    }

    #[test]
    fn typed_codes_tolerate_spaces_and_dashes_but_not_other_digits() {
        let pairing = PairingCode {
            code: "483921".to_string(),
            issued: Instant::now(),
        };
        assert!(pairing.matches("483 921"));
        assert!(pairing.matches("483-921"));
        assert!(!pairing.matches("483922"));
        assert!(!pairing.matches(""));
        assert_eq!(normalize_code("code 12a34567"), "123456");
    }

    #[test]
    fn an_old_code_is_expired() {
        let pairing = PairingCode {
            code: "483921".to_string(),
            issued: Instant::now() - PAIRING_TTL - Duration::from_secs(1),
        };
        assert!(pairing.expired());
        assert_eq!(pairing.seconds_left(), 0);
    }

    #[test]
    fn a_fresh_code_has_time_left_and_no_expiry() {
        let pairing = PairingCode::new();
        assert!(!pairing.expired());
        assert!(pairing.seconds_left() > 0);
        assert!(pairing.seconds_left() <= PAIRING_TTL.as_secs());
    }

    #[test]
    fn tokens_are_random_url_safe_and_hash_to_a_stable_digest() {
        let first = generate_token();
        let second = generate_token();
        assert_ne!(first, second);
        assert!(first
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'));
        assert_eq!(token_hash(&first).len(), 64);
        assert_eq!(token_hash(&first), token_hash(&first));
        assert_ne!(token_hash(&first), token_hash(&second));
    }

    #[test]
    fn base64_url_matches_known_vectors() {
        assert_eq!(base64_url(b""), "");
        assert_eq!(base64_url(b"f"), "Zg");
        assert_eq!(base64_url(b"fo"), "Zm8");
        assert_eq!(base64_url(b"foo"), "Zm9v");
        assert_eq!(base64_url(b"foob"), "Zm9vYg");
        assert_eq!(base64_url(b"fooba"), "Zm9vYmE");
        assert_eq!(base64_url(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_url(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn capability_masks_round_trip_and_ignore_unknown_bits() {
        let all = Capability::default_grant();
        assert_eq!(capabilities_from_mask(all).len(), Capability::ALL.len());
        assert_eq!(mask(&capabilities_from_mask(all)), all);
        let narrowed = capabilities_from_mask(0b1000_0001);
        assert_eq!(narrowed, vec![Capability::ViewRoom]);
        assert!(has(0b1000_0001, Capability::ViewRoom));
        assert!(!has(0b1000_0001, Capability::ControlPlayback));
        assert_eq!(Capability::parse("sendChat"), Some(Capability::SendChat));
        assert_eq!(Capability::parse("admin"), None);
    }

    #[test]
    fn device_online_uses_a_recent_poll_only() {
        let device = PairedDevice {
            device_id: "dev".into(),
            name: "Phone".into(),
            platform: "iOS".into(),
            token_hash: token_hash("t"),
            capabilities: Capability::default_grant(),
            created_at_ms: 1,
            last_seen_at_ms: 1_000,
        };
        assert!(DeviceView::of(&device, 5_000).online);
        assert!(!DeviceView::of(&device, 60_000).online);
    }

    #[test]
    fn device_names_lose_markup_and_control_characters() {
        assert_eq!(sanitize_device_name("  Ann's   iPhone  "), "Ann's iPhone");
        assert_eq!(
            sanitize_device_name("<script>alert(1)</script>"),
            "scriptalert(1)script"
        );
        assert_eq!(sanitize_device_name("\u{7}\u{1f}"), "Phone");
        assert_eq!(sanitize_device_name(""), "Phone");
        assert_eq!(sanitize_device_name(&"a".repeat(80)).len(), 40);
    }

    #[test]
    fn platform_labels_are_coarse_on_purpose() {
        assert_eq!(
            platform_from_user_agent("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0)"),
            "iOS"
        );
        assert_eq!(
            platform_from_user_agent("Mozilla/5.0 (Linux; Android 14)"),
            "Android"
        );
        assert_eq!(
            platform_from_user_agent("Mozilla/5.0 (Macintosh)"),
            "Browser"
        );
    }

    #[test]
    fn constant_time_comparison_is_still_correct() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }

    #[test]
    fn error_codes_are_stable_and_carry_a_status() {
        assert_eq!(ErrorCode::Unauthorized.as_str(), "MP-MOB-006");
        assert_eq!(ErrorCode::Unauthorized.status(), 401);
        assert_eq!(ErrorCode::CapabilityDenied.status(), 403);
        assert_eq!(ErrorCode::RateLimited.status(), 429);
        assert_eq!(
            MobileError::new(ErrorCode::Disabled).to_string(),
            "MP-MOB-001 The phone remote is off on the desktop."
        );
    }
}
