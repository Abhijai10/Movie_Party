//! A loopback, capability-URL origin for the official IFrame API wrapper.
//! It serves three compiled assets only: no proxy, IPC, filesystem or cookies.
use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
pub struct EmbedServer {
    pub origin: String,
    pub page: String,
    stop: Arc<AtomicBool>,
    task: Option<thread::JoinHandle<()>>,
}
impl EmbedServer {
    pub fn start() -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|_| "Could not start the local YouTube player origin")?;
        let address = listener
            .local_addr()
            .map_err(|_| "Missing local player address")?;
        listener
            .set_nonblocking(true)
            .map_err(|_| "Could not configure local player origin")?;
        let prefix = format!("/{}/", uuid::Uuid::now_v7());
        let origin = format!("http://{address}");
        let page = format!("{origin}{prefix}player.html");
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let host = address.to_string();
        let task = thread::spawn(move || {
            while !quit.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => serve(stream, &host, &prefix, &quit),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(15))
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            origin,
            page,
            stop,
            task: Some(task),
        })
    }
}
impl Drop for EmbedServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(task) = self.task.take() {
            let _ = task.join();
        }
    }
}
const MAX_HEADER_BYTES: usize = 8192;
const HEADER_BUDGET: Duration = Duration::from_secs(5);
const RESPONSE_BUDGET: Duration = Duration::from_millis(500);
const STOP_POLL: Duration = Duration::from_millis(100);

fn io_budget(stop: &AtomicBool, deadline: Instant) -> Option<Duration> {
    if stop.load(Ordering::Acquire) {
        return None;
    }
    let remaining = deadline.checked_duration_since(Instant::now())?;
    (!remaining.is_zero()).then_some(remaining.min(STOP_POLL))
}

fn retryable_io(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

/// Preserve the original five-second opportunity for a slow legitimate
/// request, but cap the complete header, not each successive partial read.
/// Polling the stop flag also keeps origin retirement independent of a
/// stalled/abandoned browser connection.
fn request_head(stream: &mut TcpStream, stop: &AtomicBool) -> Option<Vec<u8>> {
    let deadline = Instant::now() + HEADER_BUDGET;
    let mut input = Vec::new();
    let mut buf = [0; 1024];
    while input.len() < MAX_HEADER_BYTES {
        stream
            .set_read_timeout(Some(io_budget(stop, deadline)?))
            .ok()?;
        let count = buf.len().min(MAX_HEADER_BYTES - input.len());
        match stream.read(&mut buf[..count]) {
            Ok(0) => return None,
            Ok(n) => input.extend_from_slice(&buf[..n]),
            Err(e) if retryable_io(e.kind()) => continue,
            Err(_) => return None,
        }
        io_budget(stop, deadline)?;
        if let Some(end) = input.windows(4).position(|p| p == b"\r\n\r\n") {
            // Treat only a complete header as the request. Never parse an
            // incomplete capped buffer or bytes after the header boundary.
            input.truncate(end + 4);
            return Some(input);
        }
    }
    None
}

/// Only a regular GET request with one exact Host can select a compiled
/// asset. Reject malformed request lines, duplicate Host and broken header
/// lines rather than searching arbitrary partial input for a matching Host.
fn requested_asset<'a>(head: &'a [u8], host: &str, prefix: &str) -> Option<&'a str> {
    let request = std::str::from_utf8(head).ok()?.strip_suffix("\r\n\r\n")?;
    let mut lines = request.split("\r\n");
    let mut parts = lines.next()?.split(' ');
    if parts.next()? != "GET" {
        return None;
    }
    let path = parts.next()?;
    if !matches!(parts.next()?, "HTTP/1.0" | "HTTP/1.1") || parts.next().is_some() {
        return None;
    }
    let mut seen_host = false;
    for line in lines {
        let (name, value) = line.split_once(':')?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            || value.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f)
        {
            return None;
        }
        if name.eq_ignore_ascii_case("host") {
            if seen_host || value.trim_matches([' ', '\t']) != host {
                return None;
            }
            seen_host = true;
        }
    }
    if !seen_host {
        return None;
    }
    path.strip_prefix(prefix)
}

fn write_bounded(stream: &mut TcpStream, mut response: &[u8], stop: &AtomicBool) {
    let deadline = Instant::now() + RESPONSE_BUDGET;
    while !response.is_empty() {
        let Some(timeout) = io_budget(stop, deadline) else {
            return;
        };
        if stream.set_write_timeout(Some(timeout)).is_err() {
            return;
        }
        match stream.write(response) {
            Ok(0) => return,
            Ok(n) => response = &response[n..],
            Err(e) if retryable_io(e.kind()) => continue,
            Err(_) => return,
        }
    }
}

