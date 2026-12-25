//! Disposable generated-media HTTP/1.1 origin. Used for identical old/new
//! transport measurements, not for external media, accounts or device access.
use super::*;
use crate::media::player::{LocalPlayer, MpvPlayer, PlayerState};
use std::{
    io::ErrorKind,
    net::{SocketAddr, TcpListener, TcpStream},
    sync::atomic::AtomicUsize,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone)]
struct Pacing {
    delay: Duration,
    chunk_delay: Duration,
    flip: Option<(usize, Arc<AtomicBool>)>,
}
struct Origin {
    address: SocketAddr,
    webm: bool,
    requests: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
    transferred: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Origin {
    fn start(bytes: Vec<u8>, delay: Duration, chunk_delay: Duration) -> Self {
        Self::start_shaped(
            bytes,
            Pacing {
                delay,
                chunk_delay,
                flip: None,
            },
        )
    }
    fn start_shaped(bytes: Vec<u8>, pacing: Pacing) -> Self {
        let webm = bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let connections = Arc::new(AtomicUsize::new(0));
        let transferred = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (r, c, sent, retired) = (
            requests.clone(),
            connections.clone(),
            transferred.clone(),
            stop.clone(),
        );
        let worker = thread::spawn(move || {
            let bytes = Arc::new(bytes);
            let mut children = Vec::new();
            while !retired.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((socket, _)) => {
                        c.fetch_add(1, Ordering::Relaxed);
                        let (r, bytes, sent, retired) =
                            (r.clone(), bytes.clone(), sent.clone(), retired.clone());
                        assert!(children.len() < 256, "fixture connection cap");
                        let pacing = pacing.clone();
                        children.push(thread::spawn(move || {
                            let _ = serve(socket, &bytes, &r, &sent, &retired, &pacing);
                        }));
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(e) => panic!("owned fixture accept: {e}"),
                }
            }
            for child in children {
                child.join().unwrap();
            }
        });
        Self {
            address,
            webm,
            requests,
            connections,
            transferred,
            stop,
            worker: Some(worker),
        }
    }

    fn url(&self) -> String {
        format!(
            "http://{}/generated.{}",
            self.address,
            if self.webm { "webm" } else { "mp4" }
        )
    }
    fn route(&self) -> Destination {
        Destination::fixture(self.address)
    }
}

impl Drop for Origin {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap();
    }
}

fn serve(
    mut socket: TcpStream,
    bytes: &[u8],
    requests: &AtomicUsize,
    transferred: &AtomicUsize,
    retired: &AtomicBool,
    pacing: &Pacing,
) -> std::io::Result<()> {
    socket.set_nonblocking(false)?;
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut input = BufReader::new(socket.try_clone()?);
    let tag = "\"generated-immutable\"";
    let webm = bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]);
    let typ = if webm { "video/webm" } else { "video/mp4" };
    let request = if webm {
        "GET /generated.webm HTTP/1.1"
    } else {
        "GET /generated.mp4 HTTP/1.1"
    };
    while !retired.load(Ordering::Relaxed) {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        if !line.starts_with(request) {
            return Ok(());
        }
        let mut bounds = None;
        let mut validator = None;
        let mut close = false;
        loop {
            line.clear();
            if input.read_line(&mut line)? == 0 {
                return Ok(());
            }
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                match name.to_ascii_lowercase().as_str() {
                    "range" => {
                        bounds = value
                            .trim()
                            .strip_prefix("bytes=")
                            .and_then(|v| v.split_once('-'))
                            .and_then(|(a, b)| a.parse::<usize>().ok().zip(b.parse::<usize>().ok()))
                    }
                    "if-match" => validator = Some(value.trim().to_owned()),
                    "connection" => close = value.trim().eq_ignore_ascii_case("close"),
                    _ => {}
                }
            }
        }
        requests.fetch_add(1, Ordering::Relaxed);
        if validator.as_deref().is_some_and(|actual| actual != tag) {
            return Ok(());
        }
        let (start, end) = bounds.expect("bounded range");
        let end = end.min(bytes.len() - 1);
        let data = &bytes[start..=end];
        thread::sleep(pacing.delay);
        write!(socket, "HTTP/1.1 206 Partial Content\r\nContent-Type: {typ}\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nETag: {tag}\r\nConnection: {}\r\n\r\n", data.len(), bytes.len(), if close { "close" } else { "keep-alive" })?;
        for (index, chunk) in data.chunks(64 * 1024).enumerate() {
            let start = start + index * 64 * 1024;
            if let Some((offset, _)) = pacing.flip.as_ref().filter(|(offset, flag)| {
                (start..start + chunk.len()).contains(offset) && flag.load(Ordering::Relaxed)
            }) {
                let mut mutated = chunk.to_vec();
                mutated[*offset - start] ^= 1;
                socket.write_all(&mutated)?;
            } else {
                socket.write_all(chunk)?;
            }
            transferred.fetch_add(chunk.len(), Ordering::Relaxed);
            thread::sleep(pacing.chunk_delay);
        }
        if close {
            break;
        }
    }
    Ok(())
}

