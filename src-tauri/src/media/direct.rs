//! P1's deliberately narrow independent-origin source. Only the fetcher sees
//! the URL; neither libmpv, QUIC, snapshots, nor logs receive it.
use std::{
    collections::VecDeque,
    io::BufRead,
    net::IpAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

#[cfg(any(not(target_os = "macos"), all(test, feature = "mpv")))]
use std::io::Read;
#[cfg(any(not(target_os = "macos"), test))]
use std::io::{BufReader, Write};
#[cfg(any(not(target_os = "macos"), all(test, feature = "mpv")))]
use std::{
    path::PathBuf,
    process::{Child, Stdio},
};
mod hls;
mod range_transport;
#[cfg(all(test, feature = "mpv", target_os = "macos"))]
pub(crate) use hls::w2_fixture::Origin as W2OwnedOrigin;
#[cfg(any(
    target_os = "macos",
    all(target_os = "windows", feature = "w2-windows-native-candidate")
))]
mod macos_http;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use url::{Host, Url};

use crate::providers::destination::{
    is_public_host, remote_destination_is_public, resolve_destination_addresses,
};

const SAMPLE: u64 = 64 * 1024;
const BLOCK: u64 = 1024 * 1024;
const MAX_MEDIA_LEN: u64 = 32 * 1024 * 1024 * 1024;
const MAX_HEADER: usize = 32 * 1024;
const MAX_URL: usize = 8_192;
const REDIRECTS: usize = 3;
const CACHE_BLOCKS: usize = 4;
#[cfg(test)]
static RANGE_SUBPROCESSES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub const DIRECT_HLS_VERSION: u16 = 5;
pub const DIRECT_HLS_LONG_VERSION: u16 = 6;
pub const DIRECT_HLS_MASTER_VERSION: u16 = 7;
pub const DIRECT_VERSION: u16 = 1;
pub const DIRECT_WEBM_VERSION: u16 = 2;
pub const DIRECT_EXACT_MP4_VERSION: u16 = 3;
pub const DIRECT_EXACT_WEBM_VERSION: u16 = 4;
pub const DIRECT_EXACT_CAPABILITY: u16 = 1;
const EXACT_VERIFY_BUDGET: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectFormat {
    Mp4,
    WebM,
}

impl DirectFormat {
    fn version(self, exact: bool) -> u16 {
        match (self, exact) {
            (Self::Mp4, false) => DIRECT_VERSION,
            (Self::WebM, false) => DIRECT_WEBM_VERSION,
            (Self::Mp4, true) => DIRECT_EXACT_MP4_VERSION,
            (Self::WebM, true) => DIRECT_EXACT_WEBM_VERSION,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DirectError {
    #[error("MP-DIRECT-001 Paste a valid HTTP or HTTPS video link.")]
    Invalid,
    #[error("MP-DIRECT-002 This link or redirect points somewhere Movie Party cannot open. Use a public video link without account details in the address.")]
    Restricted,
    #[error("MP-DIRECT-003 This is a website, not a direct video file. No browser was opened.")]
    Website,
    #[error(
        "MP-DIRECT-004 This is not a supported clear HTTPS fMP4 HLS playlist. HLS requires Mac and mpv on both devices; live, alternate tracks, protected and oversized playlists are unsupported."
    )]
    Hls,
    #[error(
        "MP-DIRECT-005 DASH manifests, including clear on-demand and live streams, are unsupported by this direct player. Use an authorized seekable MP4 or WebM."
    )]
    Dash,
    #[error("MP-DIRECT-006 This link expired or needs access Movie Party does not have. Paste a fresh video link you can use.")]
    Expired,
    #[error("MP-DIRECT-007 This server does not offer a stable, seekable video. Use a fixed MP4 or WebM with byte-range support.")]
    NotSeekable,
    #[error("MP-DIRECT-008 This video could not be decoded as a supported MP4 or WebM. Check its codec and use a clear, authorized file; protected playback is not supported.")]
    Unsupported,
    #[error("MP-DIRECT-009 This device could not fetch the video. Check the connection and retry, or paste a fresh link.")]
    Connection,
    #[error("MP-DIRECT-010 This video changed since it was checked. Check a fresh link to the same version of the movie.")]
    Changed,
    #[error("MP-DIRECT-011 The video is not compatible with the host’s checked bytes and timeline. Choose a link to the same version.")]
    Mismatch,
    #[error(
        "MP-DIRECT-012 Paste a new link for this room or wait for the current check to finish."
    )]
    Superseded,
    #[error("MP-DIRECT-013 This is a YouTube page. Use Movie Party’s YouTube option instead.")]
    Youtube,
    #[error("MP-DIRECT-014 This is a subscription provider page, not a direct media file.")]
    Provider,
    #[error("MP-DIRECT-015 Whole-file SHA-256 requires MP4 or WebM and exactly 64 hexadecimal characters; HLS uses sampled fragments.")]
    InvalidDigest,
    #[error("MP-DIRECT-016 The complete video does not match the expected SHA-256. Choose the identical authorized file.")]
    DigestMismatch,
    #[error("MP-DIRECT-017 Verification exceeded its time limit. Retry with a faster connection or the same verified file at another authorized link. No exact check was downgraded.")]
    VerificationTimeout,
    #[error("MP-DIRECT-018 This website is not an approved source. Choose an authorized video or compatible service.")]
    SiteUnapproved,
    #[error("MP-DIRECT-019 Playlist indexing exceeded 180 seconds. Choose a faster authorized link or a smaller clear VOD playlist. No source was admitted.")]
    PlaylistIndexTimeout,
    #[error("MP-DIRECT-020 A playlist cannot be checked against a whole-file SHA-256. Use the same authorized MP4/WebM when exact verification is required.")]
    PlaylistDigest,
    #[error("MP-DIRECT-021 The HLS video dimensions do not match its checked initialization. Changing video geometry is unsupported; choose a compatible clear video.")]
    HlsGeometry,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectIdentity {
    pub version: u16,
    pub fingerprint: String,
    pub byte_length: u64,
    pub duration_ms: u64,
}

fn valid_fingerprint(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl DirectIdentity {
    pub(crate) fn recognizes_media_id(id: &str) -> bool {
        let Some((version, fingerprint)) = id
            .strip_prefix("direct-v")
            .and_then(|id| id.split_once(':'))
        else {
            return false;
        };
        let Ok(number) = version.parse::<u16>() else {
            return false;
        };
        matches!(
            number,
            DIRECT_VERSION
                | DIRECT_WEBM_VERSION
                | DIRECT_EXACT_MP4_VERSION
                | DIRECT_EXACT_WEBM_VERSION
                | DIRECT_HLS_VERSION
                | DIRECT_HLS_LONG_VERSION
                | DIRECT_HLS_MASTER_VERSION
        ) && version == number.to_string()
            && valid_fingerprint(fingerprint)
    }

    pub(crate) fn version_for_media_id(id: &str) -> Option<u16> {
        if !Self::recognizes_media_id(id) {
            return None;
        }
        id.strip_prefix("direct-v")?.split_once(':')?.0.parse().ok()
    }

    pub fn valid(&self) -> bool {
        matches!(
            self.version,
            DIRECT_VERSION
                | DIRECT_WEBM_VERSION
                | DIRECT_EXACT_MP4_VERSION
                | DIRECT_EXACT_WEBM_VERSION
                | DIRECT_HLS_VERSION
                | DIRECT_HLS_LONG_VERSION
                | DIRECT_HLS_MASTER_VERSION
        ) && valid_fingerprint(&self.fingerprint)
            && (16..=MAX_MEDIA_LEN).contains(&self.byte_length)
            && (1..=24 * 60 * 60 * 1_000).contains(&self.duration_ms)
    }

    pub fn matches(&self, other: &Self) -> bool {
        self.valid()
            && other.valid()
            && self.version == other.version
            && self.fingerprint == other.fingerprint
            && self.byte_length == other.byte_length
            && self.duration_ms.abs_diff(other.duration_ms) <= 150
    }

    pub fn is_exact(&self) -> bool {
        matches!(
            self.version,
            DIRECT_EXACT_MP4_VERSION | DIRECT_EXACT_WEBM_VERSION
        )
    }

    pub(crate) fn exact_digest_from_media_id(id: &str) -> Option<&str> {
        let (version, fingerprint) = id.strip_prefix("direct-v")?.split_once(':')?;
        (matches!(version, "3" | "4") && valid_fingerprint(fingerprint)).then_some(fingerprint)
    }

    pub fn media_id(&self) -> String {
        format!("direct-v{}:{}", self.version, self.fingerprint)
    }
}

// Not serialized or Debug: carries a participant's original/redirected URL.
#[derive(Clone, PartialEq, Eq)]
struct PinnedTarget {
    url: Url,
    addresses: Vec<IpAddr>,
}

impl PinnedTarget {
    fn selected_address(&self) -> Result<IpAddr, DirectError> {
        self.addresses
            .iter()
            .copied()
            .find(IpAddr::is_ipv4)
            .or_else(|| self.addresses.first().copied())
            .ok_or(DirectError::Connection)
    }
}

#[derive(Clone, Copy, Default)]
pub struct Destination {
    // Production has no way to opt into a private destination. Tests only
    // address an HTTP server they own, on the one exact assigned loopback port.
    #[cfg(test)]
    fixture: Option<std::net::SocketAddr>,
}
impl Destination {
    #[cfg(test)]
    pub fn fixture(addr: std::net::SocketAddr) -> Self {
        assert!(addr.ip().is_loopback());
        Self {
            fixture: Some(addr),
        }
    }

    #[cfg(test)]
    fn pin(self, url: Url) -> Result<PinnedTarget, DirectError> {
        self.pin_cancellable(url, &AtomicBool::new(false), None)
    }

    fn pin_cancellable(
        self,
        url: Url,
        cancelled: &AtomicBool,
        deadline: Option<Instant>,
    ) -> Result<PinnedTarget, DirectError> {
        remaining_budget(deadline)?;
        self.pin_resolving(url, |name, port| {
            resolve_with_deadline(name, port, cancelled, deadline)
        })
    }

    fn pin_resolving(
        self,
        mut url: Url,
        resolver: impl FnOnce(&str, u16) -> Result<Vec<IpAddr>, DirectError>,
    ) -> Result<PinnedTarget, DirectError> {
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.as_str().len() > MAX_URL
        {
            return Err(DirectError::Restricted);
        }
        url.set_fragment(None);
        let port = url.port_or_known_default().ok_or(DirectError::Restricted)?;
        #[cfg(test)]
        let host = url.host().ok_or(DirectError::Restricted)?;
        #[cfg(test)]
        if let Some(addr) = self.fixture {
            if url.scheme() == "http"
                && port == addr.port()
                && matches!(host, Host::Ipv4(ip) if IpAddr::V4(ip) == addr.ip())
            {
                return Ok(PinnedTarget {
                    url,
                    addresses: vec![addr.ip()],
                });
            }
        }
        let _ = self;
        if url.scheme() == "http" && url.query().is_some() {
            return Err(DirectError::Restricted);
        }
        // Run the same host/IP gate before DNS, then once more with our exact
        // resolved set. The transfer is pinned to these addresses.
        let name = url.host_str().ok_or(DirectError::Restricted)?;
        if !is_public_host(name) {
            return Err(DirectError::Restricted);
        }
        reject_known_pages(&url)?;
        let mut addresses = resolver(name, port)?;
        addresses.sort_unstable();
        addresses.dedup();
        if addresses.is_empty() {
            return Err(DirectError::Connection);
        }
        if !remote_destination_is_public(&url, &|_, _| addresses.clone()) {
            return Err(DirectError::Restricted);
        }
        Ok(PinnedTarget { url, addresses })
    }
}

// The platform resolver itself is not cancellation-safe. Bound waiting and
// outstanding workers; an overdue system lookup owns no client or socket and
// may not contact an origin after the caller retires.
fn resolve_with_deadline(
    name: &str,
    port: u16,
    cancelled: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<Vec<IpAddr>, DirectError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(DirectError::Superseded);
    }
    if let Ok(ip) = name
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
    {
        return Ok(vec![ip]);
    }
    use std::sync::{atomic::AtomicUsize, mpsc};
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    let until = (Instant::now() + Duration::from_secs(3))
        .min(deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(3)));
    // Index workers share the existing process-wide two-lookup bound. A
    // queued worker can wait briefly rather than amplifying system DNS work.
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        if Instant::now() >= until {
            remaining_budget(deadline)?;
            return Err(DirectError::Connection);
        }
        if ACTIVE
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |n| {
                (n < 2).then_some(n + 1)
            })
            .is_ok()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    struct Permit;
    impl Drop for Permit {
        fn drop(&mut self) {
            ACTIVE.fetch_sub(1, Ordering::AcqRel);
        }
    }
    let permit = Permit;
    let (tx, rx) = mpsc::sync_channel(1);
    let host = name.to_owned();
    std::thread::Builder::new()
        .name("direct-dns".into())
        .spawn(move || {
            let _permit = permit;
            let _ = tx.send(resolve_destination_addresses(&host, port));
        })
        .map_err(|_| DirectError::Connection)?;
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            remaining_budget(deadline)?;
            return Err(DirectError::Connection);
        }
        match rx.recv_timeout(left.min(Duration::from_millis(40))) {
            Ok(value) => return Ok(value),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(DirectError::Connection),
        }
    }
}

