//! Staged Windows x64 runtime gate, not a claim that Mac tests cover Windows.
//! The existing system-curl transport is deliberately measured, not replaced
//! with an unverified TLS implementation. Only owned loopback fixtures.
use super::*;
use crate::media::player::{LocalPlayer, MpvPlayer, PlayerState};
use std::{
    net::{SocketAddr, TcpListener, TcpStream},
    sync::atomic::AtomicUsize,
    thread,
};

struct Origin {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    changed: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Origin {
    fn new(bytes: &'static [u8], mime: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let changed = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let (s, c, n) = (stop.clone(), changed.clone(), calls.clone());
        let worker = thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((socket, peer)) => {
                        assert!(peer.ip().is_loopback());
                        n.fetch_add(1, Ordering::Relaxed);
                        let _ = respond(socket, bytes, mime, &c);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(e) => panic!("owned Windows direct fixture: {e}"),
                }
            }
        });
        Self {
            address,
            stop,
            changed,
            calls,
            worker: Some(worker),
        }
    }
    fn url(&self) -> String {
        format!("http://{}/fixture", self.address)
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
fn respond(
    mut socket: TcpStream,
    bytes: &[u8],
    mime: &str,
    changed: &AtomicBool,
) -> std::io::Result<()> {
    socket.set_nonblocking(false)?;
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut read = BufReader::new(socket.try_clone()?);
    let mut line = String::new();
    if read.read_line(&mut line)? == 0 {
        return Ok(());
    }
    assert!(line.starts_with("GET /fixture HTTP/1.1"));
    let mut range = None;
    let mut condition = None;
    loop {
        line.clear();
        if read.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("range") {
                range = v
                    .trim()
                    .strip_prefix("bytes=")
                    .and_then(|v| v.split_once('-'))
                    .and_then(|(a, b)| a.parse::<usize>().ok().zip(b.parse::<usize>().ok()));
            }
            if k.eq_ignore_ascii_case("if-match") {
                condition = Some(v.trim().to_owned());
            }
        }
    }
    if condition.as_deref().is_some_and(|v| v != "\"owned-x64\"")
        || (condition.is_some() && changed.load(Ordering::Relaxed))
    {
        return socket.write_all(
            b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
    }
    let (a, b) = range.unwrap();
    let b = b.min(bytes.len() - 1);
    assert!(a <= b);
    // Same shaped 100ms + 10Mbps as the Mac independent-origin benchmark.
    thread::sleep(Duration::from_millis(100));
    write!(socket,"HTTP/1.1 206 Partial Content\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{}\r\nETag: \"owned-x64\"\r\nConnection: close\r\n\r\n",b-a+1,bytes.len())?;
    for chunk in bytes[a..=b].chunks(64 * 1024) {
        thread::sleep(Duration::from_micros(
            (chunk.len() as u64 * 1_000_000).div_ceil(1_250_000),
        ));
        socket.write_all(chunk)?;
    }
    Ok(())
}

#[cfg(not(feature = "w2-windows-native-candidate"))]
#[test]
fn w2_windows_owned_direct_link_transport_and_hls_refusal() {
    owned_direct_link_and_hls_refusal(false);
}

#[cfg(feature = "w2-windows-native-candidate")]
#[test]
fn w2_windows_native_candidate_owned_direct_link_transport_and_hls_refusal() {
    owned_direct_link_and_hls_refusal(true);
}

fn owned_direct_link_and_hls_refusal(native: bool) {
    use crate::providers::link_capability::{decide, LinkAction, LinkIntent};
    assert!(!decide(
        "https://owned.example/clip.m3u8",
        LinkIntent::HostPaste,
        None
    )
    .permits(LinkAction::CheckDirect));
    let list = Origin::new(
        include_bytes!("../../../tests/fixtures/hls-clear/clip.m3u8"),
        "application/vnd.apple.mpegurl",
    );
    assert_eq!(
        DirectMedia::probe(&list.url(), list.route()).err(),
        Some(DirectError::Hls)
    );
    assert_eq!(
        list.calls.load(Ordering::Relaxed),
        1,
        "extensionless playlist never supplies a native decoder on Windows"
    );
    for (bytes, mime) in [
        (
            include_bytes!("../../../tests/fixtures/movie_party_test_with_audio_320x240.mp4")
                .as_slice(),
            "video/mp4",
        ),
        (
            include_bytes!("../../../tests/fixtures/movie_party_test_with_audio_320x240.webm")
                .as_slice(),
            "video/webm",
        ),
    ] {
        let o = Origin::new(bytes, mime);
        let start = Instant::now();
        let children = RANGE_SUBPROCESSES.load(Ordering::Relaxed);
        let media = DirectMedia::probe(&o.url(), o.route()).unwrap();
        let probe = start.elapsed().as_millis();
        let digest = format!("{:x}", Sha256::digest(bytes));
        let exact = DirectMedia::probe_cancellable(
            &format!("{}#sha256={digest}", o.url()),
            o.route(),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(exact.identity(3000).fingerprint, digest);
        assert!(exact.identity(3000).is_exact());
        let mut p = MpvPlayer::prepare_direct(media.clone()).expect("staged x64 native decoder");
        let first = start.elapsed().as_millis();
        p.set_volume(0.0).unwrap();
        p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
            .unwrap();
        assert_eq!(p.video_height(), Some(240));
        assert_eq!(p.tracks().unwrap().audio.len(), 1);
        assert_eq!(
            p.property_text("path").as_deref(),
            Some("moviepartydirect://movie")
        );
        let duration = p.duration().unwrap();
        p.verify_direct_seek(duration / 2).unwrap();
        assert!(p.snapshot().position_ms.abs_diff(duration / 2) <= 150);
        p.play().unwrap();
        let t = Instant::now();
        let mut frames = 0;
        while t.elapsed() < Duration::from_millis(600) {
            frames += usize::from(p.render_next_frame().is_some());
            assert_ne!(p.snapshot().state, PlayerState::Error);
            thread::sleep(Duration::from_millis(15));
        }
        assert!(frames > 3);
        p.close();
        drop(p);
        drop(media);
        drop(exact);
        let retry = DirectMedia::probe(&o.url(), o.route()).unwrap();
        o.changed.store(true, Ordering::Relaxed);
        assert_eq!(
            retry.read(0, &mut [0; 16], &AtomicBool::new(false)),
            Err(DirectError::Changed)
        );
        let requests = o.calls.load(Ordering::Relaxed);
        let children = RANGE_SUBPROCESSES.load(Ordering::Relaxed) - children;
        if native {
            assert_eq!(children, 0, "native candidate must not start curl children");
        } else {
            assert_eq!(
                requests, children,
                "existing per-range process path measured, not called reusable"
            );
        }
        eprintln!("W2 Windows x64 actual {mime}: sampled probe={probe}ms, first frame including exact verification={first}ms, duration={duration}ms frames={frames}, requests={requests} curl processes={children}");
    }
}