fn usage(who: libc::c_int) -> (f64, i64) {
    let mut resource = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    assert_eq!(unsafe { libc::getrusage(who, resource.as_mut_ptr()) }, 0);
    let r = unsafe { resource.assume_init() };
    let seconds = |v: libc::timeval| v.tv_sec as f64 + v.tv_usec as f64 / 1_000_000.0;
    (seconds(r.ru_utime) + seconds(r.ru_stime), r.ru_maxrss)
}

#[test]
#[ignore = "45-second generated fixture and explicit benchmark session required"]
fn m37a_generated_high_bitrate_seek_and_sustained_playback() {
    let bytes =
        std::fs::read(std::env::var_os("MP_M37A_MEDIA").expect("owned generated clip")).unwrap();
    let byte_count = bytes.len();
    let digest = format!("{:x}", Sha256::digest(&bytes));
    assert!(
        byte_count > 20 * 1024 * 1024,
        "representative actual bitrate, not just encoder target"
    );
    let child_start = usage(libc::RUSAGE_CHILDREN).0;
    let self_start = usage(libc::RUSAGE_SELF).0;
    let process_start = RANGE_SUBPROCESSES.load(Ordering::Relaxed);
    // 12 ms per request plus ~26 Mbps paced body; localhost only.
    let origin = Origin::start(bytes, Duration::from_millis(12), Duration::from_millis(20));
    let started = Instant::now();
    let source = DirectMedia::probe(&origin.url(), origin.route()).unwrap();
    let probe_ms = started.elapsed().as_millis();
    let mut player = MpvPlayer::prepare_direct(source.clone()).expect("actual preroll");
    let first_frame_ms = started.elapsed().as_millis();
    let duration = player.duration().unwrap();
    assert!(duration >= 44_000);
    assert_eq!(player.video_height(), Some(360));
    player.set_volume(0.0).unwrap();

    let mut seekers = Vec::new();
    for pos in [32_000, 3_000, 41_000, 8_000, 22_000, 1_000] {
        let seek_start = Instant::now();
        player.verify_direct_seek(pos).unwrap();
        seekers.push(seek_start.elapsed().as_millis());
    }
    player.play().unwrap();
    let run = Instant::now();
    let mut frames = 0_u64;
    let mut stalls = 0u32;
    let mut buffering = false;
    while run.elapsed() < Duration::from_secs(32) {
        frames += u64::from(player.render_next_frame().is_some());
        let snap = player.snapshot();
        let next_buffering = snap.state == PlayerState::Buffering;
        stalls += u32::from(next_buffering && !buffering);
        buffering = next_buffering;
        assert_ne!(snap.state, PlayerState::Error);
        thread::sleep(Duration::from_millis(12));
    }
    let position = player.snapshot().position_ms;
    let elapsed_ms = run.elapsed().as_millis();
    let drops = player.dropped_frames();
    player.close();
    assert!(
        position >= 28_000,
        "actual decoded playback stayed moving: {position}"
    );
    assert!(frames > 300, "actual presentation frames");
    assert!(source.failure().is_none());
    let (cpu, rss) = usage(libc::RUSAGE_SELF);
    let (child_cpu, child_peak) = usage(libc::RUSAGE_CHILDREN);
    eprintln!("M37A_PERF bytes={byte_count} sha256={digest} duration_ms={duration} actual_mbps={:.2} probe_ms={probe_ms} first_frame_ms={first_frame_ms} seek_ms={seekers:?} steady_ms={elapsed_ms} position_ms={position} rendered_updates={frames} buffering_entries={stalls} mpv_drops={drops:?} requests={} connections={} transferred={} subprocesses={} cpu_self_s={:.3} cpu_children_s={:.3} peak_self_bytes={rss} peak_child_bytes={child_peak}",
        byte_count as f64 * 8.0 / duration as f64 / 1000.0,
        origin.requests.load(Ordering::Relaxed), origin.connections.load(Ordering::Relaxed),
        origin.transferred.load(Ordering::Relaxed),
        RANGE_SUBPROCESSES.load(Ordering::Relaxed)-process_start,
        cpu-self_start, child_cpu-child_start);
}

