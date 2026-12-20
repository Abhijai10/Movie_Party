//! P1's deliberately narrow independent-origin source. Only the fetcher sees
//! the URL; neither libmpv, QUIC, snapshots, nor logs receive it.
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    net::IpAddr,
    path::PathBuf,
    process::{Child, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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
pub const DIRECT_VERSION: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DirectError {
    #[error("MP-DIRECT-001 Paste a valid HTTP or HTTPS video link.")]
    Invalid,
    #[error("MP-DIRECT-002 This link or redirect points somewhere Movie Party cannot open. Use a public video link without account details in the address.")]
    Restricted,
    #[error("MP-DIRECT-003 This is a website, not a direct video file. No browser was opened.")]
    Website,
    #[error(
        "MP-DIRECT-004 HLS streams are not supported for direct parties. Use a seekable MP4 file."
    )]
    Hls,
    #[error(
        "MP-DIRECT-005 DASH streams are not supported for direct parties. Use a seekable MP4 file."
    )]
    Dash,
    #[error("MP-DIRECT-006 This link expired or needs access Movie Party does not have. Paste a fresh video link you can use.")]
    Expired,
    #[error("MP-DIRECT-007 This server does not offer a stable, seekable video. Use a fixed MP4 with byte-range support.")]
    NotSeekable,
    #[error("MP-DIRECT-008 This video could not be decoded as a supported MP4.")]
    Unsupported,
    #[error("MP-DIRECT-009 This device could not fetch the video. Check the connection and retry, or paste a fresh link.")]
    Connection,
    #[error("MP-DIRECT-010 This video changed since it was checked. Check a fresh link to the same version of the movie.")]
    Changed,
    #[error("MP-DIRECT-011 This video does not match the host’s file and timeline. Choose a link for the same version.")]
    Mismatch,
    #[error(
        "MP-DIRECT-012 Paste a new link for this room or wait for the current check to finish."
    )]
    Superseded,
    #[error("MP-DIRECT-013 This is a YouTube page. Use Movie Party’s YouTube option instead.")]
    Youtube,
    #[error("MP-DIRECT-014 This is a subscription provider page, not a direct media file.")]
    Provider,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectIdentity {
    pub version: u16,
    pub fingerprint: String,
    pub byte_length: u64,
    pub duration_ms: u64,
}

impl DirectIdentity {
    pub fn valid(&self) -> bool {
        self.version == DIRECT_VERSION
            && self.fingerprint.len() == 64
            && self
                .fingerprint
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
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

    pub fn media_id(&self) -> String {
        format!("direct-v{}:{}", self.version, self.fingerprint)
    }
}

// Not serialized or Debug: carries a participant's original/redirected URL.
struct PinnedTarget {
    url: Url,
    addresses: Vec<IpAddr>,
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

