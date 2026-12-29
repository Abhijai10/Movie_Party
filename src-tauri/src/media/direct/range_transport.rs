//! A transport-neutral owner for one validated direct-range connection pool.
//! The Windows native developer candidate shares the same owner and typed
//! request contract. The default Windows CLI path remains until verified.

use super::{remaining_budget, requested_bytes, DirectError, PinnedTarget, RangeResponse};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// Every backend owns its own state; no cloned handle or process-wide pool.
/// A backend must use the already validated pin, never follow redirects itself,
/// and honor the given request budget. The legacy process backend is bounded
/// but still cannot interrupt an in-flight request immediately on cancellation.
pub(super) trait RangeBackend: Sized {
    fn open(cancelled: &AtomicBool) -> Result<Self, DirectError>;

    fn request(
        &mut self,
        target: &PinnedTarget,
        start: u64,
        end: u64,
        validator: Option<&str>,
        cancelled: &AtomicBool,
        timeout: Duration,
    ) -> Result<RangeResponse, DirectError>;
}

#[cfg(any(
    target_os = "macos",
    all(target_os = "windows", feature = "w2-windows-native-candidate")
))]
pub(super) type PlatformBackend = super::macos_http::Client;

#[cfg(any(
    target_os = "macos",
    all(target_os = "windows", feature = "w2-windows-native-candidate")
))]
impl RangeBackend for PlatformBackend {
    fn open(cancelled: &AtomicBool) -> Result<Self, DirectError> {
        Self::new_cancellable(cancelled)
    }

    fn request(
        &mut self,
        target: &PinnedTarget,
        start: u64,
        end: u64,
        validator: Option<&str>,
        cancelled: &AtomicBool,
        timeout: Duration,
    ) -> Result<RangeResponse, DirectError> {
        self.request_bounded(target, start, end, validator, cancelled, timeout)
    }
}

/// Without the developer-only native Windows candidate, preserve the
/// existing command transport and its exact arguments/errors.
#[cfg(not(any(
    target_os = "macos",
    all(target_os = "windows", feature = "w2-windows-native-candidate")
)))]
pub(super) type PlatformBackend = LegacyProcessBackend;

#[cfg(any(
    not(any(
        target_os = "macos",
        all(target_os = "windows", feature = "w2-windows-native-candidate")
    )),
    all(test, feature = "mpv")
))]
pub(super) struct LegacyProcessBackend;

#[cfg(any(
    not(any(
        target_os = "macos",
        all(target_os = "windows", feature = "w2-windows-native-candidate")
    )),
    all(test, feature = "mpv")
))]
impl RangeBackend for LegacyProcessBackend {
    fn open(_cancelled: &AtomicBool) -> Result<Self, DirectError> {
        Ok(Self)
    }

    fn request(
        &mut self,
        target: &PinnedTarget,
        start: u64,
        end: u64,
        validator: Option<&str>,
        _cancelled: &AtomicBool,
        timeout: Duration,
    ) -> Result<RangeResponse, DirectError> {
        super::range_request_bounded(target, start, end, validator, timeout)
    }
}

pub(super) type Transport = OwnedRangeTransport<PlatformBackend>;

pub(super) struct OwnedRangeTransport<B: RangeBackend> {
    backend: Option<B>,
}

impl<B: RangeBackend> OwnedRangeTransport<B> {
    fn opened(cancelled: &AtomicBool) -> Result<B, DirectError> {
        if cancelled.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        let backend = B::open(cancelled)?;
        if cancelled.load(Ordering::Relaxed) {
            // Even a backend that returned after cancellation is not retained.
            return Err(DirectError::Superseded);
        }
        Ok(backend)
    }

    pub(super) fn open(cancelled: &AtomicBool) -> Result<Self, DirectError> {
        Ok(Self {
            backend: Some(Self::opened(cancelled)?),
        })
    }

