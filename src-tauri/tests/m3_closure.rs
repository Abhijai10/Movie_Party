// ─── M3 Closure tests ──────────────────────────────────────────────────────────
// Demand-driven range fetch, binary QUIC bulk transfer over real loopback
// QUIC, lifecycle ownership/cleanup, and strict-sync authority proofs.
// ──────────────────────────────────────────────────────────────────────────────

mod common;

use std::sync::{Arc, OnceLock};

use tokio::sync::Mutex;

use movie_party_lib::app_runtime::{AppRuntime, AppSnapshot};
use movie_party_lib::identity::DeviceIdentity;
use movie_party_lib::media::cache::SparseCache;
use movie_party_lib::media::stream::range_server::{start_range_server, RangeServerConfig};
use movie_party_lib::media::transfer::{validate_chunk_packet, ChunkDemandHandle, ChunkPriority};
use movie_party_lib::network::quic::QuicClient;
use movie_party_lib::room::{
    invite_socket_addr, invite_to_credentials, parse_invite, MoviePartyInvite,
};

static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
fn env_lock() -> &'static Mutex<()> {
    ENV_LOCK.get_or_init(|| Mutex::new(()))
}

fn temp_media(size: usize) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("m3c_{}.mkv", uuid::Uuid::now_v7()));
    let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &data).expect("write fixture");
    path
}

fn invite_details(invite_code: &str) -> (MoviePartyInvite, std::net::SocketAddr) {
    let invite = parse_invite(invite_code).expect("parse invite");
    let addr = invite_socket_addr(&invite).expect("addr");
    (invite, addr)
}

fn http_get_range(addr: std::net::SocketAddr, path: &str, range: &str) -> (String, Vec<u8>) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .expect("rt");
    let req = format!(
        "GET {path} HTTP/1.1\r\nRange: {range}\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes()).expect("write");
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).expect("read");

    // Split headers from body at the first CRLFCRLF. The body is then sliced
    // by the declared Content-Length so binary payloads containing CRLFCRLF
    // sequences do not confuse the header boundary.
    let header_end = find_http_header_end(&raw).expect("header terminator");
    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let content_length = head
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            (k.trim().eq_ignore_ascii_case("content-length"))
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    let body = raw[header_end..]
        .iter()
        .copied()
        .take(content_length)
        .collect::<Vec<u8>>();
    (head, body)
}

fn find_http_header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