/// Preserve actual H.264/AAC timeline, but include a valid sizeable free atom.
/// Two versions may differ outside every sampled window without differing in
/// length or decoded duration. This is not a whole-file hash in sampled mode.
pub(crate) fn padded_clip() -> Vec<u8> {
    let mut clip = super::fixtures::Origin::CLIP.to_vec();
    let len = 6 * BLOCK as u32;
    clip.extend_from_slice(&len.to_be_bytes());
    clip.extend_from_slice(b"free");
    clip.resize(clip.len() + len as usize - 8, 0);
    clip
}

#[test]
fn m37a_pool_coalesces_concurrent_misses_and_bounds_cache() {
    let bytes = padded_clip();
    let origin = Origin::start(bytes.clone(), Duration::from_millis(8), Duration::ZERO);
    let source = DirectMedia::probe(&origin.url(), origin.route()).unwrap();
    assert_eq!(origin.requests.load(Ordering::Relaxed), 5);
    assert_eq!(
        origin.connections.load(Ordering::Relaxed),
        1,
        "five independent samples reuse one pinned socket"
    );
    let threads = std::sync::Barrier::new(3);
    thread::scope(|scope| {
        for _ in 0..2 {
            let (source, threads, bytes) = (&source, &threads, &bytes);
            scope.spawn(move || {
                let mut buffer = [0; 4096];
                threads.wait();
                assert_eq!(
                    source
                        .read(BLOCK + 3, &mut buffer, &AtomicBool::new(false))
                        .unwrap(),
                    4096
                );
                assert_eq!(&buffer, &bytes[BLOCK as usize + 3..BLOCK as usize + 4099]);
            });
        }
        threads.wait();
    });
    assert_eq!(
        origin.requests.load(Ordering::Relaxed),
        6,
        "two simultaneous misses coalesce into one"
    );
    for block in [0, 2, 3, 4, 5, 6] {
        source
            .read(block * BLOCK, &mut [0u8; 64], &AtomicBool::new(false))
            .unwrap();
        assert!(source.cache.lock().unwrap().len() <= CACHE_BLOCKS);
    }
    assert_eq!(origin.connections.load(Ordering::Relaxed), 1);
    assert_eq!(source.cache.lock().unwrap().len(), CACHE_BLOCKS);
    assert!(!source.completely_cached());
}

