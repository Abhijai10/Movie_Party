//! On macOS use the system TLS-capable range client with one private easy
//! handle per guarded source. This module deliberately exposes no general URL
//! fetch, proxy configuration, credentials or unbounded response interface.
use super::*;
use std::{
    ffi::{c_char, c_int, c_void, CString},
    io::Cursor,
    ptr::{self, NonNull},
    sync::OnceLock,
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

pub(super) struct Client(NonNull<c_void>);

// The CURL easy handle moves but is never shared across requests or used
// simultaneously. DirectMedia serializes every miss, including revalidation.
unsafe impl Send for Client {}

impl Client {
    pub(super) fn new() -> Result<Self, DirectError> {
        private_trust_environment()?;
        static INIT: OnceLock<bool> = OnceLock::new();
        if !*INIT.get_or_init(|| unsafe { mp_direct_http_global_init() != 0 }) {
            return Err(DirectError::Connection);
        }
        NonNull::new(unsafe { mp_direct_http_new() })
            .map(Self)
            .ok_or(DirectError::Connection)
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
