//! Native TLS-capable range client with one private easy/multi pair per
//! guarded source. macOS uses the system libcurl; the opt-in Windows
//! developer candidate uses the reviewed static Schannel profile. This
//! fixed boundary exposes no general URL fetch or ambient credentials.
use super::*;
use std::{
    ffi::{c_char, c_int, c_void, CString},
    io::Cursor,
    ptr::{self, NonNull},
    sync::{Condvar, OnceLock},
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

extern "C" fn is_cancelled(cancel: *const c_void) -> c_int {
    // The caller holds the immutable AtomicBool for the entire synchronous C
    // call. C never retains its pointer after returning.
    c_int::from(unsafe { &*cancel.cast::<AtomicBool>() }.load(Ordering::Relaxed))
}

fn private_trust_environment() -> Result<(), DirectError> {
    // Unlike the old curl child, this code cannot safely edit the globally
    // inherited environment of a multi-threaded desktop app. Fail closed if
    // debug key logging or external TLS trust/backend overrides are present.
    for name in [
        "SSLKEYLOGFILE",
        "CURL_CA_BUNDLE",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "CURL_SSL_BACKEND",
    ] {
        if std::env::var_os(name).is_some() {
            return Err(DirectError::Connection);
        }
    }
    Ok(())
}

// Initialization is process-wide and does not receive a URL, a handle, a
// room, or any owner's cancellation flag. Never make the first owner block
// inside system startup or start one initializer per rejected/cancelled room.
#[derive(Clone, Copy, PartialEq)]
enum InitState {
    Cold,
    Running,
    Done(bool),
}
struct InitGate {
    state: Mutex<InitState>,
    done: Condvar,
}
impl InitGate {
    fn cold() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(InitState::Cold),
            done: Condvar::new(),
        })
    }
    fn wait(
        self: &Arc<Self>,
        cancel: &AtomicBool,
        budget: Duration,
        initialize: impl FnOnce() -> bool + Send + 'static,
    ) -> Result<(), DirectError> {
        let until = Instant::now() + budget;
        let mut state = self.state.lock().map_err(|_| DirectError::Connection)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        if *state == InitState::Cold {
            *state = InitState::Running;
            let gate = Arc::clone(self);
            if std::thread::Builder::new()
                .name("mp-http-init".into())
                .spawn(move || {
                    let ok = initialize();
                    if let Ok(mut s) = gate.state.lock() {
                        *s = InitState::Done(ok);
                        gate.done.notify_all();
                    }
                })
                .is_err()
            {
                *state = InitState::Done(false);
                self.done.notify_all();
            }
        }
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(DirectError::Superseded);
            }
            if let InitState::Done(ok) = *state {
                return if ok {
                    Ok(())
                } else {
                    Err(DirectError::Connection)
                };
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(DirectError::VerificationTimeout);
            }
            // The existing cancellation API is an AtomicBool, not a notifier.
            // Waiters sleep; only the small retirement poll is periodic.
            state = self
                .done
                .wait_timeout(state, left.min(Duration::from_millis(25)))
                .map_err(|_| DirectError::Connection)?
                .0;
        }
    }
}
fn global_init_gate() -> &'static Arc<InitGate> {
    static GATE: OnceLock<Arc<InitGate>> = OnceLock::new();
    GATE.get_or_init(InitGate::cold)
}
#[cfg(all(test, feature = "mpv"))]
pub(super) fn initializing_for_test() -> bool {
    *global_init_gate().state.lock().unwrap() == InitState::Running
}

pub(super) struct Client(NonNull<c_void>);

// The CURL easy handle moves but is never shared across requests or used
// simultaneously. DirectMedia serializes every miss, including revalidation.
unsafe impl Send for Client {}

impl Client {
    #[cfg(test)]
    pub(super) fn new() -> Result<Self, DirectError> {
        Self::new_cancellable(&AtomicBool::new(false))
    }
    pub(super) fn new_cancellable(cancel: &AtomicBool) -> Result<Self, DirectError> {
        private_trust_environment()?;
        global_init_gate().wait(cancel, EXACT_VERIFY_BUDGET, || unsafe {
            mp_direct_http_global_init() != 0
        })?;
        private_trust_environment()?;
        if cancel.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        let handle = NonNull::new(unsafe { mp_direct_http_new() })
            .map(Self)
            .ok_or(DirectError::Connection)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        Ok(handle)
    }

    #[cfg(test)]
    pub(super) fn marker(&self) -> usize {
        self.0.as_ptr() as usize
    }