fn reject_known_pages(url: &Url) -> Result<(), DirectError> {
    use crate::providers::link_capability::{origin_kind, OriginKind};
    match origin_kind(url) {
        OriginKind::Blocked => Err(DirectError::SiteUnapproved),
        OriginKind::Youtube => Err(DirectError::Youtube),
        OriginKind::Subscription => Err(DirectError::Provider),
        OriginKind::VimeoPage => Err(DirectError::Website),
        OriginKind::Other => Ok(()),
    }
}

fn parse_user_url(raw: &str) -> Result<Url, DirectError> {
    let trimmed = raw.trim();
    if trimmed.len() > MAX_URL || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return Err(DirectError::Invalid);
    }
    Url::parse(trimmed).map_err(|_| DirectError::Invalid)
}

#[derive(Default)]
struct RangeResponse {
    status: u16,
    location: Option<String>,
    content_type: Option<String>,
    content_range: Option<String>,
    etag: Option<String>,
    content_encoding: Option<String>,
    bytes: Vec<u8>,
}

#[cfg(any(not(target_os = "macos"), all(test, feature = "mpv")))]
struct CurlProcess(Child);
#[cfg(any(not(target_os = "macos"), all(test, feature = "mpv")))]
impl Drop for CurlProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(any(not(target_os = "macos"), all(test, feature = "mpv")))]
fn system_curl() -> Result<PathBuf, DirectError> {
    #[cfg(all(target_os = "macos", test))]
    return Ok(PathBuf::from("/usr/bin/curl"));
    #[cfg(target_os = "windows")]
    {
        let windows = std::env::var_os("SystemRoot").ok_or(DirectError::Connection)?;
        Ok(PathBuf::from(windows).join("System32").join("curl.exe"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Err(DirectError::Connection)
}

#[cfg(any(not(target_os = "macos"), all(test, feature = "mpv")))]
fn cfg_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn requested_bytes(start: u64, end: u64) -> Result<u64, DirectError> {
    let needed = end
        .checked_sub(start)
        .and_then(|n| n.checked_add(1))
        .ok_or(DirectError::Invalid)?;
    if needed > BLOCK {
        return Err(DirectError::Invalid);
    }
    Ok(needed)
}

#[cfg(all(test, feature = "mpv"))]
fn range_request(
    target: &PinnedTarget,
    start: u64,
    end: u64,
    validator: Option<&str>,
) -> Result<RangeResponse, DirectError> {
    range_request_bounded(target, start, end, validator, Duration::from_secs(7))
}
#[cfg(any(not(target_os = "macos"), all(test, feature = "mpv")))]
fn range_request_bounded(
    target: &PinnedTarget,
    start: u64,
    end: u64,
    validator: Option<&str>,
    timeout: Duration,
) -> Result<RangeResponse, DirectError> {
    let needed = requested_bytes(start, end)?;
    let mut cmd = crate::process::quiet_command(system_curl()?);
    // -q must be first: never load ~/.curlrc. No proxies, netrc, cookies,
    // persistent curl state, redirects, credentials or alternate protocols.
    cmd.args([
        "-q",
        "--silent",
        "--include",
        "--http1.1",
        "--noproxy",
        "*",
        "--globoff",
        "--proto",
        "=http,https",
        "--connect-timeout",
        "3",
        "--max-time",
        &format!("{:.3}", timeout.as_secs_f64()),
        "--config",
        "-",
    ])
    .env_remove("SSLKEYLOGFILE")
    .env_remove("CURL_CA_BUNDLE")
    .env_remove("SSL_CERT_FILE")
    .env_remove("SSL_CERT_DIR");
    if let Some(Host::Domain(domain)) = target.url.host() {
        // Prefer IPv4 when that family is available, and never permit curl to
        // resolve a different destination. HTTPS still verifies hostname/SNI.
        let ip = target.selected_address()?;
        let address = match ip {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        };
        cmd.arg("--resolve").arg(format!(
            "{domain}:{}:{address}",
            target
                .url
                .port_or_known_default()
                .ok_or(DirectError::Invalid)?
        ));
    }
    #[cfg(test)]
    RANGE_SUBPROCESSES.fetch_add(1, Ordering::Relaxed);
    let mut proc = CurlProcess(
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| DirectError::Connection)?,
    );
    {
        let mut config = proc.0.stdin.take().ok_or(DirectError::Connection)?;
        writeln!(config, "url = {}", cfg_quote(target.url.as_str()))
            .map_err(|_| DirectError::Connection)?;
        writeln!(config, "range = \"{start}-{end}\"").map_err(|_| DirectError::Connection)?;
        writeln!(config, "header = \"Accept-Encoding: identity\"")
            .map_err(|_| DirectError::Connection)?;
        if let Some(etag) = validator {
            writeln!(
                config,
                "header = {}",
                cfg_quote(&format!("If-Match: {etag}"))
            )
            .map_err(|_| DirectError::Connection)?;
        }
    }
    let stdout = proc.0.stdout.take().ok_or(DirectError::Connection)?;
    let mut pipe = BufReader::new(stdout);
    let mut result = parse_response_headers(&mut pipe)?;
    if result.status == 206 {
        pipe.take(needed + 1)
            .read_to_end(&mut result.bytes)
            .map_err(|_| DirectError::Connection)?;
        let exit = proc.0.wait().map_err(|_| DirectError::Connection)?;
        #[cfg(test)]
        if !exit.success() {
            eprintln!(
                "P1 range transfer exit {:?}, {} bytes at {start}-{end}",
                exit.code(),
                result.bytes.len()
            );
        }
        if !exit.success() {
            return Err(DirectError::Connection);
        }
    } else if result.status == 200 {
        // Read only enough to classify an HTML or adaptive-media response
        // even if the origin omitted/mislabeled its Content-Type.
        pipe.take(512)
            .read_to_end(&mut result.bytes)
            .map_err(|_| DirectError::Connection)?;
    }
    // For redirects or non-range responses Drop stops curl rather than
    // consuming an unlimited document or following any server-suggested URL.
    Ok(result)
}

fn parse_response_headers(pipe: &mut impl BufRead) -> Result<RangeResponse, DirectError> {
    let mut header_budget = MAX_HEADER;
    let mut result;
    loop {
        let line = read_header_line(pipe, &mut header_budget)?;
        let status = line
            .split_ascii_whitespace()
            .nth(1)
            .and_then(|part| part.parse::<u16>().ok())
            .filter(|code| line.starts_with("HTTP/") && (100..600).contains(code))
            .ok_or(DirectError::Connection)?;
        result = RangeResponse {
            status,
            ..Default::default()
        };
        loop {
            let line = read_header_line(pipe, &mut header_budget)?;
            if line.is_empty() {
                break;
            }
            let Some((name, value)) = line.split_once(':') else {
                return Err(DirectError::Connection);
            };
            let slot = match name.to_ascii_lowercase().as_str() {
                "location" => &mut result.location,
                "content-type" => &mut result.content_type,
                "content-range" => &mut result.content_range,
                "etag" => &mut result.etag,
                "content-encoding" => &mut result.content_encoding,
                _ => continue,
            };
            if slot.replace(value.trim().to_owned()).is_some() {
                return Err(DirectError::Unsupported);
            }
        }
        if status >= 200 {
            break;
        }
    }
    Ok(result)
}

fn read_header_line(
    source: &mut impl BufRead,
    remaining: &mut usize,
) -> Result<String, DirectError> {
    let mut line = Vec::new();
    let count = std::io::Read::take(&mut *source, *remaining as u64)
        .read_until(b'\n', &mut line)
        .map_err(|_| DirectError::Connection)?;
    if count == 0 || !line.ends_with(b"\r\n") {
        return Err(DirectError::Connection);
    }
    *remaining -= count;
    line.truncate(line.len() - 2);
    // Header values used by P1 are ASCII; irrelevant non-UTF8 headers do not
    // carry identity, credentials or trust.
    Ok(String::from_utf8_lossy(&line).into_owned())
}

/// Admission budgets also bound an individual in-flight range, not just the
/// next iteration. Ordinary playback keeps its existing seven-second timeout.
fn remaining_budget(deadline: Option<Instant>) -> Result<Duration, DirectError> {
    let remaining = deadline.map_or(Duration::from_secs(7), |until| {
        until.saturating_duration_since(Instant::now())
    });
    if remaining.as_millis() == 0 {
        return Err(DirectError::VerificationTimeout);
    }
    Ok(remaining.min(Duration::from_secs(7)))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactProgress {
    pub total_bytes: u64,
    pub verified_bytes: u64,
    pub elapsed_ms: u64,
    pub estimated_seconds: u64,
    pub measured_bytes_per_second: u64,
    /// A complete *sampled* playlist index, not whole-file hashed bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist_index: Option<[u16; 2]>,
}

fn exact_progress(
    total_bytes: u64,
    verified_bytes: u64,
    measured_bytes: u64,
    elapsed_ms: u64,
) -> ExactProgress {
    let measured_bytes_per_second = measured_bytes.saturating_mul(1000) / elapsed_ms.max(1);
    ExactProgress {
        total_bytes,
        verified_bytes,
        elapsed_ms,
        estimated_seconds: total_bytes
            .saturating_sub(verified_bytes)
            .div_ceil(measured_bytes_per_second.max(1)),
        measured_bytes_per_second,
        playlist_index: None,
    }
}
// One serial request at a time, with a private client cache per exact
// destination. No shared connection pool across rooms, or implicit redirects.
struct RangeSession {
    destination: Destination,
    target: PinnedTarget,
    needs_refresh: bool,
    deadline: Option<Instant>,
    transport: range_transport::Transport,
}

impl RangeSession {
    fn new(
        destination: Destination,
        url: Url,
        cancelled: &AtomicBool,
    ) -> Result<Self, DirectError> {
        Ok(Self {
            destination,
            target: destination.pin_cancellable(url, cancelled, None)?,
            needs_refresh: false,
            deadline: None,
            transport: range_transport::Transport::open(cancelled)?,
        })
    }

    fn fork(&self, cancelled: &AtomicBool) -> Result<Self, DirectError> {
        // No shared handle, no request until an independent pinned-destination
        // decision. Every worker owns one connection cache and deadline.
        if cancelled.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        remaining_budget(self.deadline)?;
        Ok(Self {
            destination: self.destination,
            target: self.target.clone(),
            needs_refresh: true,
            deadline: self.deadline,
            transport: range_transport::Transport::open(cancelled)?,
        })
    }

    fn retire_pool(&mut self) {
        self.transport.retire();
        self.needs_refresh = true;
    }

    fn activate(
        &mut self,
        url: Url,
        force: bool,
        cancelled: &AtomicBool,
    ) -> Result<(), DirectError> {
        // Both direct refreshes and HLS resource transitions must revalidate
        // the complete address set. Failed revalidation retires the pool.
        let target = match self
            .destination
            .pin_cancellable(url, cancelled, self.deadline)
        {
            Ok(target) => target,
            Err(error) => {
                self.retire_pool();
                return Err(error);
            }
        };
        self.adopt_pin(target, force, cancelled)?;
        self.needs_refresh = false;
        Ok(())
    }

    fn refresh(&mut self, force: bool, cancelled: &AtomicBool) -> Result<(), DirectError> {
        self.activate(self.target.url.clone(), force, cancelled)
    }

    fn adopt_pin(
        &mut self,
        target: PinnedTarget,
        force: bool,
        cancelled: &AtomicBool,
    ) -> Result<(), DirectError> {
        if cancelled.load(Ordering::Relaxed) {
            self.retire_pool();
            return Err(DirectError::Superseded);
        }
        if let Err(error) = remaining_budget(self.deadline) {
            self.retire_pool();
            return Err(error);
        }
        if force
            || target.url.origin() != self.target.url.origin()
            || target.addresses != self.target.addresses
        {
            if let Err(error) = self.transport.renew(cancelled) {
                self.retire_pool();
                return Err(error);
            }
        }
        self.target = target;
        Ok(())
    }

    fn request(
        &mut self,
        start: u64,
        end: u64,
        validator: Option<&str>,
        cancelled: &AtomicBool,
    ) -> Result<RangeResponse, DirectError> {
        if cancelled.load(Ordering::Relaxed) {
            self.retire_pool();
            return Err(DirectError::Superseded);
        }
        if self.needs_refresh {
            self.refresh(false, cancelled)?;
        }
        // The next request must always revalidate, even if this request fails
        // or the backend drops a retired/failed socket.
        self.needs_refresh = true;
        self.transport.request(
            &self.target,
            start,
            end,
            validator,
            cancelled,
            self.deadline,
        )
    }
}

fn media_type(response: &RangeResponse) -> Result<Option<DirectFormat>, DirectError> {
    let content_type = response
        .content_type
        .as_deref()
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match content_type.as_str() {
        "text/html" | "application/xhtml+xml" => Err(DirectError::Website),
        "application/vnd.apple.mpegurl"
        | "application/x-mpegurl"
        | "audio/mpegurl"
        | "audio/x-mpegurl" => Err(DirectError::Hls),
        "application/dash+xml" => Err(DirectError::Dash),
        "video/mp4" | "application/mp4" => Ok(Some(DirectFormat::Mp4)),
        "video/webm" => Ok(Some(DirectFormat::WebM)),
        "" | "application/octet-stream" | "binary/octet-stream" => Ok(None),
        _ => Err(DirectError::Unsupported),
    }
}

fn check_signature(bytes: &[u8]) -> Result<DirectFormat, DirectError> {
    let head = bytes.get(..bytes.len().min(512)).expect("bounded prefix");
    let text = String::from_utf8_lossy(head);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    if text.starts_with("#EXTM3U") {
        return Err(DirectError::Hls);
    }
    if text.contains("<MPD") {
        return Err(DirectError::Dash);
    }
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("<!doctype html") || lower.starts_with("<html") {
        return Err(DirectError::Website);
    }
    if let Some(header) = head.strip_prefix(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return webm_header(header)
            .then_some(DirectFormat::WebM)
            .ok_or(DirectError::Unsupported);
    }
    if bytes.get(4..8) != Some(b"ftyp") || bytes.len() < 16 {
        return Err(DirectError::Unsupported);
    }
    let box_len = u32::from_be_bytes(bytes[..4].try_into().expect("length verified")) as usize;
    if !(16..=bytes.len()).contains(&box_len) {
        return Err(DirectError::Unsupported);
    }
    Ok(DirectFormat::Mp4)
}

// EBML also starts non-WebM containers. Require the exact declared DocType
// of a finite EBML header, not a magic prefix or a substring inside a field.
fn webm_header(input: &[u8]) -> bool {
    fn take_vint(input: &mut &[u8], size: bool) -> Option<u64> {
        let first = *input.first()?;
        let width = first.leading_zeros() as usize + 1;
        let raw = input.get(..width)?;
        if width > if size { 8 } else { 4 } {
            return None;
        }
        let mut value = u64::from(if size {
            first & (0xff_u16 >> width) as u8
        } else {
            first
        });
        for byte in &raw[1..] {
            value = (value << 8) | u64::from(*byte);
        }
        if size && value == (1_u64 << (7 * width)) - 1 {
            return None;
        }
        *input = &input[width..];
        Some(value)
    }

    fn take_payload<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
        let len = take_vint(input, true)?;
        let len = usize::try_from(len).ok()?;
        let (data, tail) = input.split_at_checked(len)?;
        *input = tail;
        Some(data)
    }

    fn probe(mut input: &[u8]) -> Option<bool> {
        let mut header = take_payload(&mut input)?;
        let mut doc_type = None;
        while !header.is_empty() {
            let id = take_vint(&mut header, false)?;
            let payload = take_payload(&mut header)?;
            if id == 0x4282 {
                if doc_type.is_some() {
                    return Some(false);
                }
                doc_type = Some(payload);
            }
        }
        Some(doc_type == Some(b"webm"))
    }

    probe(input).unwrap_or(false)
}

fn normalize_status(response: &RangeResponse) -> Result<(), DirectError> {
    match response.status {
        206 => Ok(()),
        200 => {
            media_type(response)?;
            match check_signature(&response.bytes) {
                Err(error @ (DirectError::Hls | DirectError::Dash | DirectError::Website)) => {
                    Err(error)
                }
                _ => Err(DirectError::NotSeekable),
            }
        }
        401 | 403 | 404 | 410 => Err(DirectError::Expired),
        412 => Err(DirectError::Changed),
        408 | 429 | 500..=599 => Err(DirectError::Connection),
        _ => Err(DirectError::NotSeekable),
    }
}

fn valid_etag(tag: &str) -> bool {
    (2..=256).contains(&tag.len())
        && tag.starts_with('"')
        && tag.ends_with('"')
        && tag.as_bytes()[1..tag.len() - 1]
            .iter()
            .all(|b| (0x21..=0x7e).contains(b) && *b != b'"')
}

fn range_total(response: &RangeResponse, start: u64, end: u64) -> Result<u64, DirectError> {
    normalize_status(response)?;
    media_type(response)?;
    raw_range_total(response, start, end)
}
fn raw_range_total(response: &RangeResponse, start: u64, end: u64) -> Result<u64, DirectError> {
    if response.status != 206 {
        return Err(DirectError::NotSeekable);
    }
    if response
        .content_encoding
        .as_deref()
        .is_some_and(|v| !v.eq_ignore_ascii_case("identity"))
    {
        return Err(DirectError::Unsupported);
    }
    let value = response
        .content_range
        .as_deref()
        .and_then(|range| range.strip_prefix("bytes "))
        .ok_or(DirectError::NotSeekable)?;
    let (range, total) = value.split_once('/').ok_or(DirectError::NotSeekable)?;
    let total: u64 = total.parse().map_err(|_| DirectError::NotSeekable)?;
    if !(16..=MAX_MEDIA_LEN).contains(&total) || start >= total {
        return Err(DirectError::NotSeekable);
    }
    let expected_end = end.min(total - 1);
    let (got_start, got_end) = range.split_once('-').ok_or(DirectError::NotSeekable)?;
    if got_start.parse::<u64>() != Ok(start)
        || got_end.parse::<u64>() != Ok(expected_end)
        || (expected_end + 1 - start) as usize != response.bytes.len()
    {
        #[cfg(test)]
        eprintln!("P1 different content range at {start}-{end}: declared {got_start}-{got_end}/{total}; received {}", response.bytes.len());
        return Err(DirectError::Connection);
    }
    Ok(total)
}

type RangeCache = VecDeque<(u64, Arc<[u8]>)>;

pub struct DirectMedia {
    hls: Option<hls::Source>,
    format: DirectFormat,
    session: Mutex<RangeSession>,
    etag: String,
    length: u64,
    fingerprint: String,
    exact_blocks: Option<Vec<[u8; 32]>>,
    cache: Mutex<RangeCache>,
    failure: Mutex<Option<DirectError>>,
}

impl DirectMedia {
    #[cfg(test)]
    pub fn probe(raw: &str, route: Destination) -> Result<Arc<Self>, DirectError> {
        Self::probe_cancellable(raw, route, None, &AtomicBool::new(false))
    }

    #[cfg(test)]
    pub fn probe_cancellable(
        raw: &str,
        route: Destination,
        expected_digest: Option<&str>,
        cancelled: &AtomicBool,
    ) -> Result<Arc<Self>, DirectError> {
        Self::probe_reporting(raw, route, expected_digest, cancelled, |_| {})
    }

    pub fn probe_reporting(
        raw: &str,
        route: Destination,
        expected_digest: Option<&str>,
        cancelled: &AtomicBool,
        mut report: impl FnMut(ExactProgress),
    ) -> Result<Arc<Self>, DirectError> {
        let probing = Instant::now();
        if cancelled.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        let mut url = parse_user_url(raw)?;
        let supplied = match url.fragment() {
            Some(part)
                if part
                    .get(..6)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("sha256")) =>
            {
                let (name, value) = part.split_once('=').ok_or(DirectError::InvalidDigest)?;
                if !name.eq_ignore_ascii_case("sha256") {
                    return Err(DirectError::InvalidDigest);
                }
                Some(value)
            }
            _ => None,
        };
        let normalize_digest = |value: &str| {
            valid_fingerprint(value)
                .then(|| value.to_ascii_lowercase())
                .ok_or(DirectError::InvalidDigest)
        };
        let announced = supplied.map(normalize_digest).transpose()?;
        let expected = expected_digest.map(normalize_digest).transpose()?;
        if announced
            .as_ref()
            .zip(expected.as_ref())
            .is_some_and(|(a, b)| a != b)
        {
            return Err(DirectError::DigestMismatch);
        }
        let expected = expected.or(announced);
        url.set_fragment(None);
        let (mut session, response) = (0..=REDIRECTS)
            .find_map(|hop| {
                let mut session = match RangeSession::new(route, url.clone(), cancelled) {
                    Ok(session) => session,
                    Err(error) => return Some(Err(error)),
                };
                let response = match session.request(0, SAMPLE - 1, None, cancelled) {
                    Ok(response) => response,
                    Err(error) => return Some(Err(error)),
                };
                if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
                    if hop == REDIRECTS {
                        return Some(Err(DirectError::Restricted));
                    }
                    let Some(next) = response
                        .location
                        .as_deref()
                        .and_then(|v| session.target.url.join(v).ok())
                    else {
                        return Some(Err(DirectError::Invalid));
                    };
                    if session.target.url.scheme() == "https" && next.scheme() != "https" {
                        return Some(Err(DirectError::Restricted));
                    }
                    url = next;
                    None
                } else {
                    Some(Ok((session, response)))
                }
            })
            .ok_or(DirectError::Restricted)??;
        // A mislabeled HTML/provider page is never promoted to native source.
        let declared = media_type(&response);
        let signature = check_signature(&response.bytes);
        if declared == Err(DirectError::Hls) || signature == Err(DirectError::Hls) {
            if expected.is_some() && matches!(response.status, 200 | 206) {
                return Err(DirectError::PlaylistDigest);
            }
            normalize_status(&response)?;
            let plain = response
                .content_type
                .as_deref()
                .unwrap_or("")
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("text/plain");
            if !matches!(declared, Err(DirectError::Hls) | Ok(None)) && !plain {
                return Err(declared.err().unwrap_or(DirectError::Unsupported));
            }
            if !cfg!(all(feature = "mpv", target_os = "macos")) {
                return Err(DirectError::Hls);
            }
            return hls::Source::load(session, response, cancelled, &mut report);
        }
        normalize_status(&response)?;
        let declared = declared?;
        let format = signature?;
        if declared.is_some_and(|declared| declared != format) {
            return Err(DirectError::Unsupported);
        }
        let length = range_total(&response, 0, SAMPLE - 1)?;
        let etag = response
            .etag
            .as_deref()
            .filter(|tag| valid_etag(tag))
            .ok_or(DirectError::NotSeekable)?
            .to_owned();

        let mut cache = RangeCache::new();
        let (fingerprint, exact_blocks) = if let Some(expected) = expected {
            // Explicit whole-file verification only. Never trust a digest
            // advertised by the fetched origin itself. A bounded sequential
            // pass uses normal validated ranges and keeps only four blocks
            // plus 32 digest bytes per 1 MiB block (at most 1 MiB of hashes).
            let scan = Instant::now();
            let until = scan + EXACT_VERIFY_BUDGET;
            session.deadline = Some(until);
            report(exact_progress(
                length,
                0,
                response.bytes.len() as u64,
                probing.elapsed().as_millis() as u64,
            ));
            let mut last_report = scan;
            let mut hash = Sha256::new();
            let mut blocks = Vec::with_capacity(length.div_ceil(BLOCK) as usize);
            for offset in (0..length).step_by(BLOCK as usize) {
                if cancelled.load(Ordering::Relaxed) {
                    return Err(DirectError::Superseded);
                }
                if std::time::Instant::now() >= until {
                    return Err(DirectError::VerificationTimeout);
                }
                let bytes = checked_range(
                    &mut session,
                    &etag,
                    length,
                    offset,
                    (offset + BLOCK - 1).min(length - 1),
                    cancelled,
                )?;
                if offset == 0 && !bytes.starts_with(&response.bytes) {
                    return Err(DirectError::Changed);
                }
                hash.update(&bytes);
                let checked = offset + bytes.len() as u64;
                if checked == length || last_report.elapsed() >= Duration::from_millis(250) {
                    report(exact_progress(
                        length,
                        checked,
                        checked,
                        scan.elapsed().as_millis() as u64,
                    ));
                    last_report = Instant::now();
                }
                blocks.push(Sha256::digest(&bytes).into());
                cache.push_front((offset, bytes.into()));
                cache.truncate(CACHE_BLOCKS);
            }
            if std::time::Instant::now() >= until {
                return Err(DirectError::VerificationTimeout);
            }
            session.deadline = None;
            let actual = format!("{:x}", hash.finalize());
            if actual != expected {
                return Err(DirectError::DigestMismatch);
            }
            (actual, Some(blocks))
        } else {
            // Independently resolve successive partitions of the object, even on
            // another URL/CDN. HTTP etags are per origin, never the cross-peer ID.
            // Include the tail for end indexes and retain the historical sampled MP4 v1 identity
            // for existing rooms and saved entries. A WebM-only peer vote is v2.
            let mut hasher = Sha256::new();
            match format {
                DirectFormat::Mp4 => hasher.update(b"Movie Party independent MP4 identity v1"),
                DirectFormat::WebM => hasher.update(b"Movie Party independent WebM identity v2"),
            }
            hasher.update(length.to_be_bytes());
            let windows = [
                0,
                length.saturating_sub(SAMPLE) / 4,
                length.saturating_sub(SAMPLE) / 2,
                length.saturating_sub(SAMPLE) / 4 * 3,
                length.saturating_sub(SAMPLE),
            ];
            for (index, start) in windows.into_iter().enumerate() {
                let end = (start + SAMPLE - 1).min(length - 1);
                if index > 0 && start == windows[index - 1] {
                    continue;
                }
                let bytes = if start == 0 {
                    response.bytes.clone()
                } else {
                    checked_range(&mut session, &etag, length, start, end, cancelled)?
                };
                hasher.update(start.to_be_bytes());
                hasher.update(bytes);
            }
            (format!("{:x}", hasher.finalize()), None)
        };
        // No origin label/path/headers in room metadata or diagnostics.
        Ok(Arc::new(Self {
            hls: None,
            format,
            session: Mutex::new(session),
            etag,
            length,
            fingerprint,
            exact_blocks,
            cache: Mutex::new(cache),
            failure: Mutex::new(None),
        }))
    }

    pub(crate) fn is_hls(&self) -> bool {
        self.hls.is_some()
    }
    /// Local-only exact final fragment start from the admitted rational video
    /// index. Not a sampled fingerprint, clock projection or new peer field.
    pub(crate) fn hls_tail_start_seconds(&self) -> Option<f64> {
        self.hls
            .as_ref()
            .filter(|h| h.tail_start_ticks > 0 && h.video_scale > 0)
            .map(|h| h.tail_start_ticks as f64 / f64::from(h.video_scale))
    }
    #[cfg(feature = "mpv")]
    pub(crate) fn hls_master_audio_rate(&self) -> Option<u32> {
        self.hls.as_ref().and_then(|h| h.master_audio_rate())
    }

    #[cfg(feature = "mpv")]
    pub(crate) fn hls_master_runtime_path(
        &self,
    ) -> Result<Option<std::path::PathBuf>, DirectError> {
        self.hls
            .as_ref()
            .map_or(Ok(None), |h| h.master_runtime_path())
    }
    #[cfg(feature = "mpv")]
    pub(crate) fn verify_hls_master_runtime_symbol(
        &self,
        symbol: *const std::ffi::c_void,
    ) -> Result<(), DirectError> {
        if let Some(h) = &self.hls {
            h.verify_master_runtime_symbol(symbol)?;
        }
        Ok(())
    }
    #[cfg(feature = "mpv")]
    pub(crate) fn prove_hls_master_audio_cached(
        &self,
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Result<(), DirectError> {
        let check = || {
            if cancel.load(Ordering::Relaxed) {
                return Err(DirectError::Superseded);
            }
            if let Some(error) = self.failure() {
                return Err(error);
            }
            if Instant::now() >= deadline {
                return Err(DirectError::NotSeekable);
            }
            Ok(())
        };
        check()?;
        let hls = self
            .hls
            .as_ref()
            .filter(|h| h.master_audio_rate().is_some())
            .ok_or(DirectError::Unsupported)?;
        let raw = {
            let cache = self.cache.lock().map_err(|_| DirectError::Connection)?;
            hls.master_cached_sample(&cache)?
                .ok_or(DirectError::Unsupported)?
        };
        check()?;
        // No read(), no cache miss/fetch, no room/player command. Decode
        // only these immutable selected bytes from this exact current lease.
        let proof = hls.prove_master_sample(&raw, cancel, deadline);
        check()?;
        proof
    }

    #[cfg(any(feature = "mpv", test))]
    pub(crate) fn hls_render_dimensions(&self) -> Option<(usize, usize)> {
        self.hls
            .as_ref()
            .map(|h| (h.video_dimensions.0 as usize, h.video_dimensions.1 as usize))
    }

    #[cfg(any(feature = "mpv", test))]
    pub(crate) fn reject_hls_geometry(&self) {
        if self.is_hls() {
            let mut failure = self.failure.lock().unwrap_or_else(|p| p.into_inner());
            if failure.is_none() {
                *failure = Some(DirectError::HlsGeometry);
            }
        }
    }

    pub(crate) fn timeline_matches(&self, duration: u64) -> bool {
        self.hls
            .as_ref()
            .is_none_or(|h| h.duration_ms.abs_diff(duration) <= 150)
    }
    pub fn identity(&self, duration_ms: u64) -> DirectIdentity {
        DirectIdentity {
            version: self.hls.as_ref().map_or_else(
                || self.format.version(self.exact_blocks.is_some()),
                |h| h.version,
            ),
            fingerprint: self.fingerprint.clone(),
            byte_length: self.length,
            duration_ms,
        }
    }

    #[cfg(any(feature = "mpv", test))]
    pub(crate) fn format(&self) -> DirectFormat {
        self.format
    }

    /// The cache contains unique, validated, block-aligned ranges of this one immutable source.
    /// This is evidence about real resident bytes, not an estimate of decoder headroom.
    pub(crate) fn completely_cached(&self) -> bool {
        if self.length == 0 || self.length > BLOCK * CACHE_BLOCKS as u64 {
            return false;
        }
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut offset = 0;
        while offset < self.length {
            let Ok((start, end)) = self.block_bounds(offset) else {
                return false;
            };
            if !cache
                .iter()
                .any(|(a, data)| *a == start && data.len() as u64 == end - start + 1)
            {
                return false;
            }
            offset = end + 1;
        }
        true
    }
    fn block_bounds(&self, offset: u64) -> Result<(u64, u64), DirectError> {
        if let Some(h) = &self.hls {
            return h.bounds(offset);
        }
        let a = offset / BLOCK * BLOCK;
        Ok((a, (a + BLOCK - 1).min(self.length - 1)))
    }
    pub fn length(&self) -> u64 {
        self.length
    }

    pub fn failure(&self) -> Option<DirectError> {
        *self.failure.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn read(
        &self,
        offset: u64,
        buffer: &mut [u8],
        cancelled: &AtomicBool,
    ) -> Result<usize, DirectError> {
        if let Some(error) = self.failure() {
            return Err(error);
        }
        if cancelled.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        if offset >= self.length || buffer.is_empty() {
            return Ok(0);
        }
        let (start, end) = self.block_bounds(offset)?;
        let data = match self.cached_block(start) {
            Some(data) => data,
            None => {
                // Bound concurrent fetches and coalesce simultaneous misses
                // for the same block. No background prefetch or queue; a
                // waiting demux caller can always cancel.
                let wait = std::time::Instant::now();
                let mut session = loop {
                    if cancelled.load(Ordering::Relaxed) {
                        return Err(DirectError::Superseded);
                    }
                    match self.session.try_lock() {
                        Ok(session) => break session,
                        Err(std::sync::TryLockError::Poisoned(_)) => {
                            return Err(DirectError::Connection)
                        }
                        Err(std::sync::TryLockError::WouldBlock) => {
                            if wait.elapsed() > std::time::Duration::from_secs(15) {
                                return Err(DirectError::Connection);
                            }
                            std::thread::sleep(std::time::Duration::from_millis(8));
                        }
                    }
                };
                if let Some(error) = self.failure() {
                    return Err(error);
                }
                if let Some(data) = self.cached_block(start) {
                    data
                } else {
                    let get = |s: &mut RangeSession| match &self.hls {
                        Some(h) => h.block(s, start, end, cancelled),
                        None => checked_range(s, &self.etag, self.length, start, end, cancelled),
                    };
                    let mut result = get(&mut session);
                    if result == Err(DirectError::Connection) && !cancelled.load(Ordering::Relaxed)
                    {
                        // Retry only once, on a fresh pool and fully validated
                        // DNS result. The immutable ETag/range must still match.
                        result = session
                            .refresh(true, cancelled)
                            .and_then(|()| get(&mut session));
                    }
                    if cancelled.load(Ordering::Relaxed) {
                        return Err(DirectError::Superseded);
                    }
                    let bytes = match result {
                        Ok(bytes) => bytes,
                        Err(DirectError::Superseded) => return Err(DirectError::Superseded),
                        Err(error) => {
                            *self.failure.lock().unwrap_or_else(|p| p.into_inner()) = Some(error);
                            return Err(error);
                        }
                    };
                    if let Some(blocks) = &self.exact_blocks {
                        let got: [u8; 32] = Sha256::digest(&bytes).into();
                        if blocks.get((start / BLOCK) as usize) != Some(&got) {
                            *self.failure.lock().unwrap_or_else(|p| p.into_inner()) =
                                Some(DirectError::Changed);
                            return Err(DirectError::Changed);
                        }
                    }
                    let data: Arc<[u8]> = bytes.into();
                    let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
                    cache.push_front((start, data.clone()));
                    cache.truncate(CACHE_BLOCKS);
                    data
                }
            }
        };
        if cancelled.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        if let Some(error) = self.failure() {
            return Err(error);
        }
        let within = (offset - start) as usize;
        let visible = (data.len() - within).min(buffer.len());
        buffer[..visible].copy_from_slice(&data[within..within + visible]);
        Ok(visible)
    }
    fn cached_block(&self, start: u64) -> Option<Arc<[u8]>> {
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        cache
            .iter()
            .position(|(index, _)| *index == start)
            .map(|position| {
                let item = cache.remove(position).expect("found cache element");
                let data = item.1.clone();
                cache.push_front(item);
                data
            })
    }
}

fn checked_range(
    session: &mut RangeSession,
    etag: &str,
    length: u64,
    start: u64,
    end: u64,
    cancelled: &AtomicBool,
) -> Result<Vec<u8>, DirectError> {
    let response = session.request(start, end, Some(etag), cancelled)?;
    if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
        return Err(DirectError::Changed);
    }
    let total = range_total(&response, start, end)?;
    if total != length || response.etag.as_deref() != Some(etag) {
        return Err(DirectError::Changed);
    }
    Ok(response.bytes)
}

#[cfg(test)]
mod direct_format_tests {
    use super::*;

    #[test]
    fn webm_requires_a_complete_unique_doctype() {
        let ebml = [0x1a, 0x45, 0xdf, 0xa3];
        let cases: &[(&[u8], bool)] = &[
            (b"\x87\x42\x82\x84webm", true),
            (b"\x8b\x42\x82\x88matroska", false),
            (b"\x86\xec\x84webm", false), // bytes inside a Void, not a DocType
            (b"\x8e\x42\x82\x84webm\x42\x82\x84webm", false),
            (b"\x87\x42\x82\x84web", false),
            (b"\xff\x42\x82\x84webm", false), // unknown-size header
            (b"\x82\x42\x82", false),
            (b"\x83\x42\x82\x00", false),
        ];
        for (suffix, expected) in cases {
            let bytes = [ebml.as_slice(), suffix].concat();
            assert_eq!(
                check_signature(&bytes) == Ok(DirectFormat::WebM),
                *expected,
                "{suffix:?}"
            );
        }
    }
}

#[cfg(all(
    test,
    any(
        target_os = "macos",
        all(target_os = "windows", feature = "w2-windows-native-candidate")
    )
))]
mod m37a_transport_tests {
    use super::*;
    use std::{
        io::Write,
        net::{SocketAddr, TcpListener},
        thread,
        time::Duration,
    };