    fn pin(self, mut url: Url) -> Result<PinnedTarget, DirectError> {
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
        let addresses = resolve_destination_addresses(name, port);
        if addresses.is_empty() {
            return Err(DirectError::Connection);
        }
        if !remote_destination_is_public(&url, &|_, _| addresses.clone()) {
            return Err(DirectError::Restricted);
        }
        Ok(PinnedTarget { url, addresses })
    }
}

fn reject_known_pages(url: &Url) -> Result<(), DirectError> {
    let host = url.host_str().unwrap_or_default().trim_end_matches('.');
    let is = |domain: &str| {
        host == domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    };
    if ["youtube.com", "youtu.be", "youtube-nocookie.com"]
        .iter()
        .any(|domain| is(domain))
    {
        return Err(DirectError::Youtube);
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
    ]
    .iter()
    .any(|domain| is(domain))
    {
        return Err(DirectError::Provider);
    }
    Ok(())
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

struct CurlProcess(Child);
impl Drop for CurlProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn system_curl() -> Result<PathBuf, DirectError> {
    #[cfg(target_os = "macos")]
    return Ok(PathBuf::from("/usr/bin/curl"));
    #[cfg(target_os = "windows")]
    {
        let windows = std::env::var_os("SystemRoot").ok_or(DirectError::Connection)?;
        Ok(PathBuf::from(windows).join("System32").join("curl.exe"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Err(DirectError::Connection)
}

fn cfg_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn range_request(
    target: &PinnedTarget,
    start: u64,
    end: u64,
    validator: Option<&str>,
) -> Result<RangeResponse, DirectError> {
    let needed = end
        .checked_sub(start)
        .and_then(|n| n.checked_add(1))
        .ok_or(DirectError::Invalid)?;
    if needed > BLOCK {
        return Err(DirectError::Invalid);
    }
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
        "7",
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
        let ip = target
            .addresses
            .iter()
            .find(|ip| ip.is_ipv4())
            .or_else(|| target.addresses.first())
            .ok_or(DirectError::Connection)?;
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
    let mut header_budget = MAX_HEADER;
    let mut result;
    loop {
        let line = read_header_line(&mut pipe, &mut header_budget)?;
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
            let line = read_header_line(&mut pipe, &mut header_budget)?;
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

fn read_header_line(
    source: &mut impl BufRead,
    remaining: &mut usize,
) -> Result<String, DirectError> {
    let mut line = Vec::new();
    let count = source
        .take(*remaining as u64)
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

fn media_type(response: &RangeResponse) -> Result<(), DirectError> {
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
        ""
        | "video/mp4"
        | "application/mp4"
        | "application/octet-stream"
        | "binary/octet-stream" => Ok(()),
        _ => Err(DirectError::Unsupported),
    }
}

fn check_signature(bytes: &[u8]) -> Result<(), DirectError> {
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
    if bytes.get(4..8) != Some(b"ftyp") || bytes.len() < 16 {
        return Err(DirectError::Unsupported);
    }
    let box_len = u32::from_be_bytes(bytes[..4].try_into().expect("length verified")) as usize;
    if !(16..=bytes.len()).contains(&box_len) {
        return Err(DirectError::Unsupported);
    }
    Ok(())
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
    target: PinnedTarget,
    etag: String,
    length: u64,
    fingerprint: String,
    source_label: String,
    cache: Mutex<RangeCache>,
    failure: Mutex<Option<DirectError>>,
}

impl DirectMedia {
    pub fn probe(raw: &str, route: Destination) -> Result<Arc<Self>, DirectError> {
        let mut url = parse_user_url(raw)?;
        let (target, response) = (0..=REDIRECTS)
            .find_map(|hop| {
                let target = match route.pin(url.clone()) {
                    Ok(target) => target,
                    Err(error) => return Some(Err(error)),
                };
                let response = match range_request(&target, 0, SAMPLE - 1, None) {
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
                        .and_then(|v| target.url.join(v).ok())
                    else {
                        return Some(Err(DirectError::Invalid));
                    };
                    if target.url.scheme() == "https" && next.scheme() != "https" {
                        return Some(Err(DirectError::Restricted));
                    }
                    url = next;
                    None
                } else {
                    Some(Ok((target, response)))
                }
            })
            .ok_or(DirectError::Restricted)??;
        normalize_status(&response)?;
        media_type(&response)?;
        check_signature(&response.bytes)?;
        let length = range_total(&response, 0, SAMPLE - 1)?;
        let etag = response
            .etag
            .as_deref()
            .filter(|tag| valid_etag(tag))
            .ok_or(DirectError::NotSeekable)?
            .to_owned();

        // Independently resolve successive partitions of the object, even on
        // another URL/CDN. HTTP etags are per origin, never the cross-peer ID.
        // The final bounded window covers end-indexed MP4 metadata.
        let mut hasher = Sha256::new();
        hasher.update(b"Movie Party independent MP4 identity v1");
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
                checked_range(&target, &etag, length, start, end)?
            };
            hasher.update(start.to_be_bytes());
            hasher.update(bytes);
        }
        // Domain only: path/query/headers or a server-supplied title may contain
        // access material. This label remains local and is never on the wire.
        let source_label = target.url.host_str().unwrap_or("video link").to_owned();
        Ok(Arc::new(Self {
            target,
            etag,
            length,
            fingerprint: format!("{:x}", hasher.finalize()),
            source_label,
            cache: Mutex::new(VecDeque::new()),
            failure: Mutex::new(None),
        }))
    }

    pub fn identity(&self, duration_ms: u64) -> DirectIdentity {
        DirectIdentity {
            version: DIRECT_VERSION,
            fingerprint: self.fingerprint.clone(),
            byte_length: self.length,
            duration_ms,
        }
    }

    pub fn source_label(&self) -> &str {
        &self.source_label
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
        let start = offset / BLOCK * BLOCK;
        let end = (start + BLOCK - 1).min(self.length - 1);
        let cached = {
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
        };
        let data = match cached {
            Some(data) => data,
            None => {
                let mut result = checked_range(&self.target, &self.etag, self.length, start, end);
                if result == Err(DirectError::Connection) && !cancelled.load(Ordering::Relaxed) {
                    result = checked_range(&self.target, &self.etag, self.length, start, end);
                }
                if cancelled.load(Ordering::Relaxed) {
                    return Err(DirectError::Superseded);
                }
                let bytes = match result {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        *self.failure.lock().unwrap_or_else(|p| p.into_inner()) = Some(error);
                        return Err(error);
                    }
                };
                let data: Arc<[u8]> = bytes.into();
                let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
                cache.push_front((start, data.clone()));
                cache.truncate(CACHE_BLOCKS);
                data
            }
        };
        let within = (offset - start) as usize;
        let visible = (data.len() - within).min(buffer.len());
        buffer[..visible].copy_from_slice(&data[within..within + visible]);
        Ok(visible)
    }
}

fn checked_range(
    target: &PinnedTarget,
    etag: &str,
    length: u64,
    start: u64,
    end: u64,
) -> Result<Vec<u8>, DirectError> {
    let response = range_request(target, start, end, Some(etag))?;
    if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
        return Err(DirectError::Changed);
    }
    let total = range_total(&response, start, end)?;
    if total != length || response.etag.as_deref() != Some(etag) {
        return Err(DirectError::Changed);
    }
    Ok(response.bytes)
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
        pub first_block: Arc<AtomicUsize>,
        worker: Option<std::thread::JoinHandle<()>>,
    }

    impl Origin {
        pub const CLIP: &'static [u8] =
            include_bytes!("../../tests/fixtures/movie_party_test_with_audio_320x240.mp4");

        pub fn start(bytes: Vec<u8>, etag: &'static str, slow_retry: bool) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("owned origin");
            let address = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let calls = Arc::new(AtomicUsize::new(0));
            let first_block = Arc::new(AtomicUsize::new(0));
            let stop_worker = stop.clone();
            let calls_worker = calls.clone();
            let blocks_worker = first_block.clone();
            let worker = std::thread::spawn(move || {
                while !stop_worker.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((socket, _)) => {
                            calls_worker.fetch_add(1, Ordering::Relaxed);
                            let _ = respond(socket, &bytes, etag, slow_retry, &blocks_worker);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(3));
                        }
                        Err(error) => panic!("fixture listener: {error}"),
                    }
                }
            });
            Self {
                address,
                stop,
                calls,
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

    fn respond(
        mut socket: TcpStream,
        clip: &[u8],
        etag: &str,
        slow_retry: bool,
        blocks: &AtomicUsize,
    ) -> std::io::Result<()> {
        // Darwin inherits the acceptor's nonblocking flag. The tiny
        // synthetic origin uses blocking bounded writes before closing.
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        socket.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut request = BufReader::new(socket.try_clone()?);
        let mut line = String::new();
        request.read_line(&mut line)?;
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
                        .and_then(|(a, b)| a.parse::<usize>().ok().zip(b.parse::<usize>().ok()));
                } else if name.eq_ignore_ascii_case("If-Match") {
                    condition = Some(value.trim().to_owned());
                }
            }
        }
        let (typ, body): (&str, &[u8]) = match path.as_str() {
            "/redirect" => return socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            "/exp" => return socket.write_all(b"HTTP/1.1 410 Gone\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            "/hls" => ("application/vnd.apple.mpegurl", b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\nsegment.mp4\n#EXT-X-ENDLIST"),
            "/dash" => ("application/dash+xml", b"<MPD type=\"static\"><Period duration=\"PT2S\"/></MPD>"),
            "/page" => ("text/html", b"<!doctype html><html>Hello</html>"),
            "/bad-mime" => ("text/plain", clip),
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
        write!(socket, "HTTP/1.1 206 Partial Content\r\nContent-Type: {typ}\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nETag: {etag}\r\nConnection: close\r\n\r\n",
            data.len(), body.len())?;
        socket.write_all(data)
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