#[test]
fn m37a_exact_hash_distinguishes_unsampled_same_timeline_files_and_later_reads() {
    let bytes = padded_clip();
    let offset = 320 * 1024;
    let mut other = bytes.clone();
    other[offset] ^= 1;
    let first = Origin::start(bytes.clone(), Duration::ZERO, Duration::ZERO);
    let second = Origin::start(other, Duration::ZERO, Duration::ZERO);
    let sampled = DirectMedia::probe(&first.url(), first.route()).unwrap();
    let other_sample = DirectMedia::probe(&second.url(), second.route()).unwrap();
    assert_eq!(
        first.transferred.load(Ordering::Relaxed),
        5 * SAMPLE as usize
    );
    assert!(!sampled.identity(3000).is_exact());
    let mut a = MpvPlayer::prepare_direct(sampled.clone()).unwrap();
    let duration = a.duration().unwrap();
    a.close();
    let mut b = MpvPlayer::prepare_direct(other_sample.clone()).unwrap();
    let second_duration = b.duration().unwrap();
    b.close();
    assert_eq!(duration, second_duration);
    assert!(sampled
        .identity(duration)
        .matches(&other_sample.identity(second_duration)));
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let exact = DirectMedia::probe_cancellable(
        &first.url(),
        first.route(),
        Some(&digest),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(exact.identity(duration).is_exact());
    assert_eq!(exact.identity(duration).fingerprint, digest);
    assert!(!exact
        .identity(duration)
        .matches(&sampled.identity(duration)));
    assert_eq!(
        DirectMedia::probe_cancellable(
            &second.url(),
            second.route(),
            Some(&digest),
            &AtomicBool::new(false)
        )
        .err(),
        Some(DirectError::DigestMismatch)
    );
    let flip = Arc::new(AtomicBool::new(false));
    let changed = Origin::start_shaped(
        bytes,
        Pacing {
            delay: Duration::ZERO,
            chunk_delay: Duration::ZERO,
            flip: Some((offset, flip.clone())),
        },
    );
    let source = DirectMedia::probe(
        &format!("{}#sha256={digest}", changed.url()),
        changed.route(),
    )
    .unwrap();
    assert!(source
        .exact_blocks
        .as_ref()
        .is_some_and(|blocks| blocks.len() == 7));
    // Whole-file mode only retains its final four blocks. Even with the same
    // strong HTTP validator, unseen refetched bytes must match their digest.
    flip.store(true, Ordering::Relaxed);
    let mut output = [0x55; 64];
    assert_eq!(
        source.read(offset as u64, &mut output, &AtomicBool::new(false)),
        Err(DirectError::Changed)
    );
    assert_eq!(
        output, [0x55; 64],
        "unverified bytes never reached the decoder"
    );
    eprintln!("M37A sampled same length/timeline {} ms; whole-file hash refused unsampled difference and post-verify changed block", duration);
}

#[test]
fn m37a_cancel_in_progress_http_does_not_complete_or_start_a_subprocess() {
    let origin = Origin::start(padded_clip(), Duration::from_secs(3), Duration::ZERO);
    let cancel = AtomicBool::new(false);
    let mut session = RangeSession::new(
        origin.route(),
        parse_user_url(&origin.url()).unwrap(),
        &cancel,
    )
    .unwrap();
    let started = Instant::now();
    thread::scope(|scope| {
        scope.spawn(|| {
            while origin.requests.load(Ordering::Relaxed) == 0 {
                assert!(started.elapsed() < Duration::from_secs(2));
                thread::sleep(Duration::from_millis(5));
            }
            cancel.store(true, Ordering::Relaxed);
        });
        assert!(matches!(
            session.request(0, SAMPLE - 1, None, &cancel),
            Err(DirectError::Superseded)
        ));
    });
    let ms = started.elapsed().as_millis();
    assert!(ms < 2_500, "actual in-flight cancellation, took {ms}ms");
    assert_eq!(origin.requests.load(Ordering::Relaxed), 1);
    eprintln!("M37A in-flight range cancellation {ms}ms");
}

// Same bytes, request schedule, HTTP pacing, machine and process; the
// test-only legacy transport calls the previously reviewed macOS curl
// executable. The production macOS dispatch never calls it.
#[test]
#[ignore = "explicit same-transport comparison uses generated high-bitrate fixture"]
fn m37a_identical_transport_only_comparison() {
    let bytes =
        std::fs::read(std::env::var_os("MP_M37A_MEDIA").expect("owned generated clip")).unwrap();
    assert!(bytes.len() > 40 * BLOCK as usize);
    let offsets: Vec<_> = [
        0, 1, 2, 3, 17, 18, 19, 4, 5, 6, 7, 32, 11, 12, 13, 14, 5, 6, 8, 23, 24, 25, 0, 1,
    ]
    .into_iter()
    .map(|index| index * BLOCK)
    .collect();
    let cancel = AtomicBool::new(false);
    // Measure the one-time native initialization explicitly, separate from
    // already-initialized steady transfer; the real-pipeline test includes it.
    let setup = Instant::now();
    let mut native = macos_http::Client::new().unwrap();
    let init_ms = setup.elapsed().as_millis();
    let mut results = Vec::new();
    for native_mode in [false, true, false, true] {
        let origin = Origin::start(bytes.clone(), Duration::from_millis(12), Duration::ZERO);
        let target = origin
            .route()
            .pin(parse_user_url(&origin.url()).unwrap())
            .unwrap();
        let start = Instant::now();
        let self_before = usage(libc::RUSAGE_SELF).0;
        let child_before = usage(libc::RUSAGE_CHILDREN).0;
        let subprocess_before = RANGE_SUBPROCESSES.load(Ordering::Relaxed);
        for offset in &offsets {
            let end = offset + BLOCK - 1;
            let result = if native_mode {
                native.request(
                    &target,
                    *offset,
                    end,
                    Some("\"generated-immutable\""),
                    &cancel,
                )
            } else {
                range_request(&target, *offset, end, Some("\"generated-immutable\""))
            }
            .unwrap();
            assert_eq!(
                range_total(&result, *offset, end).unwrap(),
                bytes.len() as u64
            );
            assert_eq!(result.bytes, bytes[*offset as usize..=end as usize]);
        }
        let elapsed_ms = start.elapsed().as_millis();
        let cpu_self = usage(libc::RUSAGE_SELF).0 - self_before;
        let cpu_child = usage(libc::RUSAGE_CHILDREN).0 - child_before;
        let requests = origin.requests.load(Ordering::Relaxed);
        let sockets = origin.connections.load(Ordering::Relaxed);
        let spawned = RANGE_SUBPROCESSES.load(Ordering::Relaxed) - subprocess_before;
        assert_eq!(requests, offsets.len());
        assert_eq!(spawned, if native_mode { 0 } else { offsets.len() });
        assert_eq!(sockets, if native_mode { 1 } else { offsets.len() });
        eprintln!("M37A_TRANSPORT_ONLY native={native_mode} native_initialization_ms={init_ms} requests={requests} tcp_sockets={sockets} subprocesses={spawned} bytes={} wall_ms={elapsed_ms} cpu_self_s={cpu_self:.3} cpu_children_s={cpu_child:.3}",offsets.len() as u64*BLOCK);
        results.push((native_mode, elapsed_ms, cpu_self + cpu_child));
        // This test has a new origin/pin each iteration, just as production
        // retires the pool on changed target. Drop it before stopping origin.
        native = macos_http::Client::new().unwrap();
    }
    assert_eq!(results.len(), 4);
}

#[test]
fn m41e_inflight_deadline_and_exact_progress_cancellation_retry() {
    let slow = Origin::start(padded_clip(), Duration::from_secs(3), Duration::ZERO);
    let cancel = AtomicBool::new(false);
    let mut session =
        RangeSession::new(slow.route(), parse_user_url(&slow.url()).unwrap(), &cancel).unwrap();
    let start = Instant::now();
    session.deadline = Some(start + Duration::from_millis(180));
    let refused = session.request(0, SAMPLE - 1, None, &cancel).err();
    let elapsed = start.elapsed().as_millis();
    assert_eq!(refused, Some(DirectError::VerificationTimeout));
    assert!(elapsed < 700, "actual bounded request {elapsed}ms");
    assert_eq!(slow.requests.load(Ordering::Relaxed), 1);
    eprintln!("M41E 180ms remaining in-flight budget: actual {elapsed}ms");
    drop(session);
    drop(slow);

    let bytes = padded_clip();
    let size = bytes.len() as u64;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let origin = Origin::start(bytes, Duration::from_millis(100), Duration::from_millis(52));
    let mut first = Vec::new();
    let cancel = AtomicBool::new(false);
    let raw = format!("{}#sha256={digest}", origin.url());
    let result = DirectMedia::probe_reporting(&raw, origin.route(), None, &cancel, |p| {
        first.push(p);
        cancel.store(true, Ordering::Relaxed);
    });
    assert_eq!(result.err(), Some(DirectError::Superseded));
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].verified_bytes, 0);
    assert_eq!(first[0].total_bytes, size);
    assert!(first[0].estimated_seconds > 0);
    assert_eq!(origin.requests.load(Ordering::Relaxed), 1);
    cancel.store(false, Ordering::Relaxed);
    let start = Instant::now();
    let mut updates = Vec::new();
    let exact =
        DirectMedia::probe_reporting(&raw, origin.route(), None, &cancel, |p| updates.push(p))
            .unwrap();
    assert_eq!(exact.identity(3000).fingerprint, digest);
    assert!(exact.identity(3000).is_exact());
    assert_eq!(updates.first().unwrap().verified_bytes, 0);
    assert_eq!(updates.last().unwrap().verified_bytes, size);
    assert!(updates
        .windows(2)
        .all(|p| p[0].verified_bytes < p[1].verified_bytes));
    assert!(updates.iter().all(|p| p.total_bytes == size));
    assert!(updates.len() >= 5);
    eprintln!(
        "M41E exact bytes={} measured 10Mbps-shaped verification={}ms updates={updates:?}",
        size,
        start.elapsed().as_millis()
    );
    assert!(exact.cache.lock().unwrap().len() <= CACHE_BLOCKS);
}