    #[test]
    fn m37a_all_address_validation_and_changed_pin_retires_pool() {
        let route = Destination::default();
        let url = parse_user_url("https://origin.example.test/media.mp4").unwrap();
        let v4 = "8.8.4.4".parse::<IpAddr>().unwrap();
        let v6 = "2606:4700:4700::1111".parse::<IpAddr>().unwrap();
        // No network is contacted: deterministic resolver outcomes
        // stand in for DNS changing addresses between requests.
        let initial = route
            .pin_resolving(url.clone(), |_, _| Ok(vec![v6, v4, v4]))
            .unwrap();
        assert_eq!(initial.selected_address().unwrap(), v4);
        let same = route
            .pin_resolving(url.clone(), |_, _| Ok(vec![v4, v6]))
            .unwrap();
        assert!(initial == same);
        assert_eq!(
            route
                .pin_resolving(url.clone(), |_, _| Ok(vec![
                    v4,
                    "127.0.0.1".parse().unwrap()
                ]))
                .err(),
            Some(DirectError::Restricted)
        );
        let replace = route.pin_resolving(url, |_, _| Ok(vec![v6])).unwrap();
        assert_eq!(replace.selected_address().unwrap(), v6);
        let mut session = RangeSession {
            destination: route,
            target: initial,
            needs_refresh: true,
            deadline: None,
            transport: range_transport::Transport::open(&AtomicBool::new(false)).unwrap(),
        };
        let first = session.transport.marker();
        session
            .adopt_pin(same, false, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(session.transport.marker(), first);
        session
            .adopt_pin(replace, false, &AtomicBool::new(false))
            .unwrap();
        let second = session.transport.marker();
        assert_ne!(
            second, first,
            "new validated IP set must retire socket and DNS cache"
        );
        let target = PinnedTarget {
            url: session.target.url.clone(),
            addresses: session.target.addresses.clone(),
        };
        session
            .adopt_pin(target, true, &AtomicBool::new(false))
            .unwrap();
        assert_ne!(
            session.transport.marker(),
            second,
            "bounded retry must begin with a fresh handle"
        );
    }

    fn one_response(address: &str, response: Vec<u8>) -> (SocketAddr, thread::JoinHandle<()>) {
        let listener = TcpListener::bind(address).unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let worker = thread::spawn(move || {
            let until = std::time::Instant::now() + Duration::from_secs(8);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < until =>
                    {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("owned fixture accept: {e}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut input = BufReader::new(socket.try_clone().unwrap());
            let mut line = String::new();
            loop {
                line.clear();
                if input.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let _ = socket.write_all(&response);
        });
        (address, worker)
    }

    fn local_client(addr: SocketAddr) -> (macos_http::Client, PinnedTarget) {
        // Compile-only test seam constructs the vetted target itself. The
        // production Destination gate still refuses every loopback address.
        let target = PinnedTarget {
            url: Url::parse(&format!(
                "http://origin.example.test:{}/synthetic",
                addr.port()
            ))
            .unwrap(),
            addresses: vec![addr.ip()],
        };
        (macos_http::Client::new().unwrap(), target)
    }

    /// Start the cancellation clock only after the native request has actually
    /// reached our owned origin. Never count a fixture-startup stall as a
    /// fast cancellation, and never send a response that could wake libcurl.
    #[test]
    fn w2_idle_mac_transport_retires_after_actual_request_without_network_progress() {
        use std::io::{BufRead, BufReader};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let (mut client, target) = local_client(listener.local_addr().unwrap());
        let cancel = AtomicBool::new(false);
        thread::scope(|scope| {
            let request = scope.spawn(|| client.request(&target, 0, 15, None, &cancel));
            let until = Instant::now() + Duration::from_secs(5);
            let socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < until =>
                    {
                        thread::sleep(Duration::from_millis(5));
                    }
                    other => panic!("owned origin did not receive a connection: {other:?}"),
                }
            };
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("GET /synthetic HTTP/1.1"));
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(20));
            let retired = Instant::now();
            cancel.store(true, Ordering::Relaxed);
            let error = request.join().unwrap().err();
            let elapsed = retired.elapsed();
            eprintln!("W2 idle origin cancel-to-return: {elapsed:?}, result={error:?}");
            assert_eq!(error, Some(DirectError::Superseded));
            assert!(
                elapsed < Duration::from_millis(500),
                "idle cancellation: {elapsed:?}"
            );
            drop(socket);
        });
    }

