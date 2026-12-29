//! Developer-only actual fixed native C ABI proof. Owned loopback bytes only;
//! no provider, credentials, browser, player, user files or external origin.
//! This standalone test is linked to precisely the product C shim and the
//! reviewed candidate static library (or the existing macOS system library for
//! the baseline regression). It is not whole-product or physical acceptance.
use std::{
    ffi::{c_char, c_int, c_void, CString},
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    ptr::{self, NonNull},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

extern "C" {
    fn mp_direct_http_global_init() -> c_int;
    fn mp_direct_http_new() -> *mut c_void;
    fn mp_direct_http_free(handle: *mut c_void);
    fn mp_direct_http_range(
        handle: *mut c_void,
        url: *const c_char,
        resolve: *const c_char,
        address: *const c_char,
        port: u16,
        range: *const c_char,
        if_match: *const c_char,
        headers: *mut u8,
        headers_cap: usize,
        headers_len: *mut usize,
        body: *mut u8,
        body_cap: usize,
        body_len: *mut usize,
        timeout_ms: c_int,
        cancel: *const c_void,
        is_cancelled: extern "C" fn(*const c_void) -> c_int,
    ) -> c_int;
}

extern "C" fn cancelled(ptr: *const c_void) -> c_int {
    i32::from(unsafe { &*ptr.cast::<AtomicBool>() }.load(Ordering::Relaxed))
}

struct Native(NonNull<c_void>);
impl Native {
    fn new() -> Self {
        static INIT: OnceLock<bool> = OnceLock::new();
        assert!(*INIT.get_or_init(|| unsafe { mp_direct_http_global_init() != 0 }));
        Self(NonNull::new(unsafe { mp_direct_http_new() }).expect("native source client"))
    }

    fn request(
        &mut self,
        url_addr: SocketAddr,
        pin: SocketAddr,
        start: usize,
        cancel: &AtomicBool,
    ) -> (i32, Vec<u8>, Vec<u8>) {
        let url = CString::new(format!("http://{url_addr}/owned")).unwrap();
        let ip = CString::new(pin.ip().to_string()).unwrap();
        let range = CString::new(format!("{start}-{}", start + 3)).unwrap();
        let condition = CString::new("If-Match: \"owned-abi\"").unwrap();
        let mut header = vec![0u8; 8192];
        let mut body = vec![0u8; 512];
        let (mut h, mut b) = (0, 0);
        let rc = unsafe {
            mp_direct_http_range(
                self.0.as_ptr(),
                url.as_ptr(),
                ptr::null(),
                ip.as_ptr(),
                pin.port(),
                range.as_ptr(),
                condition.as_ptr(),
                header.as_mut_ptr(),
                header.len(),
                &mut h,
                body.as_mut_ptr(),
                body.len(),
                &mut b,
                5000,
                (cancel as *const AtomicBool).cast(),
                cancelled,
            )
        };
        assert!(h <= header.len() && b <= body.len());
        header.truncate(h);
        body.truncate(b);
        (rc, header, body)
    }
}
impl Drop for Native {
    fn drop(&mut self) {
        unsafe { mp_direct_http_free(self.0.as_ptr()) }
    }
}

const BYTES: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
type Log = Arc<Mutex<Vec<(usize, usize)>>>;
fn read_request(reader: &mut BufReader<TcpStream>) -> std::io::Result<Option<usize>> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    assert_eq!(line, "GET /owned HTTP/1.1\r\n");
    let mut range = None;
    let mut ifmatch = false;
    let mut identity = false;
    let mut size = line.len();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        size += line.len();
        assert!(size <= 8192);
        if line == "\r\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("range") {
                let (a, b) = v
                    .trim()
                    .strip_prefix("bytes=")
                    .unwrap()
                    .split_once('-')
                    .unwrap();
                let a = a.parse::<usize>().unwrap();
                assert_eq!(b.parse::<usize>().unwrap(), a + 3);
                assert!(a + 3 < BYTES.len());
                range = Some(a);
            } else if k.eq_ignore_ascii_case("if-match") {
                ifmatch = v.trim() == "\"owned-abi\"";
            } else if k.eq_ignore_ascii_case("accept-encoding") {
                identity = v.trim() == "identity";
            } else {
                assert!(!k.eq_ignore_ascii_case("cookie"));
                assert!(!k.eq_ignore_ascii_case("authorization"));
                assert!(!k.eq_ignore_ascii_case("proxy-authorization"));
            }
        }
    }
    assert!(ifmatch && identity);
    Ok(Some(range.unwrap()))
}