#[test]
fn m41e_mac_mp4_webm_matched_latency_and_actual_decode() {
    for (format, bytes) in [
        ("MP4", super::fixtures::Origin::CLIP),
        ("WebM", super::fixtures::Origin::WEBM),
    ] {
        let child = RANGE_SUBPROCESSES.load(Ordering::Relaxed);
        let cpu = usage(libc::RUSAGE_SELF).0;
        let origin = Origin::start(
            bytes.to_vec(),
            Duration::from_millis(100),
            Duration::from_millis(52),
        );
        let start = Instant::now();
        let media = DirectMedia::probe(&origin.url(), origin.route()).unwrap();
        let preflight = start.elapsed().as_millis();
        let mut p = MpvPlayer::prepare_direct(media.clone()).unwrap();
        let startup = start.elapsed().as_millis();
        p.set_volume(0.0).unwrap();
        p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
            .unwrap();
        assert_eq!(p.video_height(), Some(240));
        let duration = p.duration().unwrap();
        let t = Instant::now();
        p.verify_direct_seek(duration / 2).unwrap();
        let seek = t.elapsed().as_millis();
        assert!(p.snapshot().position_ms.abs_diff(duration / 2) <= 150);
        p.play().unwrap();
        let run = Instant::now();
        let mut frames = 0;
        while run.elapsed() < Duration::from_millis(500) {
            frames += usize::from(p.render_next_frame().is_some());
            assert_ne!(p.snapshot().state, PlayerState::Error);
            thread::sleep(Duration::from_millis(15));
        }
        assert!(frames > 4);
        p.close();
        drop(p);
        drop(media);
        let count = origin.requests.load(Ordering::Relaxed);
        let sockets = origin.connections.load(Ordering::Relaxed);
        let transferred = origin.transferred.load(Ordering::Relaxed);
        assert_eq!(RANGE_SUBPROCESSES.load(Ordering::Relaxed) - child, 0);
        assert!(sockets <= 2 && count <= 8);
        eprintln!("M41E 100ms latency + 52ms/64KiB body Mac {format} sourceBytes={} preflight={preflight}ms firstFrame={startup}ms seek={seek}ms frames={frames} requests={count} sockets={sockets} transferred={transferred} children=0 cpuDelta={:.3}s duration={duration}ms",bytes.len(),usage(libc::RUSAGE_SELF).0-cpu);
        let teardown = Instant::now();
        drop(origin);
        assert!(teardown.elapsed() < Duration::from_secs(4));
    }
}