    pub(super) fn retire(&mut self) {
        self.backend = None;
    }

    pub(super) fn renew(&mut self, cancelled: &AtomicBool) -> Result<(), DirectError> {
        // Take the old pool before attempting a replacement. It is disposed
        // whether initialization succeeds, fails or is cancelled. Never leave
        // the previous handle available after a failed pin change.
        let retired = self.backend.take();
        let fresh = Self::opened(cancelled);
        drop(retired);
        self.backend = Some(fresh?);
        Ok(())
    }

    pub(super) fn request(
        &mut self,
        target: &PinnedTarget,
        start: u64,
        end: u64,
        validator: Option<&str>,
        cancelled: &AtomicBool,
        deadline: Option<Instant>,
    ) -> Result<RangeResponse, DirectError> {
        let result = (|| {
            if cancelled.load(Ordering::Relaxed) {
                return Err(DirectError::Superseded);
            }
            // Never give an invalid range to a backend, including a future
            // Windows native implementation, or start after the owner budget.
            requested_bytes(start, end)?;
            remaining_budget(deadline)?;
            if self.backend.is_none() {
                self.renew(cancelled)?;
            }
            let timeout = remaining_budget(deadline)?;
            if cancelled.load(Ordering::Relaxed) {
                return Err(DirectError::Superseded);
            }
            let response = self
                .backend
                .as_mut()
                .ok_or(DirectError::Connection)?
                .request(target, start, end, validator, cancelled, timeout);
            if cancelled.load(Ordering::Relaxed) {
                return Err(DirectError::Superseded);
            }
            remaining_budget(deadline)?;
            response
        })();
        if result.is_err() {
            // A retired request, failed transport, or expired budget must
            // never leave a cached socket available to a later caller.
            self.retire();
        }
        result
    }
}

