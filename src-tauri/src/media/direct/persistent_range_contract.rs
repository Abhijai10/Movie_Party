// Same test input on Mac and Windows. Windows keeps its existing historical
// source/process baseline; this separate strict candidate test is opt-in there.
use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
type Log = Arc<Mutex<Vec<(usize, u64, u64)>>>;
const BYTES: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
fn serve(mut socket: TcpStream, id: usize, log: Log) -> std::io::Result<()> {
    // macOS inherits the nonblocking listener mode on accept. This handler reads a full request.
    socket.set_nonblocking(false)?;
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(Duration::from_secs(4)))?;
    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut reader = BufReader::new(socket.try_clone()?);
    loop {
        let mut head = String::new();
        if reader.read_line(&mut head)? == 0 {
            return Ok(());
        }
        assert_eq!(head, "GET /owned HTTP/1.1\r\n");
        let mut range = None;
        let mut length = 0;
        loop {
            let mut h = String::new();
            let n = (&mut reader).take(4096).read_line(&mut h)?;
            if n == 0 {
                return Ok(());
            }
            length += n;
            assert!(length <= 8192);
            if h == "\r\n" {
                break;
            }
            if let Some((key, val)) = h.split_once(':') {
                if key.eq_ignore_ascii_case("range") {
                    let (a, b) = val
                        .trim()
                        .strip_prefix("bytes=")
                        .unwrap()
                        .split_once('-')
                        .unwrap();
                    range = Some((a.parse::<u64>().unwrap(), b.parse::<u64>().unwrap()));
                }
            }
        }
        let (a, b) = range.unwrap();
        eprintln!("W2 owned server got range {a}-{b} on #{id}");
        assert!(a <= b && b < 32);
        log.lock().unwrap().push((id, a, b));
        write!(socket,"HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/32\r\nETag: \"reference\"\r\nConnection: keep-alive\r\n\r\n",b-a+1)?;
        socket.write_all(&BYTES[a as usize..=b as usize])?;
        socket.flush()?;
    }
}
#[test]
#[ignore = "explicit single-test process-count baseline; old Windows CLI is not a reusable client"]
fn w2_current_source_pool_has_no_process_per_range_and_isolates_independent_owner() {
    use std::sync::atomic::Ordering;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let recorded: Log = Arc::default();
    let log = recorded.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let retiring = stop.clone();
    let started = Instant::now();
    let cancelled = AtomicBool::new(false);
    let new_session = || {
        RangeSession::new(
            Destination::fixture(address),
            Url::parse(&format!("http://{address}/owned")).unwrap(),
            &cancelled,
        )
        .unwrap()
    };
    let child_count = RANGE_SUBPROCESSES.load(Ordering::Relaxed);
    // Cold initialization is not part of the origin wait window. The listener
    // remains bound from the original admission; no client has requested data yet.
    let mut a = new_session();
    let mut b = a.fork(&cancelled).unwrap();
    eprintln!(
        "W2 private client setup completed in {:?}; starting bounded origin",
        started.elapsed()
    );
    let worker = thread::spawn(move || {
        let mut threads = vec![];
        let deadline = Instant::now() + Duration::from_secs(15);
        while !retiring.load(Ordering::Acquire) && Instant::now() < deadline {
            match listener.accept() {
                Ok((socket, peer)) => {
                    assert!(peer.ip().is_loopback());
                    let id = threads.len();
                    eprintln!(
                        "W2 owned server accepted #{id} at {:?} from start",
                        started.elapsed()
                    );
                    assert!(id < 10);
                    let log = log.clone();
                    threads.push(thread::spawn(move || serve(socket, id, log)));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(1))
                }
                Err(e) => panic!("fixture accept: {e}"),
            }
        }
        for t in threads {
            t.join()
                .expect("fixture socket worker")
                .expect("fixture response");
        }
    });

    let request = |session: &mut RangeSession, start: u64| {
        let end = start + 3;
        let r = session
            .request(start, end, Some("\"reference\""), &cancelled)
            .unwrap_or_else(|e| panic!("owned range {start}-{end} failed: {e:?}"));
        assert_eq!(range_total(&r, start, end).unwrap(), 32);
        assert_eq!(r.bytes, &BYTES[start as usize..=end as usize]);
    };
    request(&mut a, 0);
    request(&mut a, 4);
    request(&mut b, 8);
    request(&mut a, 12);
    drop(a);
    drop(b);
    let mut reopened = new_session();
    request(&mut reopened, 16);
    drop(reopened);
    stop.store(true, Ordering::Release);
    worker.join().unwrap();
    let log = recorded.lock().unwrap();
    assert_eq!(log.len(), 5);
    assert_eq!(
        log.iter().map(|o| (o.1, o.2)).collect::<Vec<_>>(),
        [(0, 3), (4, 7), (8, 11), (12, 15), (16, 19)]
    );
    let ids: Vec<_> = log.iter().map(|o| o.0).collect();
    eprintln!(
        "W2 real five ranges: connection sequence {ids:?}, range child launches {}",
        RANGE_SUBPROCESSES.load(Ordering::Relaxed) - child_count
    );
    assert_eq!(
        ids,
        [0, 0, 1, 0, 2],
        "same owner must reuse; concurrent owner and re-open must not reuse it"
    );
    assert_eq!(
        RANGE_SUBPROCESSES.load(Ordering::Relaxed),
        child_count,
        "per-range process launches are not persistent"
    );
}

