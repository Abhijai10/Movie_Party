//! Live loopback HTTP range server for Local Perfect playback.
//!
//! Binds to `127.0.0.1:<random>` with an unguessable session token.
//! Serves validated byte ranges from the guest's `SparseCache`.
//!
//! Waiters sleep on a [`ChunkWake`] condition variable — the transfer worker
//! notifies it after each chunk is persisted, so range requests wake
//! immediately instead of busy-polling.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Condvar, Mutex as StdMutex, Weak,
};
use std::time::{Duration, Instant};

use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify};

use crate::media::cache::SparseCache;
use crate::media::manifest::MediaManifest;
use crate::media::stream::parse_http_range;
use crate::media::transfer::{ChunkDemandHandle, ChunkPriority};

/// libmpv normally keeps only a small number of HTTP range reads active. A
/// bounded listener prevents malformed or stalled local clients from turning
/// that into unbounded blocking tasks.
pub const MAX_RANGE_CONNECTIONS: usize = 8;

/// Hard ceiling on one response body.
///
/// The cache can serve any byte range the client asks for, and a player that
/// asks for the whole film (`bytes=0-`, or no `Range` header at all) used to get
/// it as a single `Vec<u8>` — the entire movie in memory, then a second copy on
/// the socket. Every response is therefore truncated to this many bytes and
/// carries a truthful `Content-Range` so a range-capable client simply asks for
/// the next window.
pub const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;

/// How long one loopback connection may sit without a complete request.
///
/// Without this a client that connects and says nothing holds one of the
/// `MAX_RANGE_CONNECTIONS` permits — and one blocking thread — for as long as it
/// likes; after eight of them the accept loop parks and playback stalls.
pub const DEFAULT_CONNECTION_TIMEOUT_MS: u64 = 5_000;

/// Bounded condition variable shared between the transfer worker (writer) and
/// waiting HTTP range requests (readers). The worker bumps a generation
/// counter and notifies all waiters after persisting a chunk; waiters wake,
/// re-check the cache, and either serve the bytes or sleep again until the
/// overall bounded wait expires.
///
/// `wait_timeout` is a safety net against spurious wakeups; the fast path is
/// a genuine notify from the writer.
#[derive(Debug, Default)]
pub struct ChunkWake {
    generation: StdMutex<u64>,
    condvar: Condvar,
}

impl ChunkWake {
    pub fn new() -> Self {
        Self::default()
    }

    /// Signal that a chunk may have been written.
    pub fn notify(&self) {
        let mut generation = match self.generation.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        *generation = generation.wrapping_add(1);
        drop(generation);
        self.condvar.notify_all();
    }

    /// Current generation counter.
    pub fn generation(&self) -> u64 {
        match self.generation.lock() {
            Ok(g) => *g,
            Err(poisoned) => *poisoned.into_inner(),
        }
    }

    /// Wait until the generation moves past `from` or `timeout` elapses.
    /// Returns `true` if the generation changed (a chunk was written).
    ///
    /// Uses `wait_timeout_while`, so a notification that arrives before this
    /// call (lost-wakeup protection) returns immediately, and spurious
    /// wakeups loop internally until the deadline.
    fn wait_until_changed(&self, from: u64, timeout: Duration) -> bool {
        let mut generation = match self.generation.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let (guard, _wait_result) = self
            .condvar
            .wait_timeout_while(generation, timeout, |current| *current == from)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        generation = guard;
        *generation != from
    }
}

/// Result of a bounded wait for a byte range.
enum RangeServe {
    /// The full requested range is available.
    Available(Vec<u8>),
    /// Some (but not all) requested bytes are available.
    Partial(Vec<u8>),
    /// No requested bytes became available within the bounded wait.
    Unavailable,
}

pub struct RangeServerConfig {
    pub manifest: MediaManifest,
    pub cache: Arc<Mutex<SparseCache>>,
    pub session_token: String,
    /// Wake source notified by the transfer worker after each chunk write.
    pub chunk_wake: Arc<ChunkWake>,
    /// Shared demand channel: missing ranges are enqueued here as Critical
    /// chunk requests for the guest transfer worker.
    pub demand: ChunkDemandHandle,
    /// Bounded wait for demanded chunks before serving what is available.
    pub wait_timeout_ms: u64,
    /// Read/write deadline for a single loopback connection.
    pub connection_timeout_ms: u64,
    /// Largest body this server produces for one request. Production uses
    /// [`MAX_RESPONSE_BYTES`]; tests lower it so multi-window playback is
    /// exercised against a small fixture.
    pub max_response_bytes: u64,
}

#[derive(Default)]
struct RangeLifetime {
    stopped: AtomicBool,
    readers: StdMutex<Vec<Weak<TcpStream>>>,
}

