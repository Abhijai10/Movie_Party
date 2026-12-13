//! The phone remote's wire format: as much HTTP/1.1 as one small page and a
//! JSON API need, and no more.
//!
//! This path is blocking and handles a handful of requests a minute, so a
//! bounded parser that can be tested without a socket is a better trade than a
//! server framework. Every limit here is a security limit: the phone is an
//! untrusted client on the private network.

use std::io::Read;

/// Request line plus headers must fit in this much before parsing starts.
const MAX_HEAD_BYTES: usize = 8 * 1024;
const MAX_HEADERS: usize = 40;
const MAX_HEADER_LINE: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The bearer token, exactly as sent. Validation is the caller's job.
    pub fn bearer(&self) -> Option<&str> {
        let raw = self.header("authorization")?;
        let (scheme, token) = raw.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("bearer") {
            return None;
        }
        let token = token.trim();
        if token.is_empty() || token.len() > 128 {
            return None;
        }
        Some(token)
    }

    pub fn query_param(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// Not a request this server can answer.
    Malformed,
    /// The declared or delivered body is larger than the server accepts.
    TooLarge,
}

impl ParseError {
    pub fn status(self) -> u16 {
        match self {
            ParseError::TooLarge => 413,
            ParseError::Malformed => 400,
        }
    }
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

/// Parse a complete request. `max_body` bounds the body, not the headers.
pub fn parse_request(raw: &[u8], max_body: usize) -> Result<Request, ParseError> {
    let head_end = find_header_end(raw).ok_or(ParseError::Malformed)?;
    if head_end > MAX_HEAD_BYTES {
        return Err(ParseError::TooLarge);
    }
    let head = std::str::from_utf8(&raw[..head_end]).map_err(|_| ParseError::Malformed)?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or(ParseError::Malformed)?;
    let mut parts = request_line.split(' ');
    let method = parts.next().ok_or(ParseError::Malformed)?;
    let target = parts.next().ok_or(ParseError::Malformed)?;
    let version = parts.next().ok_or(ParseError::Malformed)?;
    if parts.next().is_some() {
        return Err(ParseError::Malformed);
    }
    if !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("POST") {
        return Err(ParseError::Malformed);
    }
    if !version.starts_with("HTTP/1.") {
        return Err(ParseError::Malformed);
    }
    if !target.starts_with('/') || target.len() > 512 {
        return Err(ParseError::Malformed);
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, parse_query(query)),
        None => (target, Vec::new()),
    };

    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if line.len() > MAX_HEADER_LINE || headers.len() >= MAX_HEADERS {
            return Err(ParseError::Malformed);
        }
        let (name, value) = line.split_once(':').ok_or(ParseError::Malformed)?;
        if name.is_empty() || name.len() > 64 {
            return Err(ParseError::Malformed);
        }
        headers.push((name.to_ascii_lowercase(), value.trim().to_string()));
    }
    if headers.iter().any(|(name, _)| name == "transfer-encoding") {
        return Err(ParseError::Malformed);
    }

    let declared: usize = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .map(|(_, value)| value.parse::<usize>())
        .transpose()
        .map_err(|_| ParseError::Malformed)?
        .unwrap_or(0);
    if declared > max_body {
        return Err(ParseError::TooLarge);
    }
    let body_start = head_end + 4;
    let body = raw
        .get(body_start..body_start + declared)
        .ok_or(ParseError::Malformed)?;

    Ok(Request {
        method: method.to_ascii_uppercase(),
        path: path.to_string(),
        query,
        headers,
        body: body.to_vec(),
    })
}

fn parse_query(raw: &str) -> Vec<(String, String)> {
    raw.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((key, value)) => (percent_decode(key), percent_decode(value)),
            None => (percent_decode(pair), String::new()),
        })
        .collect()
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
                match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    None => {
                        out.push(b'%');
                        index += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Read one request off a socket. Bounded on both the header and body sides, so
/// a client that never finishes its headers cannot hold the connection open
/// beyond the socket timeout.
pub fn read_request(reader: &mut impl Read, max_body: usize) -> Result<Request, ParseError> {
    let limit = MAX_HEAD_BYTES + max_body + 4;
    let mut buffer = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    loop {
        let read = reader.read(&mut chunk).map_err(|_| ParseError::Malformed)?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > limit {
            return Err(ParseError::TooLarge);
        }
        if find_header_end(&buffer).is_some() {
            // Once the head is in, `parse_request` knows whether more body is
            // owed; read until it is satisfied or the client stops sending.
            if let Ok(request) = parse_request(&buffer, max_body) {
                if request.method == "GET" {
                    return Ok(request);
                }
                let body_start = find_header_end(&buffer).unwrap_or(0) + 4;
                let declared: usize = request
                    .header("content-length")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0);
                if buffer.len() >= body_start + declared {
                    return Ok(request);
                }
            }
        }
    }
    parse_request(&buffer, max_body)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "OK",
    }
}

/// One response, always closed after writing. The page is served with a strict
/// CSP: it loads its own script and stylesheet and nothing else.
pub fn response(status: u16, content_type: &str, body: &[u8]) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {length}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\
         Connection: close\r\n\r\n",
        length = body.len(),
        reason = reason(status)
    );
    let mut out = Vec::with_capacity(head.len() + body.len());
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(body);
    out
}