// ──────────────────────────────────────────────────────────────────────────────
// M3.1 — an uncached HTTP range request must cause an actual QUIC chunk fetch
// through the demand channel, and the requested bytes must then be served.
// ──────────────────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn uncached_http_range_triggers_real_quic_fetch_and_serves() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    let path = temp_media(2_500_000);
    let source = std::fs::read(&path).expect("read source");

    let host = common::isolated_runtime();
    let host_snap = host
        .create_local_party(Some(path.to_str().unwrap().to_string()), false)
        .await
        .expect("host");
    let invite_code = host_snap.room.invite_code.clone().expect("invite");
    let (invite, addr) = invite_details(&invite_code);
    let credentials = invite_to_credentials(&invite);
    let guest_identity = DeviceIdentity::new_ephemeral();
    let (client, _auth) = QuicClient::connect(
        addr,
        invite.server_certificate_fingerprint.clone(),
        credentials,
        guest_identity,
        "M3 Guest".to_string(),
    )
    .await
    .expect("connect");

    let manifest = client.fetch_local_media_manifest().await.expect("manifest");
    assert_eq!(
        manifest.media_id,
        host_snap.media.as_ref().unwrap().media_id
    );

    let cache_root = std::env::temp_dir().join(format!("m3c_cache_{}", uuid::Uuid::now_v7()));
    let cache = SparseCache::open(&cache_root, manifest.clone()).expect("cache");
    let cache_arc = Arc::new(Mutex::new(cache));
    let demand = ChunkDemandHandle::new();
    let chunk_wake = Arc::new(movie_party_lib::media::stream::range_server::ChunkWake::new());

    let token = "m3c-token";
    let range = start_range_server(RangeServerConfig {
        manifest: manifest.clone(),
        cache: cache_arc.clone(),
        session_token: token.to_string(),
        chunk_wake: chunk_wake.clone(),
        demand: demand.clone(),
        wait_timeout_ms: 5_000,
        connection_timeout_ms: 5_000,
        max_response_bytes: movie_party_lib::media::stream::range_server::MAX_RESPONSE_BYTES,
    })
    .await
    .expect("range server");

    // Spawn the production-shaped demand-driven transfer worker.
    let worker_demand = demand.clone();
    let worker_client = client.clone();
    let worker_cache = cache_arc.clone();
    let worker_manifest = manifest.clone();
    let worker_wake = chunk_wake.clone();
    let worker = tokio::spawn(async move {
        loop {
            let Some(request) = worker_demand.pop_next() else {
                worker_demand.notified().await;
                continue;
            };
            match worker_client
                .fetch_local_media_chunk(&worker_manifest.media_id, request.index)
                .await
            {
                Ok(packet) => {
                    if validate_chunk_packet(&worker_manifest, &packet).is_ok() {
                        let mut c = worker_cache.lock().await;
                        let _ = c.write_chunk(u64::from(packet.chunk_index), &packet.payload);
                        worker_wake.notify();
                    }
                    worker_demand.finish_fetch(request.index);
                }
                Err(_) => {
                    worker_demand.finish_fetch(request.index);
                    break;
                }
            }
        }
    });

    // Wait for the server to accept connections, then request a range that
    // covers the first full chunk — entirely uncached at this point.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let first_chunk_len = manifest.chunk_size.min(manifest.file_size);
    let (head, body) = http_get_range(
        range.addr,
        &format!("/media/{}?token={}", manifest.media_id, token),
        &format!("bytes=0-{}", first_chunk_len - 1),
    );
    assert!(
        head.contains("206 Partial Content"),
        "expected partial content: {head}"
    );
    assert_eq!(body.len() as u64, first_chunk_len, "served full chunk");
    let expected = &source[..first_chunk_len as usize];
    assert_eq!(body, expected, "served bytes must match the source file");

    worker.abort();
    range.shutdown();
    client.wait_idle().await;
    host.leave_party();
    let _ = std::fs::remove_dir_all(&cache_root);
    let _ = std::fs::remove_file(&path);
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m36b_replaced_host_movie_never_returns_new_bytes_under_old_media_id() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    let path = temp_media(192_000);
    let host = common::isolated_runtime();
    let s = host
        .create_local_party(Some(path.to_string_lossy().into_owned()), false)
        .await
        .unwrap();
    let (invite, addr) = invite_details(&s.room.invite_code.unwrap());
    let (client, _) = QuicClient::connect(
        addr,
        invite.server_certificate_fingerprint.clone(),
        invite_to_credentials(&invite),
        DeviceIdentity::new_ephemeral(),
        "Fixture participant".into(),
    )
    .await
    .unwrap();
    let first = client.fetch_local_media_manifest().await.unwrap();
    let p = client
        .fetch_local_media_chunk(&first.media_id, 0)
        .await
        .unwrap();
    assert_eq!(p.payload.len(), 192_000);
    // The owner replaces the original with a different, same-size movie in place.
    // An ordinary delayed receiver still holds the former manifest.
    std::fs::write(&path, vec![43u8; 192_000]).unwrap();
    let missing_chunk = client.fetch_local_media_chunk(&first.media_id, 0).await;
    assert!(
        missing_chunk.is_err(),
        "the host labelled replacement bytes with the old movie ID"
    );
    assert!(client
        .fetch_local_media_manifest_for(Some(&first.media_id))
        .await
        .is_err());
    let next = client.fetch_local_media_manifest().await.unwrap();
    assert_ne!(next.media_id, first.media_id);
    let p = client
        .fetch_local_media_chunk(&next.media_id, 0)
        .await
        .unwrap();
    validate_chunk_packet(&next, &p).unwrap();
    assert_eq!(p.payload, vec![43u8; 192_000]);
    client.wait_idle().await;
    host.leave_party();
    std::fs::remove_file(path).unwrap();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m36b_three_concurrent_guests_random_ranges_one_slow_all_make_progress() {
    use std::time::{Duration, Instant};
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    let path = temp_media(5 * 1_048_576 + 173);
    let source = std::sync::Arc::new(std::fs::read(&path).unwrap());
    let host = common::isolated_runtime();
    host.set_party_uplink_bps(Some(80_000_000));
    let s = host
        .create_local_party(Some(path.to_string_lossy().into_owned()), false)
        .await
        .unwrap();
    let (invite, addr) = invite_details(&s.room.invite_code.unwrap());
    let mut clients = Vec::new();
    for n in 0..3 {
        let (client, _) = QuicClient::connect(
            addr,
            invite.server_certificate_fingerprint.clone(),
            invite_to_credentials(&invite),
            DeviceIdentity::new_ephemeral(),
            format!("Fixture guest {n}"),
        )
        .await
        .unwrap();
        clients.push(client);
    }
    let gate = Arc::new(tokio::sync::Barrier::new(3));
    let mut jobs = Vec::new();
    for (n, client) in clients.into_iter().enumerate() {
        let (g, src) = (gate.clone(), source.clone());
        jobs.push(tokio::spawn(async move {
            let m = client.fetch_local_media_manifest().await.unwrap();
            g.wait().await;
            let began = Instant::now();
            let mut delivered = 0u64;
            let mut max_wait = Duration::ZERO;
            // A reproducible non-sequential seek trace, including the short final chunk.
            for j in [5, 1, 4, 0, 3, 2, 1, 5, 0, 4, 2, 3] {
                if n == 2 {
                    tokio::time::sleep(Duration::from_millis(65)).await;
                }
                let index = (j + n as u64) % m.chunk_count;
                let t = Instant::now();
                let packet = tokio::time::timeout(
                    Duration::from_secs(6),
                    client.fetch_local_media_chunk(&m.media_id, index),
                )
                .await
                .unwrap()
                .unwrap();
                validate_chunk_packet(&m, &packet).unwrap();
                let start = (index * m.chunk_size) as usize;
                let end = (start + m.chunk_size as usize).min(src.len());
                assert_eq!(packet.payload.as_slice(), &src[start..end]);
                delivered += packet.payload.len() as u64;
                max_wait = max_wait.max(t.elapsed());
            }
            (n, delivered, began.elapsed(), max_wait)
        }));
    }
    for job in jobs {
        let (n, got, t, w) = tokio::time::timeout(Duration::from_secs(30), job)
            .await
            .unwrap()
            .unwrap();
        assert!(got >= 10 * 1_048_576);
        eprintln!(
            "M36B guest={n} valid_bytes={got} elapsed_ms={} longest_request_ms={}",
            t.as_millis(),
            w.as_millis()
        );
    }
    host.leave_party();
    std::fs::remove_file(path).unwrap();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
}