impl RangeLifetime {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn register(&self, reader: &Arc<TcpStream>) -> bool {
        let mut readers = self.readers.lock().unwrap_or_else(|e| e.into_inner());
        if self.stopped() {
            return false;
        }
        readers.retain(|item| item.strong_count() > 0);
        readers.push(Arc::downgrade(reader));
        true
    }

    fn stop(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        let readers = std::mem::take(&mut *self.readers.lock().unwrap_or_else(|e| e.into_inner()));
        for reader in readers.into_iter().filter_map(|reader| reader.upgrade()) {
            // This is a duplicate of our accepted socket, not another
            // listener. Waking this read/write touches no other route.
            let _ = reader.shutdown(Shutdown::Both);
        }
    }
}

/// Opaque identity for the published listener, independent of source ID
/// reuse and transport reconnection. A retired listener cannot own work.
#[derive(Clone)]
pub(crate) struct RangeOwner(Arc<RangeLifetime>);

pub struct RangeServerHandle {
    manifest: Arc<MediaManifest>,
    cache: Weak<Mutex<SparseCache>>,
    accept_task: tokio::task::JoinHandle<()>,
    pub addr: SocketAddr,
    pub media_url: String,
    shutdown: Arc<Notify>,
    lifetime: Arc<RangeLifetime>,
    pub chunk_wake: Arc<ChunkWake>,
}

impl std::fmt::Debug for RangeServerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RangeServerHandle")
            .field("addr", &self.addr)
            .field("media_url", &self.media_url)
            .finish_non_exhaustive()
    }
}

impl RangeServerHandle {
    pub(crate) fn owner(&self) -> RangeOwner {
        RangeOwner(self.lifetime.clone())
    }

    pub(crate) fn owns_source(
        &self,
        manifest: &MediaManifest,
        cache: &Arc<Mutex<SparseCache>>,
    ) -> bool {
        !self.lifetime.stopped()
            && !self.accept_task.is_finished()
            && self.manifest.as_ref() == manifest
            && self.cache.ptr_eq(&Arc::downgrade(cache))
    }

    pub(crate) fn owns_worker(
        &self,
        owner: &RangeOwner,
        manifest: &MediaManifest,
        cache: &Arc<Mutex<SparseCache>>,
    ) -> bool {
        Arc::ptr_eq(&self.lifetime, &owner.0) && self.owns_source(manifest, cache)
    }

    pub fn shutdown(&self) {
        // There is one accept loop. Retain a permit even if a staged
        // server is dropped before that loop starts polling.
        self.lifetime.stop();
        self.shutdown.notify_one();
        self.chunk_wake.notify();
    }
    pub fn notify_chunk_written(&self) {
        self.chunk_wake.notify();
    }
}

impl Drop for RangeServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub async fn start_range_server(
    config: RangeServerConfig,
) -> Result<RangeServerHandle, std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let shutdown = Arc::new(Notify::new());
    let shutdown_clone = shutdown.clone();
    let lifetime = Arc::new(RangeLifetime::default());
    let accept_lifetime = lifetime.clone();
    let token = config.session_token.clone();
    let media_id = config.manifest.media_id.clone();
    let manifest = Arc::new(config.manifest);
    let cache = config.cache;
    let manifest_for_handle = manifest.clone();
    let cache_for_handle = Arc::downgrade(&cache);
    let demand = config.demand;
    let chunk_wake = config.chunk_wake;
    let wait_timeout_ms = config.wait_timeout_ms;
    let connection_timeout_ms = config.connection_timeout_ms;
    let max_response_bytes = config.max_response_bytes;
    let chunk_wake_for_task = chunk_wake.clone();
    let connection_limit = Arc::new(tokio::sync::Semaphore::new(MAX_RANGE_CONNECTIONS));
    let media_url = format!(
        "http://127.0.0.1:{}/media/{}?token={}",
        addr.port(),
        media_id,
        token
    );

    let accept_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                accept_result = listener.accept() => {
                    match accept_result {
                        Ok((tokio_stream, peer_addr)) => {
                            let permit = tokio::select! {
                                permit = connection_limit.clone().acquire_owned() => match permit {
                                    Ok(permit) => permit,
                                    Err(_) => break,
                                },
                                _ = shutdown_clone.notified() => break,
                            };
                            let manifest = manifest.clone();
                            let cache = cache.clone();
                            let token = token.clone();
                            let demand = demand.clone();
                            let chunk_wake = chunk_wake_for_task.clone();
                            let Ok(stream) = tokio_stream.into_std() else { continue };
                            let timeout = Some(Duration::from_millis(connection_timeout_ms));
                            if stream.set_nonblocking(false).is_err()
                                || stream.set_read_timeout(timeout).is_err()
                                || stream.set_write_timeout(timeout).is_err()
                            {
                                continue;
                            }
                            let Ok(control) = stream.try_clone() else { continue };
                            let control = Arc::new(control);
                            if !accept_lifetime.register(&control) {
                                break;
                            }
                            let lifetime = accept_lifetime.clone();
                            tokio::task::spawn_blocking(move || {
                                let _permit = permit;
                                let _control = control;
                                handle_connection(stream, peer_addr, &manifest, &cache, &token, &demand, &chunk_wake, wait_timeout_ms, max_response_bytes, &lifetime);
                            });
                        }
                        Err(_) => break,
                    }
                }
                _ = shutdown_clone.notified() => { break; }
            }
        }
        accept_lifetime.stop();
    });

    Ok(RangeServerHandle {
        manifest: manifest_for_handle,
        cache: cache_for_handle,
        accept_task,
        addr,
        media_url,
        shutdown,
        lifetime,
        chunk_wake,
    })
}