fn serve(mut stream: TcpStream, id: usize, log: Log) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(4)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    while let Some(a) = read_request(&mut reader)? {
        log.lock().unwrap().push((id, a));
        write!(
            stream,
            "HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\nContent-Range: bytes {}-{}/32\r\nContent-Type: video/mp4\r\nETag: \"owned-abi\"\r\nConnection: keep-alive\r\n\r\n",
            a, a + 3
        )?;
        stream.write_all(&BYTES[a..a + 4])?;
        stream.flush()?;
    }
    Ok(())
}

#[test]
fn exact_native_abi_pool_connection_reuse_and_preconnect_pin() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let forbidden = TcpListener::bind("127.0.0.1:0").unwrap();
    forbidden.set_nonblocking(true).unwrap();
    let forbidden_addr = forbidden.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = stop.clone();
    let log: Log = Arc::default();
    let captured = log.clone();
    let worker = thread::spawn(move || {
        let mut workers = vec![];
        let until = Instant::now() + Duration::from_secs(15);
        while !stop_worker.load(Ordering::Acquire) && Instant::now() < until {
            match listener.accept() {
                Ok((client, peer)) => {
                    assert!(peer.ip().is_loopback());
                    let id = workers.len();
                    let l = captured.clone();
                    workers.push(thread::spawn(move || serve(client, id, l)));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(1))
                }
                Err(e) => panic!("owned accept: {e}"),
            }
        }
        for w in workers {
            w.join().unwrap().unwrap();
        }
    });
    let flag = AtomicBool::new(false);
    let mut a = Native::new();
    let mut b = Native::new();
    let request = |client: &mut Native, index| {
        let (rc, headers, bytes) = client.request(addr, addr, index, &flag);
        assert_eq!(rc, 0, "exact native response");
        assert_eq!(bytes, BYTES[index..index + 4]);
        let h = String::from_utf8(headers).unwrap();
        assert!(h.starts_with("HTTP/1.1 206 "));
        assert!(h.contains(&format!("Content-Range: bytes {}-{}/32", index, index + 3)));
    };
    request(&mut a, 0);
    request(&mut a, 4);
    request(&mut b, 8);
    request(&mut a, 12);
    drop(a);
    drop(b);
    request(&mut Native::new(), 16);
    // A literal URL at another owned port must be refused before TCP;
    // the two listeners are synthetic and neither is an external site.
    let (rc, _, body) = Native::new().request(forbidden_addr, addr, 20, &flag);
    assert_ne!(rc, 0);
    assert!(body.is_empty());
    assert_eq!(
        forbidden.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    stop.store(true, Ordering::Release);
    worker.join().unwrap();
    let recorded = log.lock().unwrap();
    assert_eq!(
        recorded.as_slice(),
        &[(0, 0), (0, 4), (1, 8), (0, 12), (2, 16)]
    );
    println!("W2_ABI_POOL ids=0/0/1/0/2 forbidden_preconnect=0");
}

#[test]
fn exact_native_abi_active_idle_cancellation_returns_bounded() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let observed = Arc::new(AtomicBool::new(false));
    let observed_worker = observed.clone();
    let finished = Arc::new(AtomicBool::new(false));
    let finished_worker = finished.clone();
    let worker = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(6);
        let stream = loop {
            match listener.accept() {
                Ok((stream, peer)) => {
                    assert!(peer.ip().is_loopback());
                    break stream;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(2));
                }
                Err(e) => panic!("owned listener: {e}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        assert_eq!(read_request(&mut reader).unwrap(), Some(0));
        observed_worker.store(true, Ordering::Release);
        // Deliberately withhold all response bytes; only cancellation can
        // return before the original request timeout.
        while !finished_worker.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = cancel.clone();
    let observed_cancel = observed.clone();
    let cancellation = thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(3);
        while !observed_cancel.load(Ordering::Acquire) && Instant::now() < until {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(observed_cancel.load(Ordering::Acquire));
        cancel_worker.store(true, Ordering::Release);
    });
    let mut handle = Native::new();
    let start = Instant::now();
    let (rc, _, body) = handle.request(addr, addr, 0, &cancel);
    let elapsed = start.elapsed();
    drop(handle);
    finished.store(true, Ordering::Release);
    cancellation.join().unwrap();
    worker.join().unwrap();
    assert_eq!(rc, 3);
    assert!(body.is_empty());
    assert!(
        elapsed < Duration::from_secs(2),
        "actual idle cancel {elapsed:?}"
    );
    println!("W2_ABI_CANCEL actual_ms={}", elapsed.as_millis());
}