fn serve(mut stream: TcpStream, host: &str, prefix: &str, stop: &AtomicBool) {
    // macOS can give accepted sockets the listener's non-blocking flag.
    // Use bounded blocking reads/writes with a short stop poll instead.
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let Some(head) = request_head(&mut stream, stop) else {
        return;
    };
    let asset = requested_asset(&head, host, prefix);
    let (status, kind, body) = match asset {
        Some("player.html") => (
            "200 OK",
            "text/html; charset=utf-8",
            include_str!("../../../../src/youtube/bridge.html"),
        ),
        Some("bridge.js") => (
            "200 OK",
            "text/javascript; charset=utf-8",
            include_str!("../../../../src/youtube/bridge.js"),
        ),
        Some("bridge.css") => (
            "200 OK",
            "text/css; charset=utf-8",
            include_str!("../../../../src/youtube/bridge.css"),
        ),
        _ => ("404 Not Found", "text/plain", "Not found"),
    };
    // Natural HTTP Referer identifies this local wrapper. widget_referrer also
    // identifies our installed application; no unrelated site's identity is used.
    let csp="default-src 'none'; script-src 'self' https://www.youtube.com https://s.ytimg.com; style-src 'self'; frame-src https://www.youtube.com; img-src https://i.ytimg.com; connect-src https://www.youtube.com; frame-ancestors tauri://localhost http://tauri.localhost https://tauri.localhost http://localhost:1420 http://127.0.0.1:1420 http://127.0.0.1:1421";
    let response=format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nContent-Security-Policy: {csp}\r\nReferrer-Policy: strict-origin-when-cross-origin\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",body.len());
    write_bounded(&mut stream, response.as_bytes(), stop);
}
#[cfg(test)]
mod tests {
    use super::*;
    fn get(server: &EmbedServer, path: &str, host: &str) -> String {
        let address = server.origin.trim_start_matches("http://");
        let mut s = TcpStream::connect(address).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut data = String::new();
        s.read_to_string(&mut data).unwrap();
        data
    }
    #[test]
    fn loopback_assets_require_capability_path_and_exact_host_and_shutdown() {
        let server = EmbedServer::start().unwrap();
        let url = url::Url::parse(&server.page).unwrap();
        let host = server.origin.trim_start_matches("http://");
        let response = get(&server, url.path(), host);
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(response.contains("strict-origin-when-cross-origin"));
        assert!(response.contains("frame-ancestors"));
        let base = url.path().strip_suffix("player.html").unwrap();
        for (name, expected) in [
            (
                "bridge.js",
                include_str!("../../../../src/youtube/bridge.js"),
            ),
            (
                "bridge.css",
                include_str!("../../../../src/youtube/bridge.css"),
            ),
        ] {
            let asset = get(&server, &format!("{base}{name}"), host);
            assert!(asset.starts_with("HTTP/1.1 200"));
            assert_eq!(asset.split_once("\r\n\r\n").unwrap().1, expected);
        }
        assert!(get(&server, "/player.html", host).starts_with("HTTP/1.1 404"));
        assert!(get(&server, url.path(), "attacker.invalid").starts_with("HTTP/1.1 404"));
        assert!(get(&server, "/../Cargo.toml", host).starts_with("HTTP/1.1 404"));
        let address = host.to_owned();
        drop(server);
        assert!(TcpStream::connect(address).is_err());
    }
    #[test]
    fn incomplete_header_cannot_hold_origin_teardown() {
        let server = EmbedServer::start().unwrap();
        let url = url::Url::parse(&server.page).unwrap();
        let host = server.origin.trim_start_matches("http://");
        let mut stalled = TcpStream::connect(host).unwrap();
        write!(stalled, "GET {} HTTP/1.1\r\nHost: {host}\r\n", url.path()).unwrap();
        // Give the owning worker time to accept and begin its read.
        thread::sleep(Duration::from_millis(200));
        let started = std::time::Instant::now();
        drop(server);
        let elapsed = started.elapsed();
        drop(stalled);
        println!("B3 stop with incomplete header: {elapsed:?}");
        assert!(
            elapsed < Duration::from_secs(1),
            "stop joined a blocked header read"
        );
    }