    #[test]
    fn m37a_actual_native_pinned_ipv4_and_ipv6_and_http_limits() {
        let body = b"0123456789abcdef";
        let response = [b"HTTP/1.1 206 Partial Content\r\nContent-Length: 16\r\nContent-Range: bytes 0-15/16\r\nETag: \"fixed\"\r\nConnection: close\r\n\r\n".as_slice(), body].concat();
        for binding in ["127.0.0.1:0", "[::1]:0"] {
            let (addr, server) = one_response(binding, response.clone());
            let (mut client, target) = local_client(addr);
            let result = client
                .request(&target, 0, 15, None, &AtomicBool::new(false))
                .unwrap_or_else(|err| panic!("owned pinned {binding}: {err:?}"));
            assert_eq!(range_total(&result, 0, 15).unwrap(), 16);
            assert_eq!(result.bytes, body);
            server.join().unwrap();
        }
        let mut huge = b"HTTP/1.1 206 Partial Content\r\nX-Oversized: ".to_vec();
        huge.extend(std::iter::repeat_n(b'x', MAX_HEADER + 1));
        huge.extend_from_slice(b"\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx");
        let cases = [
            (huge, DirectError::Unsupported),
            ([
                b"HTTP/1.1 206 Partial Content\r\nContent-Length: 1024\r\nContent-Range: bytes 0-15/16\r\nETag: \"fixed\"\r\nConnection: close\r\n\r\n".as_slice(),
                vec![b'x';1024].as_slice()
            ].concat(), DirectError::Unsupported),
            (b"HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\nETag: \"one\"\r\nETag: \"two\"\r\nConnection: close\r\n\r\nx".to_vec(), DirectError::Unsupported),
        ];
        for (response, error) in cases {
            let (addr, server) = one_response("127.0.0.1:0", response);
            let (mut client, target) = local_client(addr);
            assert_eq!(
                client
                    .request(&target, 0, 15, None, &AtomicBool::new(false))
                    .err(),
                Some(error)
            );
            server.join().unwrap();
        }
        let (addr, server) = one_response("127.0.0.1:0", [
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2048\r\nConnection: close\r\n\r\n".as_slice(),
            vec![b'x';2048].as_slice()
        ].concat());
        let (mut client, target) = local_client(addr);
        let reply = client
            .request(&target, 0, 15, None, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(reply.bytes.len(), 512);
        assert_eq!(normalize_status(&reply), Err(DirectError::Website));
        server.join().unwrap();
    }

    #[test]
    fn m37a_native_tls_refuses_untrusted_owned_certificate() {
        // Ordinary local negative TLS verification. No system certificate or
        // trust setting is installed/changed and no external server is read.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let cert = rcgen::generate_simple_self_signed(vec!["origin.example.test".into()]).unwrap();
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.cert.der().clone()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der())
                    .into(),
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let worker = thread::spawn(move || {
            let until = std::time::Instant::now() + Duration::from_secs(8);
            let mut stream = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < until =>
                    {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("owned TLS fixture accept: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut connection = rustls::ServerConnection::new(Arc::new(config)).unwrap();
            let result = connection.complete_io(&mut stream);
            assert!(
                result.is_err() || connection.is_handshaking(),
                "untrusted certificate must not establish an application session"
            );
        });
        let (mut client, mut target) = local_client(addr);
        target.url.set_scheme("https").unwrap();
        assert_eq!(
            client
                .request(&target, 0, 15, None, &AtomicBool::new(false))
                .err(),
            Some(DirectError::Connection)
        );
        worker.join().unwrap();
    }

    #[test]
    fn m37a_initial_redirects_remain_explicitly_validated() {
        // The server can suggest a URL, but production policy will reject it
        // without dereferencing. The owned fixture permits only its one port.
        let (addr, worker) = one_response("127.0.0.1:0", b"HTTP/1.1 302 Found\r\nLocation: file:///synthetic.mp4\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec());
        let url = format!("http://{addr}/redirect");
        assert_eq!(
            DirectMedia::probe(&url, Destination::fixture(addr)).err(),
            Some(DirectError::Restricted)
        );
        worker.join().unwrap();
    }
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) mod fixtures {
    use super::*;
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    pub struct Origin {
        pub address: SocketAddr,
        stop: Arc<AtomicBool>,
        calls: Arc<AtomicUsize>,
        connections: Arc<AtomicUsize>,
        pub first_block: Arc<AtomicUsize>,
        worker: Option<std::thread::JoinHandle<()>>,
    }

    impl Origin {
        pub const CLIP: &'static [u8] =
            include_bytes!("../../tests/fixtures/movie_party_test_with_audio_320x240.mp4");

        // Original synthetic checkerboard frames and Opus silence, 320×240,
        // four seconds, with one cue per second; no third-party media.
        pub const WEBM: &'static [u8] =
            include_bytes!("../../tests/fixtures/movie_party_test_with_audio_320x240.webm");

        pub fn start(bytes: Vec<u8>, etag: &'static str, slow_retry: bool) -> Self {
            Self::with_reuse(bytes, etag, slow_retry, false)
        }
        pub fn with_reuse(
            bytes: Vec<u8>,
            etag: &'static str,
            slow_retry: bool,
            reuse: bool,
        ) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("owned origin");
            let address = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let calls = Arc::new(AtomicUsize::new(0));
            let first_block = Arc::new(AtomicUsize::new(0));
            let stop_worker = stop.clone();
            let calls_worker = calls.clone();
            let connections = Arc::new(AtomicUsize::new(0));
            let tcp = connections.clone();
            let blocks_worker = first_block.clone();
            let worker = std::thread::spawn(move || {
                let bytes = Arc::new(bytes);
                let mut children: Vec<std::thread::JoinHandle<()>> = Vec::new();
                while !stop_worker.load(Ordering::Relaxed) {
                    let mut i = 0;
                    while i < children.len() {
                        if children[i].is_finished() {
                            children.swap_remove(i).join().unwrap();
                        } else {
                            i += 1;
                        }
                    }
                    match listener.accept() {
                        Ok((socket, _)) => {
                            tcp.fetch_add(1, Ordering::Relaxed);
                            // The owned fixture permits bounded simultaneous
                            // reusable connections for the W2 real index pool;
                            // single-request fault fixtures remain serial.
                            if reuse {
                                assert!(children.len() < 16);
                                let bytes = bytes.clone();
                                let blocks = blocks_worker.clone();
                                let calls = calls_worker.clone();
                                children.push(std::thread::spawn(move || {
                                    let _ = respond(
                                        socket, &bytes, etag, slow_retry, &blocks, &calls, true,
                                    );
                                }));
                            } else {
                                let _ = respond(
                                    socket,
                                    &bytes,
                                    etag,
                                    slow_retry,
                                    &blocks_worker,
                                    &calls_worker,
                                    false,
                                );
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(3));
                        }
                        Err(error) => panic!("fixture listener: {error}"),
                    }
                }
                for child in children {
                    child.join().unwrap();
                }
            });
            Self {
                address,
                stop,
                calls,
                connections,
                first_block,
                worker: Some(worker),
            }
        }

        pub fn url(&self, name: &str) -> String {
            format!("http://{}{name}", self.address)
        }
        pub fn route(&self) -> Destination {
            Destination::fixture(self.address)
        }
        pub fn connections(&self) -> usize {
            self.connections.load(Ordering::Relaxed)
        }
        pub fn calls(&self) -> usize {
            self.calls.load(Ordering::Relaxed)
        }
    }

    impl Drop for Origin {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            self.worker.take().unwrap().join().unwrap();
        }
    }

    // Long fixture is built from the repository's owned AVC/AAC test fragment.
    // Change only container sequence/clock fields. No third-party media or
    // downloaded video. All bytes and ranges remain on the synthetic origin.
    pub(super) fn long_hls_init(drift: bool) -> Vec<u8> {
        let mut b = include_bytes!("../../tests/fixtures/hls-clear/av/init.mp4").to_vec();
        let mdhd = b.windows(4).position(|v| v == b"mdhd").unwrap();
        let scale = mdhd + 16;
        assert_eq!(&b[scale..scale + 4], &600u32.to_be_bytes());
        if !drift {
            b[scale..scale + 4].copy_from_slice(&601u32.to_be_bytes());
        }
        b
    }
    pub(super) fn long_hls_part(i: u32, nonzero: bool) -> Vec<u8> {
        let mut b = include_bytes!("../../tests/fixtures/hls-clear/av/part-0.m4s").to_vec();
        let mfhd = b.windows(4).position(|v| v == b"mfhd").unwrap();
        let positions = b
            .windows(4)
            .enumerate()
            .filter_map(|(n, k)| (k == b"tfdt").then_some(n))
            .collect::<Vec<_>>();
        assert_eq!(positions.len(), 2);
        let (video, audio) = (positions[0], positions[1]);
        assert_eq!(&b[video + 4..video + 8], &[1, 0, 0, 0]);
        assert_eq!(&b[audio + 4..audio + 8], &[0, 0, 0, 0]);
        b[mfhd + 8..mfhd + 12].copy_from_slice(&(i + 1).to_be_bytes());
        let index = i + u32::from(nonzero);
        b[video + 8..video + 16].copy_from_slice(&(600 * u64::from(index)).to_be_bytes());
        b[audio + 8..audio + 12].copy_from_slice(&(43 * 1024 * index).to_be_bytes());
        b
    }
    fn long_hls_object(path: &str) -> Option<(&'static str, Vec<u8>)> {
        let (profile, object) = path.strip_prefix("/long-")?.split_once('/')?;
        let (drift, nonzero) = (profile == "drift", profile == "nonzero");
        if object == "clip.m3u8" {
            let mut playlist=String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:1\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-MAP:URI=\"init.mp4\"\n");
            for i in 0..256u32 {
                playlist.push_str(&format!(
                    "#EXTINF:{},\npart-{i}.m4s\n",
                    if drift { "1.000" } else { "0.998" }
                ));
            }
            playlist.push_str("#EXT-X-ENDLIST\n");
            return Some(("application/vnd.apple.mpegurl", playlist.into_bytes()));
        }
        if object == "init.mp4" {
            return Some(("video/mp4", long_hls_init(drift)));
        }
        let i = object
            .strip_prefix("part-")?
            .strip_suffix(".m4s")?
            .parse::<u32>()
            .ok()?;
        if i >= 256 {
            return None;
        }
        Some(("video/iso.segment", long_hls_part(i, nonzero)))
    }