#[test]
#[ignore = "Explicit real 120-second owned loopback verification budget; run serially with memory headroom"]
fn m41e_real_120_second_exact_timeout_never_downgrades_and_retries() {
    // Existing generated AVC/AAC media with a finite standard MP4 free atom.
    // This is a byte-verification workload, not a high-bitrate decode claim.
    let mut bytes = super::fixtures::Origin::CLIP.to_vec();
    let atom = 144 * BLOCK as u32;
    bytes.extend_from_slice(&atom.to_be_bytes());
    bytes.extend_from_slice(b"free");
    bytes.resize(bytes.len() + atom as usize - 8, 0);
    let size = bytes.len() as u64;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let slow = Origin::start(
        bytes.clone(),
        Duration::from_millis(100),
        Duration::from_millis(52),
    );
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let mut seen = Vec::new();
    let result =
        DirectMedia::probe_reporting(&slow.url(), slow.route(), Some(&digest), &cancel, |p| {
            seen.push(p)
        });
    let elapsed = start.elapsed().as_millis();
    assert_eq!(result.err(), Some(DirectError::VerificationTimeout));
    assert!(
        (119_000..=121_700).contains(&elapsed),
        "actual 120s verification plus initial header {}ms",
        elapsed
    );
    assert_eq!(seen.first().unwrap().verified_bytes, 0);
    assert!(seen.last().unwrap().verified_bytes < size);
    assert!(seen.last().unwrap().verified_bytes > size / 2);
    assert!(seen
        .windows(2)
        .all(|p| p[0].verified_bytes < p[1].verified_bytes));
    eprintln!("M41E actual 120s budget: total={} checked={} elapsed={}ms ranges={} initial estimate={}s last estimate={}s; no result/published source",
        size,seen.last().unwrap().verified_bytes,elapsed,slow.requests.load(Ordering::Relaxed),
        seen.first().unwrap().estimated_seconds,seen.last().unwrap().estimated_seconds);
    drop(slow);
    let fast = Origin::start(bytes, Duration::ZERO, Duration::ZERO);
    let start = Instant::now();
    let mut final_progress = None;
    let verified =
        DirectMedia::probe_reporting(&fast.url(), fast.route(), Some(&digest), &cancel, |p| {
            final_progress = Some(p)
        })
        .unwrap();
    assert_eq!(verified.identity(3000).fingerprint, digest);
    assert!(verified.identity(3000).is_exact());
    assert_eq!(final_progress.unwrap().verified_bytes, size);
    assert_eq!(verified.cache.lock().unwrap().len(), CACHE_BLOCKS);
    eprintln!(
        "M41E same exact digest retry checked {} bytes in {}ms via {} ranges; only {} cache blocks",
        size,
        start.elapsed().as_millis(),
        fast.requests.load(Ordering::Relaxed),
        CACHE_BLOCKS
    );
}