/// A caller cancellation retires its native pool even when the token was set
/// before entering the next range. A later uncancelled operation on the same
/// owner and unchanged validated pin must establish a fresh connection.
#[cfg(any(
    target_os = "macos",
    all(target_os = "windows", feature = "w2-windows-native-candidate")
))]
#[test]
fn w2_cancelled_owner_does_not_reuse_retired_connection() {
    use std::sync::atomic::Ordering;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let recorded: Log = Arc::default();
    let log = recorded.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let retiring = stop.clone();
    let cancelled = AtomicBool::new(false);
    let mut session = RangeSession::new(
        Destination::fixture(address),
        Url::parse(&format!("http://{address}/owned")).unwrap(),
        &cancelled,
    )
    .unwrap();
    let worker = thread::spawn(move || {
        let mut threads = vec![];
        let deadline = Instant::now() + Duration::from_secs(12);
        while !retiring.load(Ordering::Acquire) && Instant::now() < deadline {
            match listener.accept() {
                Ok((socket, peer)) => {
                    assert!(peer.ip().is_loopback());
                    let id = threads.len();
                    assert!(id < 3);
                    let log = log.clone();
                    threads.push(thread::spawn(move || serve(socket, id, log)));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(e) => panic!("owned cancel fixture accept: {e}"),
            }
        }
        for t in threads {
            t.join()
                .expect("owned socket worker")
                .expect("owned response");
        }
    });
    let before = session
        .request(0, 3, Some("\"reference\""), &cancelled)
        .unwrap();
    assert_eq!(before.bytes, &BYTES[0..4]);
    cancelled.store(true, Ordering::Relaxed);
    assert_eq!(
        session
            .request(4, 7, Some("\"reference\""), &cancelled)
            .err(),
        Some(DirectError::Superseded)
    );
    cancelled.store(false, Ordering::Relaxed);
    let after = session
        .request(4, 7, Some("\"reference\""), &cancelled)
        .unwrap();
    assert_eq!(after.bytes, &BYTES[4..8]);
    drop(session);
    stop.store(true, Ordering::Release);
    worker.join().unwrap();
    let log = recorded.lock().unwrap();
    assert_eq!(
        log.iter().map(|r| (r.1, r.2)).collect::<Vec<_>>(),
        [(0, 3), (4, 7)]
    );
    let ids = log.iter().map(|r| r.0).collect::<Vec<_>>();
    eprintln!("W2 cancelled owner same-pin socket sequence {ids:?}");
    assert_eq!(
        ids,
        [0, 1],
        "cancelled owner's cached socket must be retired before reopening"
    );
}