/// Explicit resource soak; keep ordinary unit CI quick. Run the exact named
/// fixture with --ignored. No player windows, credentials, network peers or
/// large allocations: this serves the existing 4 MiB bounded range path.
#[cfg(target_os = "macos")]
#[ignore = "60 second real-time loopback range resource soak"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m36b_sixty_second_range_soak_tracks_memory_handles_and_growth() {
    use std::os::unix::fs::MetadataExt;
    use std::time::{Duration, Instant};
    let root = std::env::temp_dir().join(format!("m36b-soak-{}", uuid::Uuid::now_v7()));
    let path = temp_media(6 * 1_048_576 + 123);
    let m = movie_party_lib::media::manifest::build_manifest(&path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let mut c = SparseCache::open(&root, m.clone()).unwrap();
    for (i, chunk) in bytes.chunks(m.chunk_size as usize).enumerate() {
        c.write_chunk(i as u64, chunk).unwrap();
    }
    let p = c.data_path();
    let physical = || std::fs::metadata(&p).unwrap().blocks() * 512;
    let baseline = physical();
    let server = start_range_server(RangeServerConfig {
        manifest: m.clone(),
        cache: Arc::new(Mutex::new(c)),
        session_token: "soak".into(),
        chunk_wake: Arc::new(movie_party_lib::media::stream::range_server::ChunkWake::new()),
        demand: ChunkDemandHandle::new(),
        wait_timeout_ms: 1000,
        connection_timeout_ms: 2000,
        max_response_bytes: 128 * 1024,
    })
    .await
    .unwrap();
    let sample = || {
        let mut u: libc::rusage = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) }, 0);
        (
            std::fs::read_dir("/dev/fd").unwrap().count(),
            u.ru_maxrss as u64,
            physical(),
        )
    };
    let (addr, route) = (server.addr, format!("/media/{}?token=soak", m.media_id));
    let mut reads = 0u64;
    let mut samples = Vec::new();
    let mut idx = 3u64;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
        idx = idx.wrapping_mul(6364136223846793005).wrapping_add(1);
        let offset = idx % (m.file_size - 32_768);
        let request = format!("bytes={offset}-{}", offset + 32_767);
        let route = route.clone();
        let (h, body) = tokio::task::spawn_blocking(move || http_get_range(addr, &route, &request))
            .await
            .unwrap();
        assert!(h.contains("206 Partial Content"));
        assert_eq!(
            body.as_slice(),
            &bytes[offset as usize..offset as usize + 32_768]
        );
        reads += 1;
        if start.elapsed().as_secs() / 10 >= samples.len() as u64 {
            samples.push(sample());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    samples.push(sample());
    assert!(reads > 200);
    assert!(samples.iter().all(|v| v.2 == baseline));
    assert!(samples.last().unwrap().0 <= samples[1].0 + 4);
    assert!(
        samples.last().unwrap().1 <= samples[1].1 + 32 * 1024 * 1024,
        "rss grew continuously: {samples:?}"
    );
    eprintln!("M36B real range soak elapsed={}s requests={reads} bytes={} snapshots (fds, max_rss_B, sparse_alloc_B)={samples:?}",
        start.elapsed().as_secs(),reads*32768);
    server.shutdown();
    drop(server);
    tokio::time::timeout(Duration::from_secs(3), async {
        while tokio::net::TcpStream::connect(addr).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("listener released");
    std::fs::remove_dir_all(root).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m36b_rejoin_cycles_release_os_descriptors_range_workers_and_cache_writers() {
    use std::time::Duration;
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    let root = std::env::temp_dir().join(format!("m36b-rejoin-{}", uuid::Uuid::now_v7()));
    let path = temp_media(1_200_000);
    let host = common::isolated_runtime();
    let s = host
        .create_local_party(Some(path.to_string_lossy().into_owned()), false)
        .await
        .unwrap();
    let (invite, addr) = invite_details(&s.room.invite_code.unwrap());
    let identity = DeviceIdentity::new_ephemeral();
    let mut counts = Vec::new();
    let mut cache_sizes = Vec::new();
    for _ in 0..8 {
        let guest = common::isolated_runtime();
        guest.init_cache_root_for_test(root.clone());
        let (client, _) = QuicClient::connect(
            addr,
            invite.server_certificate_fingerprint.clone(),
            invite_to_credentials(&invite),
            identity.clone(),
            "Fixture returner".into(),
        )
        .await
        .unwrap();
        guest.inject_client_for_test(client);
        let s = guest.guest_fetch_media().await.unwrap();
        let m = s.media.unwrap();
        let owned = guest.debug_session_owned();
        assert!(
            owned.cache_owned
                && owned.range_server_owned
                && owned.transfer_worker_owned
                && owned.player_owned
        );
        guest.leave_party();
        let done = guest.debug_session_owned();
        assert!(
            !done.cache_owned
                && !done.range_server_owned
                && !done.transfer_worker_owned
                && !done.player_event_worker_owned
                && !done.player_owned
        );
        assert!(guest.client_for_test().is_none());
        drop(guest);
        // OS listener cleanup and aborts may complete after synchronous leave.
        let mut reacquired = false;
        for _ in 0..50 {
            if SparseCache::open(&root, m.clone()).is_ok() {
                reacquired = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(reacquired, "previous room still owns its writer");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        let dir = root.join(&m.media_id);
        cache_sizes.push(
            std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().metadata().unwrap().len())
                .sum::<u64>(),
        );
        #[cfg(target_os = "macos")]
        counts.push(std::fs::read_dir("/dev/fd").unwrap().count() as i64);
        #[cfg(not(target_os = "macos"))]
        counts.push(0i64);
    }
    assert!(cache_sizes.iter().all(|&size| size == cache_sizes[0]));
    assert!(
        counts.last().unwrap() <= &(counts[1] + 4),
        "FD growth across repeated leave/rejoin: {counts:?}"
    );
    eprintln!("M36B eight full guest joins/leaves: descriptors={counts:?}, logical_cache_bytes={cache_sizes:?}");
    host.leave_party();
    std::fs::remove_dir_all(root).unwrap();
    std::fs::remove_file(path).unwrap();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cache_write_contention_eventually_persists_chunk() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    let path = temp_media(1_200_000);
    let source = std::fs::read(&path).expect("read source");

    let host = common::isolated_runtime();
    let host_snap = host
        .create_local_party(Some(path.to_str().unwrap().to_string()), false)
        .await
        .expect("host");
    let invite_code = host_snap.room.invite_code.clone().expect("invite");
    let (invite, addr) = invite_details(&invite_code);
    let credentials = invite_to_credentials(&invite);
    let guest_identity = DeviceIdentity::new_ephemeral();
    let (client, _auth) = QuicClient::connect(
        addr,
        invite.server_certificate_fingerprint.clone(),
        credentials,
        guest_identity,
        "M3 Contention Guest".to_string(),
    )
    .await
    .expect("connect");

    let manifest = client.fetch_local_media_manifest().await.expect("manifest");
    let cache_root = std::env::temp_dir().join(format!("m3c_cont_{}", uuid::Uuid::now_v7()));
    let cache = SparseCache::open(&cache_root, manifest.clone()).expect("cache");
    let cache_arc = Arc::new(Mutex::new(cache));
    let demand = ChunkDemandHandle::new();
    let chunk_wake = Arc::new(movie_party_lib::media::stream::range_server::ChunkWake::new());

    let token = "cont-token";
    let range = start_range_server(RangeServerConfig {
        manifest: manifest.clone(),
        cache: cache_arc.clone(),
        session_token: token.to_string(),
        chunk_wake: chunk_wake.clone(),
        demand: demand.clone(),
        wait_timeout_ms: 5_000,
        connection_timeout_ms: 5_000,
        max_response_bytes: movie_party_lib::media::stream::range_server::MAX_RESPONSE_BYTES,
    })
    .await
    .expect("range server");

    // Pre-enqueue chunk 0 so the worker picks it up immediately.
    demand.request(0, ChunkPriority::Critical);

    // Spawn a task that holds the cache lock for 300ms, simulating
    // contention from the range server or a concurrent operation.
    let lock_holder = {
        let held_cache = cache_arc.clone();
        tokio::spawn(async move {
            let _guard = held_cache.lock().await;
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        })
    };

    // Wait until the lock is held, then start the worker.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let worker_demand = demand.clone();
    let worker_client = client.clone();
    let worker_cache = cache_arc.clone();
    let worker_manifest = manifest.clone();
    let worker_wake = chunk_wake.clone();
    let worker = tokio::spawn(async move {
        loop {
            let Some(request) = worker_demand.pop_next() else {
                worker_demand.notified().await;
                continue;
            };
            match worker_client
                .fetch_local_media_chunk(&worker_manifest.media_id, request.index)
                .await
            {
                Ok(packet) => {
                    if validate_chunk_packet(&worker_manifest, &packet).is_ok() {
                        let mut c = worker_cache.lock().await;
                        let _ = c.write_chunk(u64::from(packet.chunk_index), &packet.payload);
                        worker_wake.notify();
                    }
                    worker_demand.finish_fetch(request.index);
                }
                Err(_) => {
                    worker_demand.finish_fetch(request.index);
                    break;
                }
            }
        }
    });

    // Wait for the lock holder to release and the worker to complete.
    let _ = lock_holder.await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Verify the chunk was eventually persisted despite the contention.
    let mut available = false;
    for _ in 0..20 {
        let mut c = cache_arc.lock().await;
        if c.chunk_map().is_available(0) {
            let read = c
                .read_range(0, manifest.chunk_size.min(manifest.file_size))
                .expect("read")
                .expect("data");
            assert_eq!(
                read,
                &source[..read.len()],
                "persisted bytes must match source"
            );
            available = true;
            break;
        }
        drop(c);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(available, "chunk 0 must be persisted after contention");

    worker.abort();
    range.shutdown();
    client.wait_idle().await;
    host.leave_party();
    let _ = std::fs::remove_dir_all(&cache_root);
    let _ = std::fs::remove_file(&path);
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn distant_seek_repioritizes_demand_before_background() {
    let _guard = env_lock().lock().await;
    let demand = ChunkDemandHandle::new();

    // Background prefetch enqueues the whole early window first.
    for index in 0..10 {
        demand.request(index, ChunkPriority::Background);
    }
    // A seek to a distant region arrives afterwards.
    demand.request(240, ChunkPriority::Critical);

    let first = demand.pop_next().expect("first");
    assert_eq!(
        first.index, 240,
        "critical distant chunk must outrank background"
    );
    assert_eq!(first.priority, ChunkPriority::Critical);
    let second = demand.pop_next().expect("second");
    assert_eq!(second.index, 0, "background then proceeds in order");
}

#[test]
fn duplicate_range_demands_deduplicate() {
    let demand = ChunkDemandHandle::new();
    demand.request(12, ChunkPriority::Critical);
    demand.request(12, ChunkPriority::Critical);
    demand.request(12, ChunkPriority::Background);
    let first = demand.pop_next().expect("pop");
    assert_eq!(first.index, 12);
    assert!(
        demand.is_empty(),
        "duplicate demands must collapse to one fetch"
    );
}

// ──────────────────────────────────────────────────────────────────────────────
// M3.3 — Local Perfect session ownership and lifecycle cleanup.
// ──────────────────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guest_fetch_media_owns_session_and_leave_releases_everything() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    let path = temp_media(1_200_000);

    let host = common::isolated_runtime();
    let host_snap = host
        .create_local_party(Some(path.to_str().unwrap().to_string()), false)
        .await
        .expect("host");
    let invite_code = host_snap.room.invite_code.clone().expect("invite");
    let (invite, addr) = invite_details(&invite_code);
    let credentials = invite_to_credentials(&invite);
    let guest_identity = DeviceIdentity::new_ephemeral();
    let (client, _auth) = QuicClient::connect(
        addr,
        invite.server_certificate_fingerprint.clone(),
        credentials,
        guest_identity,
        "M3 Lifecycle Guest".to_string(),
    )
    .await
    .expect("connect");

    let guest = common::isolated_runtime();
    // Install the live client so guest_fetch_media has a transport.
    guest.inject_client_for_test(client);
    let fetch = guest.guest_fetch_media().await.expect("guest fetch");
    assert!(
        fetch.media.is_some(),
        "manifest must be owned by the session"
    );

    // The session owns: manifest, cache, range server, transfer worker, player.
    let owned = guest.debug_session_owned();
    assert!(owned.cache_owned, "guest must own the sparse cache");
    assert!(owned.range_server_owned, "guest must own the range server");
    assert!(
        owned.transfer_worker_owned,
        "guest must own the transfer worker"
    );
    assert!(
        owned.player_event_worker_owned,
        "guest must own the player event worker"
    );
    assert!(owned.player_owned, "guest must own the player");

    // Leave: range server stops, cache released, worker aborted, player closed.
    guest.leave_party();
    let after = guest.debug_session_owned();
    assert!(!after.cache_owned);
    assert!(!after.range_server_owned);
    assert!(!after.transfer_worker_owned);
    assert!(!after.player_event_worker_owned);
    assert!(!after.player_owned);

    // After leave there is no client, so no stale worker can write anything.
    assert!(
        guest.client_for_test().is_none(),
        "no client must remain after leave"
    );
    host.leave_party();
    let _ = std::fs::remove_file(&path);
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconnect_reuses_single_session_worker() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    let path = temp_media(1_100_000);

    let host = common::isolated_runtime();
    let host_snap = host
        .create_local_party(Some(path.to_str().unwrap().to_string()), false)
        .await
        .expect("host");
    let invite_code = host_snap.room.invite_code.clone().expect("invite");
    let (invite, addr) = invite_details(&invite_code);
    let credentials = invite_to_credentials(&invite);

    let guest = common::isolated_runtime();
    // MP-18: the host admits exactly one authenticated peer. A reconnect is the
    // *same* guest, so both connections must present the same device identity —
    // which is what production does, since the guest's identity is persisted
    // rather than regenerated per connection. This fixture used to call
    // `new_ephemeral()` inside the helper, making the "replacement" a second,
    // different peer; the host now correctly refuses that.
    let guest_identity = DeviceIdentity::new_ephemeral();
    async fn connect_guest(
        guest: AppRuntime,
        identity: DeviceIdentity,
        addr: std::net::SocketAddr,
        fingerprint: String,
        credentials: movie_party_lib::network::quic::RoomCredentials,
    ) {
        let (client, _auth) = QuicClient::connect(
            addr,
            fingerprint,
            credentials,
            identity,
            "Reconnect Guest".to_string(),
        )
        .await
        .expect("connect");
        guest.inject_client_for_test(client);
        guest.guest_fetch_media().await.expect("fetch");
    }

    connect_guest(
        guest.clone(),
        guest_identity.clone(),
        addr,
        invite.server_certificate_fingerprint.clone(),
        credentials.clone(),
    )
    .await;
    assert!(guest.debug_session_owned().transfer_worker_owned);

    // Replacement: a fresh join replaces the running session. guest_fetch_media
    // must abort the old worker before installing a new one.
    connect_guest(
        guest.clone(),
        guest_identity,
        addr,
        invite.server_certificate_fingerprint.clone(),
        credentials.clone(),
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let owned = guest.debug_session_owned();
    assert!(
        owned.transfer_worker_owned,
        "new session worker must be live"
    );
    assert!(!owned.old_worker_alive, "old session worker must be dead");
    assert!(owned.cache_owned);
    assert!(owned.range_server_owned);
    assert!(owned.player_event_worker_owned);
    assert!(guest.client_for_test().is_some());

    guest.leave_party();
    host.leave_party();
    let _ = std::fs::remove_file(&path);
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
}

/// Poll for a predicate on the host snapshot with a timeout.
fn poll_host(host: &AppRuntime, deadline: std::time::Duration, pred: fn(&AppSnapshot) -> bool) {
    let start = std::time::Instant::now();
    while !pred(&host.snapshot()) {
        if start.elapsed() > deadline {
            panic!("host predicate not satisfied within {:?}", deadline);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Poll for a predicate on the guest snapshot with a timeout.
fn poll_guest(guest: &AppRuntime, deadline: std::time::Duration, pred: fn(&AppSnapshot) -> bool) {
    let start = std::time::Instant::now();
    while !pred(&guest.snapshot()) {
        if start.elapsed() > deadline {
            panic!("guest predicate not satisfied within {:?}", deadline);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

// ──────────────────────────────────────────────────────────────────────────────
// M3.4 — Strict sync remains the only authority: guest starvation pauses BOTH
// sides; refill requires a fresh readiness consensus to resume; no independent
// Local Perfect auto-resume.
// ──────────────────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guest_starvation_pauses_host_and_guest_with_consensus_resume() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    let path = temp_media(1_000_000);

    let host = common::isolated_runtime();
    let host_snap = host
        .create_local_party(Some(path.to_str().unwrap().to_string()), false)
        .await
        .expect("host");
    let invite_code = host_snap.room.invite_code.clone().expect("invite");
    let (_invite, _addr) = invite_details(&invite_code);

    let guest = common::isolated_runtime();
    guest
        .join_party(invite_code.clone())
        .await
        .expect("guest join");

    // Let the auto media fetch complete so the guest owns a live session.
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if guest.snapshot().media.is_some() {
            break;
        }
    }
    assert!(guest.snapshot().media.is_some(), "guest must have media");

    // Both sides establish genuine readiness through the coordinator, then
    // start playback through the distributed play protocol.  The host
    // coordinator must learn the guest's readiness via the QUIC ReadyState
    // round trip before the play protocol can commit.
    poll_guest(&guest, std::time::Duration::from_secs(30), |s| {
        s.participants
            .iter()
            .any(|p| p.role == "GUEST" && p.media_ready)
    });
    // This deliberately non-media fixture tests protocol starvation, not
    // native decode. Fresh readiness observes an explicit deterministic
    // headless decoder; real independent decode has separate test targets.
    guest
        .install_buffered_protocol_fixture_for_test(Arc::new(std::sync::Mutex::new(
            common::BufferedProtocolPlayer::new(),
        )))
        .expect("loopback guest has explicit protocol decoder fixture");
    guest.report_buffer_status(0, 8_000, false);
    guest.set_ready();
    host.set_ready();
    poll_host(&host, std::time::Duration::from_secs(30), |s| {
        s.room.state == "READYCHECK"
    });
    host.enter_cinema();
    host.resume_playback();
    poll_host(&host, std::time::Duration::from_secs(30), |s| {
        s.sync.room_state == "PLAYING"
    });
    let host_snap = host.snapshot();
    assert_eq!(host_snap.sync.room_state, "PLAYING");

    // Guest cannot provide required playback bytes → starvation event.
    guest.report_buffer_status(1_200, 0, true);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;

    let host_stalled = host.snapshot();
    let guest_stalled = guest.snapshot();
    assert!(
        host_stalled.sync.strict_sync_paused,
        "host must pause under strict sync"
    );
    assert_eq!(host_stalled.sync.room_state, "BUFFERING");
    assert!(
        guest_stalled.sync.strict_sync_paused,
        "guest must pause under strict sync"
    );

    // Refill: buffer recovered. Recovery must NOT auto-resume playback.
    guest.report_buffer_status(1_200, 8_000, false);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let host_recovered = host.snapshot();
    assert!(
        host_recovered.sync.room_state != "PLAYING",
        "recovery must not auto-resume (got {})",
        host_recovered.sync.room_state
    );

    // Fresh readiness consensus drives the synchronized resume.
    host.set_ready();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    guest.set_ready();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    host.resume_playback();
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;

    let host_final = host.snapshot();
    assert_eq!(
        host_final.sync.room_state, "PLAYING",
        "synchronized resume requires readiness consensus (state={}, err={:?})",
        host_final.sync.room_state, host_final.player.error_message
    );
    assert!(!host_final.sync.strict_sync_paused);

    guest.leave_party();
    host.leave_party();
    let _ = std::fs::remove_file(&path);
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
}