    fn respond(
        mut socket: TcpStream,
        clip: &[u8],
        etag: &str,
        slow_retry: bool,
        blocks: &AtomicUsize,
        calls: &AtomicUsize,
        reuse: bool,
    ) -> std::io::Result<()> {
        // Darwin inherits the acceptor's nonblocking flag. The tiny
        // synthetic origin uses blocking bounded writes before closing.
        socket.set_nonblocking(false)?;
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        socket.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut request = BufReader::new(socket.try_clone()?);
        loop {
            let mut line = String::new();
            if request.read_line(&mut line)? == 0 {
                return Ok(());
            }
            calls.fetch_add(1, Ordering::Relaxed);
            let path = line
                .split_ascii_whitespace()
                .nth(1)
                .unwrap_or("")
                .to_string();
            let mut range = None;
            let mut condition = None;
            loop {
                line.clear();
                if request.read_line(&mut line)? == 0 || line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("Range") {
                        range = value
                            .trim()
                            .strip_prefix("bytes=")
                            .and_then(|v| v.split_once('-'))
                            .and_then(|(a, b)| {
                                a.parse::<usize>().ok().zip(b.parse::<usize>().ok())
                            });
                    } else if name.eq_ignore_ascii_case("If-Match") {
                        condition = Some(value.trim().to_owned());
                    }
                }
            }
            if path == "/long-late/part-255.m4s" && condition.is_some() {
                return socket.write_all(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
            let long = long_hls_object(&path);
            let (typ, body): (&str, &[u8]) = match path.as_str() {
            _ if long.is_some() => {let (typ,buf)=long.as_ref().unwrap();(*typ,buf.as_slice())},
            "/redirect" => return socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            "/redirect-to-page" => return socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /page.mp4\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            "/redirect-to-blocked" => return socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: https://cinejoy.pk/synthetic.mp4\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            "/exp" => return socket.write_all(b"HTTP/1.1 410 Gone\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            "/hls" => ("application/vnd.apple.mpegurl", b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\nsegment.mp4\n#EXT-X-ENDLIST"),
            "/wrong-claimed-page" => ("text/html",clip),
            "/again.m3u8" => ("application/vnd.apple.mpegurl", clip),
            "/another-init" => return socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /init.mp4\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            "/same-tag" if condition.is_some() => ("video/iso.segment",clip),
            "/same-tag" => ("video/iso.segment",include_bytes!("../../tests/fixtures/hls-clear/part-0.m4s")),
            "/same-tag.m3u8" => ("application/vnd.apple.mpegurl",b"#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:1\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:1,\nsame-tag\n#EXT-X-ENDLIST\n"),
            "/changed-part" if condition.is_some() => return socket.write_all(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            "/changed-part" => ("video/iso.segment",include_bytes!("../../tests/fixtures/hls-clear/part-0.m4s")),
            "/av/clip.m3u8" => ("application/vnd.apple.mpegurl",include_bytes!("../../tests/fixtures/hls-clear/av/clip.m3u8")),
            "/av/init.mp4" => ("video/mp4",include_bytes!("../../tests/fixtures/hls-clear/av/init.mp4")),
            "/av/part-0.m4s" => ("video/iso.segment",include_bytes!("../../tests/fixtures/hls-clear/av/part-0.m4s")),
            "/av/part-1.m4s" => ("video/iso.segment",include_bytes!("../../tests/fixtures/hls-clear/av/part-1.m4s")),
            "/av/part-2.m4s" => ("video/iso.segment",include_bytes!("../../tests/fixtures/hls-clear/av/part-2.m4s")),
            "/clip.m3u8" => ("application/vnd.apple.mpegurl",include_bytes!("../../tests/fixtures/hls-clear/clip.m3u8")),
            "/init.mp4" => ("video/mp4",include_bytes!("../../tests/fixtures/hls-clear/init.mp4")),
            "/part-0.m4s" => ("video/iso.segment",include_bytes!("../../tests/fixtures/hls-clear/part-0.m4s")),
            "/part-1.m4s" => ("video/iso.segment",include_bytes!("../../tests/fixtures/hls-clear/part-1.m4s")),
            "/part-2.m4s" => ("video/iso.segment",include_bytes!("../../tests/fixtures/hls-clear/part-2.m4s")),
            "/part-3.m4s" => ("video/iso.segment",include_bytes!("../../tests/fixtures/hls-clear/part-3.m4s")),
            "/part-4.m4s" => ("video/iso.segment",include_bytes!("../../tests/fixtures/hls-clear/part-4.m4s")),
            "/part-5.m4s" => ("video/iso.segment",include_bytes!("../../tests/fixtures/hls-clear/part-5.m4s")),
            "/dash" => ("application/dash+xml", b"<MPD type=\"static\"><Period duration=\"PT2S\"/></MPD>"),
            "/page" | "/page.mp4" | "/login.html" => ("text/html", b"<!doctype html><html>Hello</html>"),
            "/bad-mime" => ("text/plain", clip),
            "/mp4-mime" => ("video/mp4", clip),
            "/webm-mime" => ("video/webm", clip),
            "/invalid" => ("video/mp4", b"this is not a movie"),
            "/flat" => {
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", clip.len())?;
                return socket.write_all(clip);
            }
            _ => ("application/octet-stream", clip),
        };
            if condition.as_deref().is_some_and(|actual| actual != etag) {
                return socket.write_all(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
            let (start, requested_end) = range.expect("P1 uses bounded explicit byte ranges");
            if start == 0 && requested_end > SAMPLE as usize - 1 {
                let attempt = blocks.fetch_add(1, Ordering::Relaxed);
                if slow_retry {
                    std::thread::sleep(Duration::from_millis(100));
                    if attempt == 0 {
                        return socket.write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            }
            let end = requested_end.min(body.len() - 1);
            let data = &body[start..=end];
            write!(socket, "HTTP/1.1 206 Partial Content\r\nContent-Type: {typ}\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nETag: {etag}\r\nConnection: {}\r\n\r\n",
            data.len(), body.len(),if reuse{"keep-alive"}else{"close"})?;
            socket.write_all(data)?;
            if !reuse {
                return Ok(());
            }
        }
    }

    #[test]
    fn w1_real_redirect_and_misleading_suffix_fail_before_any_external_effect() {
        for candidate in [
            "https://cinejoy.pk/synthetic.mp4",
            "https://child.cinejoy.pk/fixture.m3u8",
        ] {
            let url = Url::parse(candidate).unwrap();
            assert_eq!(
                Destination::default()
                    .pin_resolving(url, |_, _| panic!("Rejected site reached DNS"))
                    .err(),
                Some(DirectError::SiteUnapproved)
            );
        }
        let origin = Origin::start(Origin::CLIP.to_vec(), r#""w1""#, false);
        for (path, error, requests) in [
            ("/page.mp4", DirectError::Website, 1),
            ("/login.html", DirectError::Website, 1),
            ("/redirect-to-page", DirectError::Website, 2),
            ("/redirect-to-blocked", DirectError::SiteUnapproved, 1),
        ] {
            let old = origin.calls();
            assert_eq!(
                DirectMedia::probe(&origin.url(path), origin.route()).err(),
                Some(error)
            );
            assert_eq!(origin.calls() - old, requests);
        }
        let allowed = DirectMedia::probe(&origin.url("/content"), origin.route()).unwrap();
        assert_eq!(
            allowed.identity(3_000),
            DirectMedia::probe(&origin.url("/redirect"), origin.route())
                .unwrap()
                .identity(3_000)
        );
    }

    #[test]
    fn p1_bounded_detection_accepts_extensionless_valid_media_and_normal_redirect() {
        let origin = Origin::start(Origin::CLIP.to_vec(), "\"first\"", false);
        let a = DirectMedia::probe(&origin.url("/content"), origin.route())
            .map(|source| source.identity(3_000))
            .unwrap();
        let b = DirectMedia::probe(&origin.url("/redirect"), origin.route())
            .map(|source| source.identity(3_000))
            .unwrap();
        assert_eq!(a, b);
        assert!(origin.calls() <= 11);
        for (link, expected) in [
            ("/exp", DirectError::Expired),
            ("/page", DirectError::Website),
            ("/bad-mime", DirectError::Unsupported),
            ("/invalid", DirectError::Unsupported),
            ("/flat", DirectError::NotSeekable),
            ("/hls", DirectError::Hls),
            ("/dash", DirectError::Dash),
        ] {
            let count = origin.calls();
            assert_eq!(
                DirectMedia::probe(&origin.url(link), origin.route()).err(),
                Some(expected),
                "{link}"
            );
            assert_eq!(
                origin.calls() - count,
                1,
                "do not fetch a manifest's segments"
            );
        }
    }

    #[test]
    fn direct_webm_mime_bytes_and_legacy_mp4_identity_are_distinct() {
        let webm = Origin::start(Origin::WEBM.to_vec(), r#""webm""#, false);
        let mp4 = Origin::start(Origin::CLIP.to_vec(), r#""mp4""#, false);
        let a = DirectMedia::probe(&webm.url("/content"), webm.route()).unwrap();
        let b = DirectMedia::probe(&webm.url("/webm-mime"), webm.route()).unwrap();
        assert_eq!(a.format(), DirectFormat::WebM);
        assert_eq!(a.identity(4_000).version, DIRECT_WEBM_VERSION);
        assert!(a.identity(4_000).matches(&b.identity(4_000)));
        let v1 = DirectMedia::probe(&mp4.url("/mp4-mime"), mp4.route())
            .unwrap()
            .identity(4_000);
        assert_eq!(v1.version, DIRECT_VERSION);
        assert!(!v1.matches(&a.identity(4_000)));
        assert_eq!(
            DirectMedia::probe(&mp4.url("/webm-mime"), mp4.route()).err(),
            Some(DirectError::Unsupported)
        );
        assert_eq!(
            DirectMedia::probe(&webm.url("/mp4-mime"), webm.route()).err(),
            Some(DirectError::Unsupported)
        );
    }

    #[cfg(feature = "mpv")]
    #[test]
    fn direct_webm_uses_owned_decoder_with_measured_startup() {
        use crate::media::player::{LocalPlayer, MpvPlayer, PlayerState};

        // Same loopback route and decoder for both. Relative codec numbers are
        // observations for these small fixtures, not a performance guarantee.
        let measure = std::env::var("MP_MEASURE_DIRECT").ok();
        let indices: &[usize] = match measure.as_deref() {
            Some("mp4") => &[0],
            Some("webm") => &[1],
            _ => &[0, 1, 1, 0, 0, 1],
        };
        let mut times = [Vec::new(), Vec::new()];
        for &i in indices {
            let bytes = [Origin::CLIP, Origin::WEBM][i];
            let origin = Origin::start(bytes.to_vec(), r#""comparison""#, false);
            let started = std::time::Instant::now();
            let source = DirectMedia::probe(&origin.url("/content"), origin.route()).unwrap();
            let mut player = MpvPlayer::prepare_direct(source).expect("decoded paused frame");
            times[i].push(started.elapsed().as_millis());
            assert_eq!(
                player.property_text("path").as_deref(),
                Some("moviepartydirect://movie")
            );
            assert_eq!(player.video_height(), Some(240));
            assert!(!player.tracks().unwrap().audio.is_empty());
            assert_eq!(player.snapshot().state, PlayerState::Paused);
            let seek_started = std::time::Instant::now();
            player.verify_direct_seek(900).unwrap();
            let seek_ms = seek_started.elapsed().as_millis();
            assert!(player.snapshot().position_ms.abs_diff(900) <= 150);
            if let Some(codec @ ("mp4" | "webm")) = measure.as_deref() {
                use std::{process::Command, time::Instant};
                fn process_sample() -> (u64, f64) {
                    let id = std::process::id().to_string();
                    let output = Command::new("/bin/ps")
                        .args(["-p", &id, "-o", "rss=", "-o", "time="])
                        .output()
                        .expect("sample only the owned test process");
                    assert!(output.status.success());
                    let line = std::str::from_utf8(&output.stdout).unwrap();
                    let mut fields = line.split_whitespace();
                    let rss_kib = fields.next().unwrap().parse::<u64>().unwrap();
                    let cpu_s = fields
                        .next()
                        .unwrap()
                        .split(':')
                        .fold(0.0, |sum, field| sum * 60.0 + field.parse::<f64>().unwrap());
                    (rss_kib, cpu_s)
                }

                player.set_volume(0.0).unwrap();
                let paused_rss = process_sample().0;
                let drops_before = player.dropped_frames();
                player.play().unwrap();
                let start = Instant::now();
                let mut frames = 0;
                let mut readings = Vec::new();
                readings.push(process_sample());
                for deadline_ms in [400, 800, 1_200, 1_600] {
                    while start.elapsed() < Duration::from_millis(deadline_ms) {
                        frames += u32::from(player.render_next_frame().is_some());
                        std::thread::sleep(Duration::from_millis(8));
                    }
                    readings.push(process_sample());
                }
                let elapsed_ms = start.elapsed().as_millis();
                let running_position = player.snapshot().position_ms;
                assert!(running_position >= 2_100 && frames >= 8);
                let dropped = drops_before
                    .zip(player.dropped_frames())
                    .map(|(a, b)| b.saturating_sub(a));
                player.pause().unwrap();
                let peak_rss_kib = readings.iter().map(|s| s.0).max().unwrap();
                let cpu_seconds = readings.last().unwrap().1 - readings[0].1;
                eprintln!(
                    "DIRECT_PERF {codec} probe_frame_ms={} seek_ms={seek_ms} steady_ms={elapsed_ms} cpu_seconds={cpu_seconds:.2} paused_rss_kib={paused_rss} sampled_peak_rss_kib={peak_rss_kib} rendered_updates={frames} mpv_drops={dropped:?}",
                    times[i].last().unwrap(),
                );
            }
            player.close();
            assert!(origin.calls() <= 7);
        }
        eprintln!(
            "Direct room probe and native decoded preroll, MP4 {:?} ms; WebM {:?} ms",
            times[0], times[1]
        );
    }

    #[test]
    fn p1_static_policy_distinguishes_routes_without_contacting_them() {
        let route = Destination::default();
        for value in [
            "file:///fixture.mp4",
            "http://127.0.0.1/fixture",
            "https://user@example.com/fixture",
            "https://my-device.local/fixture",
        ] {
            assert_eq!(
                route.pin(parse_user_url(value).unwrap()).err(),
                Some(DirectError::Restricted)
            );
        }
        // These shape checks do not resolve or access the provider.
        for (value, expected) in [
            ("https://www.youtube.com/watch?v=test", DirectError::Youtube),
            ("https://www.netflix.com/title/id", DirectError::Provider),
        ] {
            assert_eq!(
                reject_known_pages(&parse_user_url(value).unwrap()),
                Err(expected)
            );
        }
    }

    #[cfg(feature = "mpv")]
    #[test]
    fn p1_real_mpv_prepares_and_seeks_without_a_browser_or_origin_url() {
        use crate::media::player::{LocalPlayer, MpvPlayer, PlayerState};
        let origin = Origin::start(Origin::CLIP.to_vec(), "\"a\"", true);
        let source = DirectMedia::probe(&origin.url("/redirect"), origin.route()).unwrap();
        let started = std::time::Instant::now();
        let mut player =
            MpvPlayer::prepare_direct(source).expect("real headless frame from guarded source");
        assert_eq!(
            origin.first_block.load(Ordering::Relaxed),
            2,
            "one bounded retry recovered the ordinary temporary 503"
        );
        assert!(player.video_height().is_some_and(|height| height == 240));
        let duration = player.duration().expect("actual timeline");
        assert!(duration >= 2_000);
        assert!(!player.tracks().unwrap().audio.is_empty());
        let video_path = player.property_text("path").unwrap_or_default();
        assert_eq!(video_path, "moviepartydirect://movie");
        let preroll_ms = started.elapsed().as_millis();
        // The native backend uses this value only as a software presentation
        // identity here. No NSView or user window is opened.
        player.attach_native_surface(1).unwrap();
        let preview = player
            .render_next_frame()
            .expect("paused prepared frame can be delivered");
        assert_eq!((preview.0, preview.2, preview.3), (1, 320, 240));
        player.verify_direct_seek(750).unwrap();
        assert!(player.snapshot().position_ms.abs_diff(750) <= 150);
        player.set_volume(0.0).unwrap();
        player.set_playback_rate(1.25).unwrap();
        assert_eq!(player.snapshot().volume, 0.0);
        assert_eq!(player.snapshot().playback_rate, 1.25);
        player.seek(1_000).unwrap();
        player.play().unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(3);
        while player.snapshot().position_ms < 1_100 && std::time::Instant::now() < until {
            let _ = player.render_next_frame();
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(player.snapshot().position_ms >= 1_100);
        player.pause().unwrap();
        assert_eq!(player.snapshot().state, PlayerState::Paused);
        eprintln!("P1 owned macOS fixture: 320×240, duration {duration} ms, one synthetic 503 and 200-ms origin delay, preroll {preroll_ms} ms");
        player.seek(duration - 150).unwrap();
        player.play().unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(3);
        while player.snapshot().state != PlayerState::Completed && std::time::Instant::now() < until
        {
            let _ = player.render_next_frame();
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(player.snapshot().state, PlayerState::Completed);
        player.close();
    }
}

#[cfg(all(test, feature = "mpv", target_os = "macos"))]
pub(crate) mod performance;

#[cfg(all(test, feature = "mpv", target_os = "windows"))]
mod windows_w2;

#[cfg(all(test, feature = "mpv", any(target_os = "windows", target_os = "macos")))]
mod persistent_range_contract;