pub fn json(status: u16, value: &serde_json::Value) -> Vec<u8> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    response(status, "application/json; charset=utf-8", &body)
}

pub fn error(status: u16, code: &str, message: &str) -> Vec<u8> {
    json(
        status,
        &serde_json::json!({ "error": { "code": code, "message": message } }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_response_refuses_caching_and_pins_the_csp() {
        let response = response(200, "text/html; charset=utf-8", b"page");
        let head = String::from_utf8_lossy(&response);
        assert!(head.contains("Cache-Control: no-store"));
        assert!(head.contains("Content-Security-Policy: default-src 'none'; script-src 'self';"));
        assert!(head.contains("X-Content-Type-Options: nosniff"));
    }

    #[test]
    fn parses_a_get_with_a_query() {
        let raw = b"GET /api/state?since=12&device=a1 HTTP/1.1\r\nHost: 100.64.0.2\r\n\r\n";
        let request = parse_request(raw, 1024).expect("request");
        assert_eq!(request.method, "GET");
        assert_eq!(request.path, "/api/state");
        assert_eq!(request.query_param("since"), Some("12"));
        assert_eq!(request.query_param("device"), Some("a1"));
        assert_eq!(request.header("host"), Some("100.64.0.2"));
        assert!(request.body.is_empty());
    }

    #[test]
    fn parses_a_post_body_and_requires_all_of_it() {
        let raw = b"POST /api/command HTTP/1.1\r\nContent-Length: 9\r\n\r\n{\"a\":001}";
        let request = parse_request(raw, 1024).expect("request");
        assert_eq!(request.body, b"{\"a\":001}");
        let short = b"POST /api/command HTTP/1.1\r\nContent-Length: 9\r\n\r\n{\"a\":";
        assert_eq!(parse_request(short, 1024), Err(ParseError::Malformed));
    }

    #[test]
    fn an_oversized_body_is_refused_before_reading_it() {
        let raw = b"POST /api/command HTTP/1.1\r\nContent-Length: 99999\r\n\r\n";
        assert_eq!(parse_request(raw, 1024), Err(ParseError::TooLarge));
    }

    #[test]
    fn a_hostile_request_line_is_refused() {
        assert_eq!(
            parse_request(b"DELETE /api/state HTTP/1.1\r\n\r\n", 1024),
            Err(ParseError::Malformed)
        );
        assert_eq!(
            parse_request(b"GET http://evil.example/ HTTP/1.1\r\n\r\n", 1024),
            Err(ParseError::Malformed)
        );
        assert_eq!(
            parse_request(b"GET /no-terminator HTTP/1.1\r\n", 1024),
            Err(ParseError::Malformed)
        );
        assert_eq!(
            parse_request(
                b"POST /api/command HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
                1024
            ),
            Err(ParseError::Malformed)
        );
    }

    #[test]
    fn bearer_tokens_are_read_only_from_the_authorization_header() {
        let raw = b"GET /api/state?token=leaked HTTP/1.1\r\nAuthorization: Bearer abc123\r\n\r\n";
        let request = parse_request(raw, 1024).expect("request");
        assert_eq!(request.bearer(), Some("abc123"));
        let wrong = b"GET /api/state HTTP/1.1\r\nAuthorization: Basic abc123\r\n\r\n";
        assert_eq!(parse_request(wrong, 1024).unwrap().bearer(), None);
        assert_eq!(
            parse_request(b"GET / HTTP/1.1\r\n\r\n", 1024)
                .unwrap()
                .bearer(),
            None
        );
    }

    #[test]
    fn query_values_are_percent_decoded() {
        let request = parse_request(b"GET /?name=Ann%27s+phone HTTP/1.1\r\n\r\n", 64).unwrap();
        assert_eq!(request.query_param("name"), Some("Ann's phone"));
    }

    #[test]
    fn reading_stops_when_the_declared_body_is_complete() {
        let payload = b"POST /api/command HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}";
        let mut cursor = std::io::Cursor::new(payload.to_vec());
        let request = read_request(&mut cursor, 1024).expect("request");
        assert_eq!(request.body, b"{}");
    }

    #[test]
    fn a_truncated_request_is_refused_rather_than_read_forever() {
        let payload = b"POST /api/command HTTP/1.1\r\nContent-Length: 20\r\n\r\n{}";
        let mut cursor = std::io::Cursor::new(payload.to_vec());
        assert_eq!(read_request(&mut cursor, 1024), Err(ParseError::Malformed));
    }

    #[test]
    fn responses_carry_the_security_headers_and_exact_length() {
        let response = response(200, "text/html; charset=utf-8", b"<p>hi</p>");
        let text = String::from_utf8(response).expect("utf8");
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(text.contains("Content-Length: 9\r\n"));
        assert!(text.contains("default-src 'none'"));
        assert!(text.contains("X-Content-Type-Options: nosniff"));
        assert!(text.ends_with("<p>hi</p>"));
        let error = error(401, "MP-MOB-006", "not paired");
        let text = String::from_utf8(error).expect("utf8");
        assert!(text.starts_with("HTTP/1.1 401 Unauthorized\r\n"));
        assert!(text.contains("\"code\":\"MP-MOB-006\""));
    }
}