    #[cfg(test)]
    pub(super) fn request(
        &mut self,
        target: &PinnedTarget,
        start: u64,
        end: u64,
        validator: Option<&str>,
        cancelled: &AtomicBool,
    ) -> Result<RangeResponse, DirectError> {
        self.request_bounded(
            target,
            start,
            end,
            validator,
            cancelled,
            Duration::from_secs(7),
        )
    }
    pub(super) fn request_bounded(
        &mut self,
        target: &PinnedTarget,
        start: u64,
        end: u64,
        validator: Option<&str>,
        cancelled: &AtomicBool,
        timeout: Duration,
    ) -> Result<RangeResponse, DirectError> {
        private_trust_environment()?;
        let needed = requested_bytes(start, end)?;
        let cstr = |s: String| CString::new(s).map_err(|_| DirectError::Invalid);
        let url = cstr(target.url.as_str().to_owned())?;
        let port = target
            .url
            .port_or_known_default()
            .ok_or(DirectError::Invalid)?;
        let chosen = target.selected_address()?;
        let address = cstr(chosen.to_string())?;
        let pin = match target.url.host() {
            Some(Host::Domain(domain)) => {
                let value = match chosen {
                    IpAddr::V4(ip) => ip.to_string(),
                    IpAddr::V6(ip) => format!("[{ip}]"),
                };
                Some(cstr(format!("{domain}:{port}:{value}"))?)
            }
            Some(Host::Ipv4(_) | Host::Ipv6(_)) => None,
            None => return Err(DirectError::Invalid),
        };
        let range = cstr(format!("{start}-{end}"))?;
        let condition = validator
            .map(|value| cstr(format!("If-Match: {value}")))
            .transpose()?;
        let mut headers = vec![0; MAX_HEADER];
        // Permit enough to classify a server ignoring Range, also when the
        // requested last block would have fewer than 512 bytes.
        let mut body = vec![0; (needed as usize + 1).max(512)];
        let (mut header_len, mut body_len) = (0, 0);
        let result = unsafe {
            mp_direct_http_range(
                self.0.as_ptr(),
                url.as_ptr(),
                pin.as_ref().map_or(ptr::null(), |p| p.as_ptr()),
                address.as_ptr(),
                port,
                range.as_ptr(),
                condition.as_ref().map_or(ptr::null(), |p| p.as_ptr()),
                headers.as_mut_ptr(),
                headers.len(),
                &mut header_len,
                body.as_mut_ptr(),
                body.len(),
                &mut body_len,
                timeout.as_millis().clamp(1, 7000) as c_int,
                (cancelled as *const AtomicBool).cast(),
                is_cancelled,
            )
        };
        match result {
            0 => {}
            2 => return Err(DirectError::Unsupported),
            3 => return Err(DirectError::Superseded),
            _ => return Err(DirectError::Connection),
        }
        let mut header = Cursor::new(headers.get(..header_len).ok_or(DirectError::Unsupported)?);
        let mut response = parse_response_headers(&mut header)?;
        // Trailer fields are not used as identity validators.
        if header.position() as usize != header_len
            || body_len > body.len()
            || (response.status == 206 && body_len as u64 > needed)
        {
            return Err(DirectError::Unsupported);
        }
        body.truncate(body_len);
        response.bytes = body;
        Ok(response)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            mp_direct_http_free(self.0.as_ptr());
        }
    }
}

#[cfg(test)]
mod init_gate_tests {
    use super::*;
    use std::sync::mpsc;
    #[test]
    fn w2_mac_http_init_waiters_retire_without_restarting_or_releasing_pending_work() {
        let gate = InitGate::cold();
        let cancel = AtomicBool::new(false);
        let (began, running) = mpsc::channel();
        let (release, proceed) = mpsc::channel();
        std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                gate.wait(&cancel, Duration::from_secs(3), move || {
                    began.send(()).unwrap();
                    proceed.recv_timeout(Duration::from_secs(3)).unwrap();
                    true
                })
            });
            running.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(
                gate.wait(
                    &AtomicBool::new(false),
                    Duration::from_millis(20),
                    || panic!("duplicate init")
                ),
                Err(DirectError::VerificationTimeout)
            );
            let t = Instant::now();
            cancel.store(true, Ordering::Relaxed);
            assert_eq!(first.join().unwrap(), Err(DirectError::Superseded));
            assert!(t.elapsed() < Duration::from_millis(250));
            assert!(*gate.state.lock().unwrap() == InitState::Running);
            release.send(()).unwrap();
            assert!(gate
                .wait(&AtomicBool::new(false), Duration::from_secs(2), || panic!(
                    "duplicate init"
                ))
                .is_ok());
            assert_eq!(
                gate.wait(&cancel, Duration::from_secs(2), || panic!("duplicate init")),
                Err(DirectError::Superseded)
            );
        });
    }
    #[test]
    fn w2_mac_http_init_failure_is_sticky_and_precancel_starts_no_worker() {
        let gate = InitGate::cold();
        assert_eq!(
            gate.wait(&AtomicBool::new(true), Duration::from_secs(1), || panic!(
                "must not start"
            )),
            Err(DirectError::Superseded)
        );
        assert!(*gate.state.lock().unwrap() == InitState::Cold);
        assert_eq!(
            gate.wait(&AtomicBool::new(false), Duration::from_secs(1), || false),
            Err(DirectError::Connection)
        );
        assert_eq!(
            gate.wait(&AtomicBool::new(false), Duration::from_secs(1), || panic!(
                "must not retry"
            )),
            Err(DirectError::Connection)
        );
    }
}