    #[test]
    fn incomplete_header_at_byte_limit_cannot_serve_an_asset() {
        let server = EmbedServer::start().unwrap();
        let url = url::Url::parse(&server.page).unwrap();
        let host = server.origin.trim_start_matches("http://");
        let mut s = TcpStream::connect(host).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut unfinished =
            format!("GET {} HTTP/1.1\r\nHost: {host}\r\nX-Partial: ", url.path()).into_bytes();
        unfinished.resize(8192, b'x');
        s.write_all(&unfinished).unwrap();
        let mut data = Vec::new();
        let result = s.read_to_end(&mut data);
        println!(
            "B3 incomplete capped request got {} bytes; read={result:?}",
            data.len()
        );
        assert!(
            !data.starts_with(b"HTTP/1.1 200"),
            "incomplete HTTP header served an asset"
        );
        // The byte cap itself remains inclusive for a complete, valid header.
        let mut complete = format!(
            "GET {} HTTP/1.1\r\nHost: {host}\r\nX-Complete: ",
            url.path()
        )
        .into_bytes();
        complete.resize(MAX_HEADER_BYTES - 4, b'x');
        complete.extend_from_slice(b"\r\n\r\n");
        let mut next = TcpStream::connect(host).unwrap();
        next.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        next.write_all(&complete).unwrap();
        data.clear();
        next.read_to_end(&mut data).unwrap();
        assert!(data.starts_with(b"HTTP/1.1 200"));
    }

    #[test]
    fn trickling_header_has_one_absolute_budget_and_releases_next_request() {
        let server = EmbedServer::start().unwrap();
        let url = url::Url::parse(&server.page).unwrap();
        let host = server.origin.trim_start_matches("http://");
        let mut stalled = TcpStream::connect(host).unwrap();
        stalled
            .set_read_timeout(Some(Duration::from_secs(7)))
            .unwrap();
        write!(
            stalled,
            "GET {} HTTP/1.1\r\nHost: {host}\r\nX-Slow: ",
            url.path()
        )
        .unwrap();
        let mut writer = stalled.try_clone().unwrap();
        writer
            .set_write_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let stop = done.clone();
        let feeder = thread::spawn(move || {
            let started = std::time::Instant::now();
            let mut sent = 0;
            while !stop.load(Ordering::Acquire) && started.elapsed() < Duration::from_secs(8) {
                thread::sleep(Duration::from_millis(250));
                if stop.load(Ordering::Acquire) || writer.write_all(b"x").is_err() {
                    break;
                }
                sent += 1;
            }
            sent
        });
        let started = std::time::Instant::now();
        let mut byte = [0];
        let result = stalled.read(&mut byte);
        let elapsed = started.elapsed();
        done.store(true, Ordering::Release);
        let sent = feeder.join().unwrap();
        drop(stalled);
        println!("B3 trickled {sent} bytes; read={result:?}; elapsed={elapsed:?}");
        assert!(sent >= 4, "fixture did not exercise repeated partial reads");
        let closed = matches!(result, Ok(0))
            || matches!(result, Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset);
        assert!(
            closed && elapsed < Duration::from_millis(6500),
            "partial reads restarted the header deadline"
        );
        assert!(get(&server, url.path(), host).starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn complete_headers_require_one_exact_host_and_valid_request_line() {
        let server = EmbedServer::start().unwrap();
        let url = url::Url::parse(&server.page).unwrap();
        let host = server.origin.trim_start_matches("http://");
        for raw in [
            format!(
                "GET {} HTTP/1.1\r\nHost: wrong.invalid\r\nHost: {host}\r\n\r\n",
                url.path()
            ),
            format!("GET {} HTTP/1.1 extra\r\nHost: {host}\r\n\r\n", url.path()),
            format!(
                "GET {} HTTP/1.1\r\nHost: {host}\r\ninvalid line\r\n\r\n",
                url.path()
            ),
        ] {
            let mut s = TcpStream::connect(host).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            s.write_all(raw.as_bytes()).unwrap();
            let mut data = Vec::new();
            let _ = s.read_to_end(&mut data);
            assert!(
                !data.starts_with(b"HTTP/1.1 200"),
                "malformed HTTP request served an asset"
            );
        }
    }

    #[test]
    fn valid_fragmented_request_can_arrive_over_more_than_one_second() {
        let server = EmbedServer::start().unwrap();
        let url = url::Url::parse(&server.page).unwrap();
        let host = server.origin.trim_start_matches("http://");
        let mut s = TcpStream::connect(host).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        write!(s, "GET {} HTTP/1.1\r\nHost: ", url.path()).unwrap();
        thread::sleep(Duration::from_millis(1100));
        write!(s, "{host}\r\nUser-Agent: fixture\r\n\r\n").unwrap();
        let mut data = String::new();
        s.read_to_string(&mut data).unwrap();
        assert!(data.starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn a_request_that_arrives_late() {
        let server = EmbedServer::start().unwrap();
        let url = url::Url::parse(&server.page).unwrap();
        let host = server.origin.trim_start_matches("http://");
        let mut s = TcpStream::connect(host).unwrap();
        thread::sleep(Duration::from_millis(150));
        let _ = write!(s, "GET {} HTTP/1.1\r\nHost: {host}\r\n\r\n", url.path());
        let mut data = String::new();
        let _ = s.read_to_string(&mut data);
        assert!(data.starts_with("HTTP/1.1 200"), "response was {data:?}");
    }
}