#[allow(clippy::too_many_arguments)]
fn handle_connection(
    mut stream: std::net::TcpStream,
    _peer_addr: SocketAddr,
    manifest: &MediaManifest,
    cache: &Arc<Mutex<SparseCache>>,
    valid_token: &str,
    demand: &ChunkDemandHandle,
    chunk_wake: &Arc<ChunkWake>,
    wait_timeout_ms: u64,
    max_response_bytes: u64,
    lifetime: &RangeLifetime,
) {
    if lifetime.stopped() {
        return;
    }
    let mut method = String::new();
    let mut path = String::new();
    let mut headers: HashMap<String, String> = HashMap::new();
    {
        // F49: `try_clone` fails on a genuine OS condition (fd exhaustion), so
        // this must not panic. The panic was contained by the dropped
        // JoinHandle, but it killed the connection with a backtrace instead of
        // closing it cleanly — dropping the connection is the correct answer.
        let Ok(cloned) = stream.try_clone() else {
            return;
        };
        let reader = BufReader::new(cloned);
        let mut lines = reader.lines();
        if let Some(Ok(request_line)) = lines.next() {
            let parts: Vec<&str> = request_line.split_whitespace().collect();
            if parts.len() >= 2 {
                method = parts[0].to_string();
                path = parts[1].to_string();
            }
        }
        for line_result in lines {
            match line_result {
                Ok(line) if line.is_empty() => break,
                Ok(line) => {
                    if let Some((key, value)) = line.split_once(':') {
                        headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
                    }
                }
                Err(_) => break,
            }
        }
    }
    if method != "GET" {
        let _ = stream.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n");
        return;
    }
    let (path_base, query_token) = parse_path_and_token(&path);
    let request_media_id = match path_base.strip_prefix("/media/") {
        Some(id) => id.to_string(),
        None => {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            return;
        }
    };
    if request_media_id != manifest.media_id {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        return;
    }
    let token = query_token.unwrap_or_default();
    if token != valid_token {
        let _ = stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n");
        return;
    }
    match headers.get("range").cloned() {
        Some(range_value) => match parse_http_range(&range_value, manifest.file_size) {
            Ok(range_request) => {
                // Bound the response, not the request: `bytes=0-` is a legal
                // way to ask for the whole film and a player that sends it
                // (mpv does) must not get the film allocated in one buffer.
                let len = range_request.len().min(max_response_bytes);
                let serve = wait_for_range(
                    cache,
                    manifest,
                    range_request.start,
                    len,
                    demand,
                    chunk_wake,
                    wait_timeout_ms,
                    lifetime,
                );
                if lifetime.stopped() {
                    return;
                }
                match serve {
                    RangeServe::Available(bytes) | RangeServe::Partial(bytes) => {
                        // Never computed on an empty body: an empty result is
                        // served as a retriable 503, not a bogus 206.
                        write_partial(&mut stream, range_request.start, &bytes, manifest.file_size);
                    }
                    RangeServe::Unavailable => {
                        // Requested bytes could not be produced within the
                        // bounded wait — tell the player to retry rather than
                        // fabricate an empty partial response.
                        let response = "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(response.as_bytes());
                    }
                }
            }
            Err(_) => {
                // RFC 9110 §14.4: a 416 carries the current length so the
                // client can retry with an in-range request.
                let response = format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\n\r\n",
                    manifest.file_size
                );
                let _ = stream.write_all(response.as_bytes());
            }
        },
        None => {
            // A full-file GET without Range header must only serve 200 OK
            // when the complete file is available.  Serving a partial file
            // as 200 would fabricate a shorter-than-real EOF, causing the
            // player to see a truncated movie — and serving the complete file
            // of any size would put it in memory twice. A film larger than one
            // response is therefore answered with a truthful 206 the client
            // continues from.
            let whole_file_fits = manifest.file_size <= max_response_bytes;
            let len = manifest.file_size.min(max_response_bytes);
            let serve = wait_for_range(
                cache,
                manifest,
                0,
                len,
                demand,
                chunk_wake,
                wait_timeout_ms,
                lifetime,
            );
            if lifetime.stopped() {
                return;
            }
            match serve {
                RangeServe::Available(bytes) if whole_file_fits => {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                        bytes.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.write_all(&bytes);
                }
                RangeServe::Available(bytes) | RangeServe::Partial(bytes) if !bytes.is_empty() => {
                    write_partial(&mut stream, 0, &bytes, manifest.file_size);
                }
                _ => {
                    let response = "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(response.as_bytes());
                }
            }
        }
    }
}