#[test]
#[ignore = "Explicit 45-second owned generated high-bitrate fixture, 10Mbps shaped origin"]
fn m41e_mac_representative_10mbps_sustained_native_video() {
    let bytes =
        std::fs::read(std::env::var_os("MP_M37A_MEDIA").expect("owned generated clip")).unwrap();
    let size = bytes.len();
    assert!(size > 20 * 1024 * 1024);
    let origin = Origin::start(bytes, Duration::from_millis(100), Duration::from_millis(52));
    let cpu = usage(libc::RUSAGE_SELF).0;
    let children = RANGE_SUBPROCESSES.load(Ordering::Relaxed);
    let start = Instant::now();
    let media = DirectMedia::probe(&origin.url(), origin.route()).unwrap();
    let preflight = start.elapsed().as_millis();
    let mut p = MpvPlayer::prepare_direct(media.clone()).unwrap();
    let first_frame = start.elapsed().as_millis();
    let duration = p.duration().unwrap();
    assert!(duration >= 44_000);
    assert_eq!(p.video_height(), Some(360));
    p.set_volume(0.0).unwrap();
    let mut seek = Vec::new();
    for pos in [22_000, 1_000] {
        let t = Instant::now();
        p.verify_direct_seek(pos).unwrap();
        seek.push(t.elapsed().as_millis());
        assert!(p.snapshot().position_ms.abs_diff(pos) <= 150);
    }
    p.play().unwrap();
    let run = Instant::now();
    let mut frames = 0;
    let mut stalls = 0;
    let mut buffering = false;
    while run.elapsed() < Duration::from_secs(20) {
        frames += u64::from(p.render_next_frame().is_some());
        let snap = p.snapshot();
        assert_ne!(snap.state, PlayerState::Error);
        let next = snap.state == PlayerState::Buffering;
        stalls += u32::from(next && !buffering);
        buffering = next;
        thread::sleep(Duration::from_millis(12));
    }
    let observed = p.snapshot().position_ms;
    let dropped = p.dropped_frames();
    let cpu_after = usage(libc::RUSAGE_SELF);
    p.close();
    drop(p);
    drop(media);
    assert!(
        frames > 20 && observed > 5_000,
        "actual progress {observed} frames={frames}"
    );
    assert_eq!(RANGE_SUBPROCESSES.load(Ordering::Relaxed) - children, 0);
    eprintln!("M41E representative MP4 sourceBytes={size} bitrateMbps={:.2} 100ms + 10Mbps-shaped preflight={preflight}ms firstFrame={first_frame}ms seeks={seek:?} 20s playback observed={observed}ms frames={frames} bufferEntries={stalls} dropped={dropped:?} requests={} connections={} transferred={} CPU={:.3}s peakRSS={} children=0",
        size as f64*8.0/duration as f64/1000.0,origin.requests.load(Ordering::Relaxed),origin.connections.load(Ordering::Relaxed),origin.transferred.load(Ordering::Relaxed),cpu_after.0-cpu,cpu_after.1);
    let cleanup = Instant::now();
    drop(origin);
    assert!(cleanup.elapsed() < Duration::from_secs(4));
}