#[cfg(all(
    test,
    any(
        target_os = "macos",
        all(target_os = "windows", feature = "w2-windows-native-candidate")
    )
))]
impl OwnedRangeTransport<PlatformBackend> {
    pub(super) fn marker(&self) -> usize {
        self.backend.as_ref().expect("active pool").marker()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use url::Url;

    static OPENED: AtomicUsize = AtomicUsize::new(0);
    static DROPPED: AtomicUsize = AtomicUsize::new(0);
    static REQUESTS: AtomicUsize = AtomicUsize::new(0);
    static FAIL_OPEN: AtomicBool = AtomicBool::new(false);
    struct Fake {
        id: usize,
    }
    impl Drop for Fake {
        fn drop(&mut self) {
            DROPPED.fetch_add(1, Ordering::SeqCst);
        }
    }
    impl RangeBackend for Fake {
        fn open(_: &AtomicBool) -> Result<Self, DirectError> {
            if FAIL_OPEN.load(Ordering::SeqCst) {
                return Err(DirectError::Connection);
            }
            Ok(Self {
                id: OPENED.fetch_add(1, Ordering::SeqCst) + 1,
            })
        }
        fn request(
            &mut self,
            target: &PinnedTarget,
            start: u64,
            end: u64,
            validator: Option<&str>,
            cancelled: &AtomicBool,
            timeout: Duration,
        ) -> Result<RangeResponse, DirectError> {
            REQUESTS.fetch_add(1, Ordering::SeqCst);
            assert_eq!((start, end, validator), (0, 3, Some("\"owned\"")));
            assert!(timeout > Duration::ZERO && timeout <= Duration::from_secs(7));
            match target.url.path() {
                "/error" => return Err(DirectError::Connection),
                "/cancel" => cancelled.store(true, Ordering::SeqCst),
                "/late" => std::thread::sleep(Duration::from_millis(60)),
                _ => {}
            }
            Ok(RangeResponse {
                status: 206,
                bytes: vec![1, 2, 3, 4],
                ..RangeResponse::default()
            })
        }
    }

    fn target(path: &str) -> PinnedTarget {
        PinnedTarget {
            // Fake backend never performs DNS or network requests.
            url: Url::parse(&format!("https://owned.example.test{path}")).unwrap(),
            addresses: vec!["8.8.4.4".parse().unwrap()],
        }
    }

    #[test]
    fn shared_transport_retires_errors_cancelled_requests_and_failed_renewal() {
        let c = AtomicBool::new(false);
        let mut pool = OwnedRangeTransport::<Fake>::open(&c).unwrap();
        let mut other = OwnedRangeTransport::<Fake>::open(&c).unwrap();
        let first = pool.backend.as_ref().unwrap().id;
        assert_ne!(first, other.backend.as_ref().unwrap().id);
        let request = |p: &mut OwnedRangeTransport<Fake>, route: &str, deadline| {
            p.request(&target(route), 0, 3, Some("\"owned\""), &c, deadline)
        };
        assert_eq!(request(&mut pool, "/ok", None).unwrap().bytes, [1, 2, 3, 4]);
        assert_eq!(request(&mut pool, "/ok", None).unwrap().bytes, [1, 2, 3, 4]);
        assert_eq!(pool.backend.as_ref().unwrap().id, first);

        let before = REQUESTS.load(Ordering::SeqCst);
        c.store(true, Ordering::SeqCst);
        assert_eq!(
            request(&mut pool, "/ok", None).err(),
            Some(DirectError::Superseded)
        );
        assert_eq!(REQUESTS.load(Ordering::SeqCst), before);
        assert!(pool.backend.is_none());
        assert_eq!(DROPPED.load(Ordering::SeqCst), 1);
        c.store(false, Ordering::SeqCst);
        request(&mut pool, "/ok", None).unwrap();
        assert_ne!(pool.backend.as_ref().unwrap().id, first);

        assert_eq!(
            request(&mut pool, "/error", None).err(),
            Some(DirectError::Connection)
        );
        assert!(pool.backend.is_none());
        assert_eq!(
            request(&mut pool, "/cancel", None).err(),
            Some(DirectError::Superseded)
        );
        assert!(pool.backend.is_none());
        c.store(false, Ordering::SeqCst);

        let before = REQUESTS.load(Ordering::SeqCst);
        let expired = Instant::now() - Duration::from_millis(1);
        assert_eq!(
            request(&mut pool, "/ok", Some(expired)).err(),
            Some(DirectError::VerificationTimeout)
        );
        assert_eq!(REQUESTS.load(Ordering::SeqCst), before);
        assert!(pool.backend.is_none());

        let before = REQUESTS.load(Ordering::SeqCst);
        let until = Instant::now() + Duration::from_millis(30);
        assert_eq!(
            request(&mut pool, "/late", Some(until)).err(),
            Some(DirectError::VerificationTimeout)
        );
        // Prove the backend actually executed before timing out; an already
        // expired admission budget is tested separately above.
        assert_eq!(REQUESTS.load(Ordering::SeqCst), before + 1);
        assert!(pool.backend.is_none());

        request(&mut pool, "/ok", None).unwrap();
        let prior = REQUESTS.load(Ordering::SeqCst);
        assert_eq!(
            pool.request(&target("/ok"), 4, 0, None, &c, None).err(),
            Some(DirectError::Invalid)
        );
        assert_eq!(REQUESTS.load(Ordering::SeqCst), prior);
        assert!(pool.backend.is_none());

        request(&mut pool, "/ok", None).unwrap();
        FAIL_OPEN.store(true, Ordering::SeqCst);
        assert_eq!(pool.renew(&c), Err(DirectError::Connection));
        assert!(
            pool.backend.is_none(),
            "failed replacement must not retain previous pool"
        );
        FAIL_OPEN.store(false, Ordering::SeqCst);
        // Retirement of one owner must never disturb the other.
        assert_eq!(
            request(&mut other, "/ok", None).unwrap().bytes,
            [1, 2, 3, 4]
        );
        drop(other);
        drop(pool);
        assert_eq!(
            OPENED.load(Ordering::SeqCst),
            DROPPED.load(Ordering::SeqCst)
        );
    }

    /// Actual existing macOS curl backend through the same transport contract.
    /// Explicitly isolate the process counter; this is a legacy comparison,
    /// not a native Windows implementation or Windows acceptance.
    #[cfg(all(target_os = "macos", feature = "mpv"))]
    #[test]
    #[ignore = "single-test process-count comparison; explicitly run on macOS"]
    fn shared_legacy_backend_preserves_owned_wire_and_cancellation_before_spawn() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let worker = std::thread::spawn(move || {
            for (start, end, payload) in [(0, 3, b"0123"), (4, 7, b"4567")] {
                let until = Instant::now() + Duration::from_secs(5);
                let mut socket = loop {
                    match listener.accept() {
                        Ok((socket, peer)) => {
                            assert!(peer.ip().is_loopback());
                            break socket;
                        }
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < until =>
                        {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        other => panic!("owned legacy listener: {other:?}"),
                    }
                };
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                socket
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(&socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line, "GET /owned HTTP/1.1\r\n");
                let mut range = false;
                let mut validator = false;
                let mut identity = false;
                let mut header_len = 0;
                loop {
                    line.clear();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    header_len += line.len();
                    assert!(header_len <= 4096);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':') {
                        if key.eq_ignore_ascii_case("range") {
                            range = value.trim() == format!("bytes={start}-{end}");
                        }
                        if key.eq_ignore_ascii_case("if-match") {
                            validator = value.trim() == "\"owned\"";
                        }
                        if key.eq_ignore_ascii_case("accept-encoding") {
                            identity = value.trim() == "identity";
                        }
                    }
                }
                assert!(range && validator && identity);
                drop(reader);
                write!(socket, "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Length: 4\r\nContent-Range: bytes {start}-{end}/16\r\nETag: \"owned\"\r\nConnection: close\r\n\r\n").unwrap();
                socket.write_all(payload).unwrap();
            }
        });
        let target = PinnedTarget {
            url: Url::parse(&format!("http://{address}/owned")).unwrap(),
            addresses: vec![address.ip()],
        };
        let cancel = AtomicBool::new(false);
        let mut transport = OwnedRangeTransport::<LegacyProcessBackend>::open(&cancel).unwrap();
        let before = crate::media::direct::RANGE_SUBPROCESSES.load(Ordering::Relaxed);
        let first = transport
            .request(&target, 0, 3, Some("\"owned\""), &cancel, None)
            .unwrap();
        assert_eq!(super::super::range_total(&first, 0, 3).unwrap(), 16);
        assert_eq!(first.bytes, b"0123");
        assert_eq!(
            crate::media::direct::RANGE_SUBPROCESSES.load(Ordering::Relaxed) - before,
            1
        );
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            transport
                .request(&target, 4, 7, Some("\"owned\""), &cancel, None)
                .err(),
            Some(DirectError::Superseded)
        );
        assert_eq!(
            crate::media::direct::RANGE_SUBPROCESSES.load(Ordering::Relaxed) - before,
            1
        );
        assert!(transport.backend.is_none());
        cancel.store(false, Ordering::Relaxed);
        let second = transport
            .request(&target, 4, 7, Some("\"owned\""), &cancel, None)
            .unwrap();
        assert_eq!(second.bytes, b"4567");
        assert_eq!(super::super::range_total(&second, 4, 7).unwrap(), 16);
        worker.join().unwrap();
        let launched = crate::media::direct::RANGE_SUBPROCESSES.load(Ordering::Relaxed) - before;
        eprintln!("W2 legacy adapter: two exact ranges, {launched} children, cancelled range launched no child");
        assert_eq!(launched, 2);
    }
}