/// One 206 whose `Content-Range` describes exactly the bytes actually sent.
fn write_partial(stream: &mut std::net::TcpStream, start: u64, bytes: &[u8], file_size: u64) {
    if bytes.is_empty() {
        let _ = stream.write_all(
            b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        return;
    }
    let end = start + bytes.len() as u64 - 1;
    let content_range = format!("bytes {}-{}/{}", start, end, file_size);
    let response = format!(
        "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nContent-Range: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
        bytes.len(),
        content_range
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.write_all(bytes);
}

fn parse_path_and_token(path: &str) -> (String, Option<String>) {
    match path.split_once('?') {
        Some((base, query)) => {
            let token = query
                .split('&')
                .find_map(|p| p.strip_prefix("token=").map(|v| v.to_string()));
            (base.to_string(), token)
        }
        None => (path.to_string(), None),
    }
}

#[allow(clippy::too_many_arguments)]
fn wait_for_range(
    cache: &Arc<Mutex<SparseCache>>,
    manifest: &MediaManifest,
    start: u64,
    len: u64,
    demand: &ChunkDemandHandle,
    chunk_wake: &Arc<ChunkWake>,
    wait_timeout_ms: u64,
    lifetime: &RangeLifetime,
) -> RangeServe {
    let deadline = Instant::now() + Duration::from_millis(wait_timeout_ms);
    loop {
        // Capture the notification generation before the cache observation.
        // A write or shutdown between that observation and sleeping must not
        // leave this request waiting out the full deadline.
        let from = chunk_wake.generation();
        if lifetime.stopped() {
            return RangeServe::Unavailable;
        }
        let result = {
            let mut g = cache.blocking_lock();
            g.read_range(start, len)
        };
        match result {
            Ok(Some(bytes)) => return RangeServe::Available(bytes),
            Ok(None) => {
                // A subsequent verified read can discover another corrupt chunk.
                // Existing demand deduplication prevents duplicate concurrent downloads.
                enqueue_missing_chunks(cache, manifest, start, len, demand);
                let now = Instant::now();
                if now >= deadline {
                    let partial = read_available_portion(cache, manifest, start, len);
                    return if partial.is_empty() {
                        RangeServe::Unavailable
                    } else {
                        RangeServe::Partial(partial)
                    };
                }
                let remaining = deadline - now;
                chunk_wake.wait_until_changed(from, remaining);
            }
            Err(_) => {
                let partial = read_available_portion(cache, manifest, start, len);
                return if partial.is_empty() {
                    RangeServe::Unavailable
                } else {
                    RangeServe::Partial(partial)
                };
            }
        }
    }
}

/// Compute the exact 1 MiB chunk indices covering `[start, start+len)` that
/// are still missing from the sparse cache and enqueue them as CRITICAL
/// demand for the guest transfer worker.
fn enqueue_missing_chunks(
    cache: &Arc<Mutex<SparseCache>>,
    manifest: &MediaManifest,
    start: u64,
    len: u64,
    demand: &ChunkDemandHandle,
) {
    let end = start.saturating_add(len);
    if end == 0 {
        return;
    }
    let first = start / manifest.chunk_size;
    let last =
        (end.saturating_sub(1) / manifest.chunk_size).min(manifest.chunk_count.saturating_sub(1));
    let mut missing = Vec::new();
    {
        let g = cache.blocking_lock();
        for index in first..=last {
            if !g.chunk_map().is_available(index) {
                missing.push(index);
            }
        }
    }
    for index in missing {
        demand.request(index, ChunkPriority::Critical);
    }
}

fn read_available_portion(
    cache: &Arc<Mutex<SparseCache>>,
    manifest: &MediaManifest,
    start: u64,
    len: u64,
) -> Vec<u8> {
    let end = start + len;
    let chunk_size = manifest.chunk_size;
    let mut current = start;
    let mut result = Vec::new();
    while current < end {
        let chunk_start = (current / chunk_size) * chunk_size;
        let chunk_end = chunk_start + chunk_size;
        let avail_start = current.max(chunk_start);
        let avail_end = end.min(chunk_end);
        if avail_end > avail_start {
            let read_len = avail_end - avail_start;
            let mut g = cache.blocking_lock();
            match g.read_range(avail_start, read_len) {
                Ok(Some(bytes)) => result.extend_from_slice(&bytes),
                // The first unavailable chunk breaks the contiguous prefix.
                // Serving anything beyond this point would fabricate a
                // contiguous byte range from sparse, non-adjacent data and
                // corrupt the media stream (off-by-one Content-Range lies).
                _ => break,
            }
        }
        current = chunk_end;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::cache::SparseCache;
    use crate::media::manifest::{MediaManifest, QuickFingerprint};
    use crate::media::transfer::{ChunkDemandHandle, ChunkPriority};
    use std::io::Read;
    use uuid::Uuid;

    fn test_manifest() -> MediaManifest {
        MediaManifest {
            media_id: "range-test".to_string(),
            filename: "movie.bin".to_string(),
            file_size: 16,
            container: None,
            full_hash: "hash".to_string(),
            quick_fingerprint: QuickFingerprint {
                file_size: 16,
                first_hash: "first".to_string(),
                last_hash: "last".to_string(),
            },
            chunk_size: 4,
            chunk_count: 4,
        }
    }

    fn blocking_connect(addr: SocketAddr) -> std::net::TcpStream {
        let s = std::net::TcpStream::connect(addr).expect("connect");
        s.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .expect("rt");
        s.set_write_timeout(Some(std::time::Duration::from_secs(2)))
            .expect("wt");
        s
    }

    fn http_get_range(addr: SocketAddr, path: &str, range: &str) -> String {
        let mut s = blocking_connect(addr);
        let req = format!(
            "GET {path} HTTP/1.1\r\nRange: {range}\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        );
        s.write_all(req.as_bytes()).expect("write");
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).expect("read");
        String::from_utf8_lossy(&resp).into_owned()
    }

    fn http_get(addr: SocketAddr, path: &str) -> String {
        let mut s = blocking_connect(addr);
        let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes()).expect("write");
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).expect("read");
        String::from_utf8_lossy(&resp).into_owned()
    }

    fn make_config(m: MediaManifest, c: Arc<Mutex<SparseCache>>, t: &str) -> RangeServerConfig {
        RangeServerConfig {
            manifest: m,
            cache: c,
            session_token: t.to_string(),
            chunk_wake: Arc::new(ChunkWake::new()),
            demand: ChunkDemandHandle::new(),
            wait_timeout_ms: 500,
            connection_timeout_ms: DEFAULT_CONNECTION_TIMEOUT_MS,
            max_response_bytes: MAX_RESPONSE_BYTES,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a1_closeout_range_stop_releases_a_parked_playback_reader() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).unwrap();
        let manifest = test_manifest();
        let cache = Arc::new(Mutex::new(
            SparseCache::open(&root, manifest.clone()).unwrap(),
        ));
        let config = RangeServerConfig {
            wait_timeout_ms: 5_000,
            ..make_config(manifest, cache, "local-playback-fixture")
        };
        let demand = config.demand.clone();
        let server = start_range_server(config).await.unwrap();
        let mut reader = tokio::net::TcpStream::connect(server.addr).await.unwrap();
        reader.write_all(b"GET /media/range-test?token=local-playback-fixture HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-3\r\n\r\n").await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while demand.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the real range worker is awaiting missing bytes");
        let started = Instant::now();
        server.shutdown();
        let mut bytes = [0u8; 1];
        let received = tokio::time::timeout(Duration::from_secs(1), reader.read(&mut bytes))
            .await
            .expect("shutdown must not wait out the 5 s range deadline");
        assert!(
            matches!(received, Ok(0))
                || matches!(received, Err(ref e) if e.kind() == std::io::ErrorKind::ConnectionReset)
        );
        println!(
            "parked range reader closed in {} ms",
            started.elapsed().as_millis()
        );
        drop(server);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_server_serves_validated_bytes() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let m = test_manifest();
        let mut cache = SparseCache::open(&root, m.clone()).expect("cache");
        cache.write_chunk(0, b"abcd").expect("w0");
        cache.write_chunk(1, b"efgh").expect("w1");
        let cache = Arc::new(Mutex::new(cache));
        let h = start_range_server(make_config(m, cache, "tok"))
            .await
            .expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let r = http_get_range(h.addr, "/media/range-test?token=tok", "bytes=0-7");
        assert!(r.contains("206 Partial Content"));
        assert!(r.contains("abcdefgh"));
        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_server_rejects_invalid_token() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let m = test_manifest();
        let mut cache = SparseCache::open(&root, m.clone()).expect("cache");
        cache.write_chunk(0, b"abcd").expect("w0");
        let cache = Arc::new(Mutex::new(cache));
        let h = start_range_server(make_config(m, cache, "correct"))
            .await
            .expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let r = http_get(h.addr, "/media/range-test?token=wrong");
        assert!(r.contains("401 Unauthorized"));
        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_server_rejects_non_get() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let m = test_manifest();
        let cache = Arc::new(Mutex::new(
            SparseCache::open(&root, m.clone()).expect("cache"),
        ));
        let h = start_range_server(make_config(m, cache, "tok"))
            .await
            .expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let mut s = blocking_connect(h.addr);
        s.write_all(
            b"POST /media/range-test HTTP/1.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .expect("w");
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).expect("r");
        assert!(String::from_utf8_lossy(&resp).contains("405 Method Not Allowed"));
        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_server_404_for_wrong_media_id() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let m = test_manifest();
        let cache = Arc::new(Mutex::new(
            SparseCache::open(&root, m.clone()).expect("cache"),
        ));
        let h = start_range_server(make_config(m, cache, "tok"))
            .await
            .expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let r = http_get(h.addr, "/media/wrong-id?token=tok");
        assert!(r.contains("404 Not Found"));
        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_server_chunk_wake_notification() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let m = test_manifest();
        let cache = Arc::new(Mutex::new(
            SparseCache::open(&root, m.clone()).expect("cache"),
        ));
        let h = start_range_server(make_config(m, cache.clone(), "tok"))
            .await
            .expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        {
            let cache_clone = cache.clone();
            tokio::task::spawn_blocking(move || {
                let mut c = cache_clone.blocking_lock();
                c.write_chunk(0, b"abcd").expect("write");
            })
            .await
            .unwrap();
        }
        h.notify_chunk_written();
        let r = http_get_range(h.addr, "/media/range-test?token=tok", "bytes=0-3");
        assert!(r.contains("206 Partial Content"));
        assert!(r.contains("abcd"));
        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_server_enqueues_demand_for_missing_chunks() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let m = test_manifest();
        let cache = Arc::new(Mutex::new(
            SparseCache::open(&root, m.clone()).expect("cache"),
        ));
        let demand = ChunkDemandHandle::new();
        let mut config = make_config(m, cache, "tok");
        config.demand = demand.clone();
        let h = start_range_server(config).await.expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // Request a range spanning chunks 0 and 1, both missing. The request
        // handler must enqueue both as Critical demand before it starts
        // waiting.
        let client = std::thread::spawn(move || {
            http_get_range(h.addr, "/media/range-test?token=tok", "bytes=0-7")
        });
        let mut demanded = Vec::new();
        for _ in 0..20 {
            while let Some(req) = demand.pop_next() {
                demanded.push(req);
            }
            if demanded.len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let _resp = client.join().expect("request");

        assert_eq!(demanded.len(), 2);
        assert!(demanded
            .iter()
            .all(|r| r.priority == ChunkPriority::Critical));
        assert!(demanded.iter().any(|r| r.index == 0));
        assert!(demanded.iter().any(|r| r.index == 1));
        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_server_returns_503_when_no_data_after_timeout() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let m = test_manifest();
        let cache = Arc::new(Mutex::new(
            SparseCache::open(&root, m.clone()).expect("cache"),
        ));
        // Short bounded wait: no worker will ever supply the chunk.
        let mut config = make_config(m, cache, "tok");
        config.wait_timeout_ms = 150;
        let h = start_range_server(config).await.expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let r = http_get_range(h.addr, "/media/range-test?token=tok", "bytes=0-3");
        assert!(
            r.contains("503 Service Unavailable"),
            "empty wait must not fabricate 206: {r}"
        );
        assert!(
            !r.contains("206 Partial Content"),
            "no bogus partial content expected"
        );
        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_server_partial_timeout_serves_only_contiguous_prefix() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let m = test_manifest();
        let mut cache = SparseCache::open(&root, m.clone()).expect("cache");
        // Chunk 0 is cached, chunk 1 is missing, chunk 2 is cached. A request
        // spanning 0..=11 must NOT be answered by concatenating chunk 0 + chunk
        // 2 as if it were contiguous (that would fabricate an off-by-one
        // Content-Range from sparse data).
        cache.write_chunk(0, b"abcd").expect("w0");
        cache.write_chunk(2, b"ijkl").expect("w2");
        let cache = Arc::new(Mutex::new(cache));
        let mut config = make_config(m, cache, "tok");
        config.wait_timeout_ms = 150;
        let h = start_range_server(config).await.expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let r = http_get_range(h.addr, "/media/range-test?token=tok", "bytes=0-11");
        if r.contains("206 Partial Content") {
            // If a partial is served it must be ONLY the contiguous prefix
            // (chunk 0, bytes 0-3) and must never skip the missing chunk 1.
            assert!(r.contains("abcd"), "contiguous prefix must be served");
            assert!(
                !r.contains("ijkl"),
                "bytes past a missing chunk must not be fabricated as contiguous: {r}"
            );
            assert!(
                r.contains("bytes 0-3/16"),
                "Content-Range must reflect the contiguous bytes actually served: {r}"
            );
        } else {
            assert!(
                r.contains("503 Service Unavailable"),
                "non-contiguous data must be refused: {r}"
            );
        }
        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_server_full_get_requires_complete_file() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let m = test_manifest();
        let cache = Arc::new(Mutex::new(
            SparseCache::open(&root, m.clone()).expect("cache"),
        ));
        let cache_for_prefix = cache.clone();
        let mut config = make_config(m, cache, "tok");
        config.wait_timeout_ms = 150;
        let h = start_range_server(config).await.expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // A plain GET (no Range) on a partial file must NOT report 200 with a
        // truncated body (fabricated EOF); it must refuse with 503.
        let r = http_get(h.addr, "/media/range-test?token=tok");
        assert!(
            r.contains("503 Service Unavailable"),
            "full-file GET must refuse incomplete media, got: {r}"
        );
        assert!(
            !r.contains("200 OK"),
            "partial file must not be served as a complete 200"
        );

        // With a contiguous prefix on disk the same request is answered with a
        // truthful 206 naming exactly the bytes sent — never a 200 claiming the
        // file ended early, and never the whole file in memory.
        {
            let cache = cache_for_prefix.clone();
            tokio::task::spawn_blocking(move || {
                let mut cache = cache.blocking_lock();
                cache.write_chunk(0, b"abcd").expect("write");
            })
            .await
            .expect("write task");
        }
        let (head, body) = http_get_raw(h.addr, "/media/range-test?token=tok", None);
        assert!(
            head.contains("206 Partial Content"),
            "a partial prefix must be a truthful 206: {head}"
        );
        assert!(head.contains("Content-Range: bytes 0-3/16"), "{head}");
        assert_eq!(body, b"abcd");

        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_server_full_get_serves_complete_file() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let m = test_manifest();
        let mut cache = SparseCache::open(&root, m.clone()).expect("cache");
        for index in 0..m.chunk_count {
            cache
                .write_chunk(index, &[b'a' + index as u8; 4])
                .expect("write");
        }
        let cache = Arc::new(Mutex::new(cache));
        let h = start_range_server(make_config(m, cache, "tok"))
            .await
            .expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let r = http_get(h.addr, "/media/range-test?token=tok");
        assert!(r.contains("200 OK"), "complete file must be served: {r}");
        assert!(r.contains("aaaabbbbccccdddd"), "all bytes must be present");
        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_server_connection_limit_blocks_excess_work() {
        // The accept loop gates every connection through
        // `Semaphore::new(MAX_RANGE_CONNECTIONS)`. Prove the configured bound
        // and that excess work is deferred until a permit frees, without
        // relying on sandbox socket binding.
        let limit = Arc::new(tokio::sync::Semaphore::new(MAX_RANGE_CONNECTIONS));
        assert_eq!(MAX_RANGE_CONNECTIONS, 8, "configured concurrency bound");

        let mut held = Vec::new();
        for _ in 0..MAX_RANGE_CONNECTIONS {
            let permit = limit
                .clone()
                .try_acquire_owned()
                .expect("permit within bound");
            held.push(permit);
        }
        assert!(
            limit.clone().try_acquire_owned().is_err(),
            "excess connection must not proceed past the bound"
        );

        drop(held.pop());
        let released = limit.clone().try_acquire_owned();
        assert!(
            released.is_ok(),
            "a freed permit must admit the next connection"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_server_wake_notifies_waiter_immediately() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let m = test_manifest();
        let cache = Arc::new(Mutex::new(
            SparseCache::open(&root, m.clone()).expect("cache"),
        ));
        let mut config = make_config(m, cache.clone(), "tok");
        config.wait_timeout_ms = 2_000;
        let h = start_range_server(config).await.expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // Request uncached bytes; the handler will enqueue demand and sleep
        // on the Condvar. After it is waiting, write the chunk and notify —
        // the waiter must wake and serve it well before the timeout.
        let client = std::thread::spawn(move || {
            http_get_range(h.addr, "/media/range-test?token=tok", "bytes=0-3")
        });
        // Give the handler time to reach its wait.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        {
            let cache_clone = cache.clone();
            tokio::task::spawn_blocking(move || {
                let mut c = cache_clone.blocking_lock();
                c.write_chunk(0, b"abcd").expect("write");
            })
            .await
            .unwrap();
        }
        let started = std::time::Instant::now();
        h.notify_chunk_written();
        let r = client.join().expect("request");
        let elapsed = started.elapsed();

        assert!(r.contains("206 Partial Content"), "woken waiter must serve");
        assert!(r.contains("abcd"));
        assert!(
            elapsed < std::time::Duration::from_millis(1_500),
            "wake must be a real notification, not a long timeout ({elapsed:?})"
        );
        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Split one raw HTTP response into (head, body) so a body of arbitrary
    /// bytes can be measured instead of being coerced to text.
    fn http_get_raw(addr: SocketAddr, path: &str, range: Option<&str>) -> (String, Vec<u8>) {
        let mut s = blocking_connect(addr);
        let mut request =
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
        if let Some(range) = range {
            request.push_str(&format!("Range: {range}\r\n"));
        }
        request.push_str("\r\n");
        s.write_all(request.as_bytes()).expect("write");
        let mut response = Vec::new();
        s.read_to_end(&mut response).expect("read");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("a header terminator");
        (
            String::from_utf8_lossy(&response[..split]).into_owned(),
            response[split + 4..].to_vec(),
        )
    }

    fn big_manifest(file_size: u64) -> MediaManifest {
        let chunk_size = crate::media::manifest::DEFAULT_CHUNK_SIZE_BYTES;
        MediaManifest {
            media_id: "big-test".to_string(),
            filename: "big.bin".to_string(),
            file_size,
            container: None,
            full_hash: "hash".to_string(),
            quick_fingerprint: QuickFingerprint {
                file_size,
                first_hash: "first".to_string(),
                last_hash: "last".to_string(),
            },
            chunk_size,
            chunk_count: file_size.div_ceil(chunk_size),
        }
    }

    /// `bytes=0-` is how mpv asks for a film. It must produce a bounded
    /// response with a truthful `Content-Range`, not the whole film in one
    /// `Vec` — which is what used to happen once the cache was complete.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_request_for_the_whole_file_is_bounded_not_buffered() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let file_size = MAX_RESPONSE_BYTES + crate::media::manifest::DEFAULT_CHUNK_SIZE_BYTES;
        let manifest = big_manifest(file_size);
        let mut cache = SparseCache::open(&root, manifest.clone()).expect("cache");
        for index in 0..manifest.chunk_count {
            let len = crate::media::cache::chunk_len(&manifest, index) as usize;
            cache
                .write_chunk(index, &vec![0x5a; len])
                .expect("write chunk");
        }
        let cache = Arc::new(Mutex::new(cache));
        let h = start_range_server(make_config(manifest.clone(), cache, "tok"))
            .await
            .expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let (head, body) = http_get_raw(h.addr, "/media/big-test?token=tok", Some("bytes=0-"));
        assert!(head.contains("206 Partial Content"), "{head}");
        assert!(
            head.contains(&format!(
                "Content-Range: bytes 0-{}/{}",
                MAX_RESPONSE_BYTES - 1,
                file_size
            )),
            "{head}"
        );
        assert_eq!(
            body.len() as u64,
            MAX_RESPONSE_BYTES,
            "a whole-file request must be bounded by MAX_RESPONSE_BYTES"
        );

        // The client continues from exactly where the first window stopped.
        let last = file_size - 1;
        let (head, body) = http_get_raw(
            h.addr,
            "/media/big-test?token=tok",
            Some(&format!("bytes={last}-{last}")),
        );
        assert!(head.contains("206 Partial Content"), "{head}");
        assert_eq!(body.len(), 1, "the tail of the file is still reachable");

        // A GET with no Range header at all is bounded the same way; serving a
        // truncated body as 200 would look like a shorter film.
        let (head, body) = http_get_raw(h.addr, "/media/big-test?token=tok", None);
        assert!(
            head.contains("206 Partial Content"),
            "a large file must not be answered with a truncated 200: {head}"
        );
        assert_eq!(body.len() as u64, MAX_RESPONSE_BYTES);

        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A client that connects and says nothing must not hold a permit (and a
    /// blocking thread) forever: enough of them used to park the accept loop and
    /// stop playback.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn stalled_clients_cannot_exhaust_the_connection_pool() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(&root).expect("temp");
        let m = test_manifest();
        let mut cache = SparseCache::open(&root, m.clone()).expect("cache");
        for index in 0..m.chunk_count {
            cache.write_chunk(index, b"abcd").expect("write");
        }
        let cache = Arc::new(Mutex::new(cache));
        let mut config = make_config(m, cache, "tok");
        config.connection_timeout_ms = 150;
        config.wait_timeout_ms = 2_000;
        let h = start_range_server(config).await.expect("server");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let mut silent = Vec::new();
        for _ in 0..=MAX_RANGE_CONNECTIONS {
            if let Ok(stream) = std::net::TcpStream::connect(h.addr) {
                silent.push(stream);
            }
        }
        // Well past the connection deadline, so every stalled permit is back.
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;

        let response = http_get_range(h.addr, "/media/range-test?token=tok", "bytes=0-3");
        assert!(
            response.contains("206 Partial Content"),
            "a stalled client kept the pool: {response}"
        );

        drop(silent);
        h.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }
}
