//! HTTP/1.1 from scratch: just enough for a LAN page, a CLI and a few
//! agents, with the rules that matter on a board made explicit — bounded
//! heads and bodies, one body framing, and keep-alive that either side may
//! end. No TLS: the daemon is for a link-local bench, and a TLS proxy belongs
//! in front of it the day it leaves one.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;

use qroom_core::json::Json;

/// A head: the first line and the headers.
type Head = (String, Vec<(String, String)>);
/// What [`exchange`] returns: status, headers, body.
type Exchanged = (u16, Vec<(String, String)>, Vec<u8>);

/// Most bytes of request line plus headers.
pub const MAX_HEAD: usize = 16 * 1024;
/// Most bytes of body.
pub const MAX_BODY: usize = 512 * 1024;

/// Why a request could not be read.
#[derive(Debug)]
pub enum HttpError {
    /// Not HTTP, or HTTP this server refuses.
    Malformed(&'static str),
    /// The body is not JSON — and the parser says where.
    BadBody(String),
    /// Over a limit.
    TooLarge(&'static str),
    /// A framing this server does not speak.
    Unsupported(&'static str),
    /// Socket trouble.
    Io(io::Error),
}

impl From<io::Error> for HttpError {
    fn from(e: io::Error) -> Self {
        HttpError::Io(e)
    }
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Malformed(m) => write!(f, "malformed request: {m}"),
            HttpError::BadBody(m) => write!(f, "malformed request: {m}"),
            HttpError::TooLarge(m) => write!(f, "{m} over the limit"),
            HttpError::Unsupported(m) => write!(f, "{m} is not supported"),
            HttpError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for HttpError {}

impl HttpError {
    /// The status to answer with.
    pub fn status(&self) -> u16 {
        match self {
            HttpError::Malformed(_) | HttpError::BadBody(_) | HttpError::Io(_) => 400,
            HttpError::TooLarge(_) => 413,
            HttpError::Unsupported(_) => 501,
        }
    }

    /// Whether the peer simply went away or went quiet.
    pub fn is_idle(&self) -> bool {
        matches!(self, HttpError::Io(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe))
    }
}

/// A parsed request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// `GET`, `POST`, ... (upper case).
    pub method: String,
    /// The target as written.
    pub target: String,
    /// The path, percent-decoded.
    pub path: String,
    /// Query parameters, decoded.
    pub query: Vec<(String, String)>,
    /// `HTTP/1.1` or `HTTP/1.0`.
    pub version: String,
    /// Headers with lower-case names, in order.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
}

impl Request {
    /// A header's value (names are matched without regard to case).
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    /// A query parameter.
    pub fn query(&self, key: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// The body as JSON (an empty body is `null`).
    pub fn json(&self) -> Result<Json, HttpError> {
        if self.body.is_empty() {
            return Ok(Json::Null);
        }
        let text = std::str::from_utf8(&self.body)
            .map_err(|_| HttpError::Malformed("body is not utf-8"))?;
        // Say where, not just that: "nesting deeper than 64 at byte 39" is
        // a thing an agent can act on; "not valid JSON" is not. The parser's
        // message carries positions only, never the body's own bytes.
        Json::parse(text).map_err(|e| {
            let reason = e.to_string();
            // (`json: ` is the parser's own namespace; the sentence has it.)
            let reason = reason.strip_prefix("json: ").unwrap_or(&reason);
            HttpError::BadBody(format!("body is not valid JSON: {reason}"))
        })
    }

    /// Whether the client asked to close after this request.
    pub fn wants_close(&self) -> bool {
        let c = self.header("connection").unwrap_or("").to_ascii_lowercase();
        if c.split(',').any(|t| t.trim() == "close") {
            return true;
        }
        self.version == "HTTP/1.0" && !c.split(',').any(|t| t.trim() == "keep-alive")
    }
}

/// A response ready to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// Status code.
    pub status: u16,
    /// Headers to write before `Content-Length`.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
}

impl Response {
    /// An empty response with this status.
    pub fn status(status: u16) -> Response {
        Response {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// A JSON body.
    pub fn json(status: u16, body: &Json) -> Response {
        Response {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.to_string().into_bytes(),
        }
    }

    /// An HTML body.
    pub fn html(status: u16, body: &str) -> Response {
        Response {
            status,
            headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    /// A plain-text body.
    pub fn text(status: u16, body: &str) -> Response {
        Response {
            status,
            headers: vec![("Content-Type".into(), "text/plain; charset=utf-8".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    /// Add a header.
    pub fn with_header(mut self, name: &str, value: &str) -> Response {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

/// The reason phrase for a status this server sends.
pub fn reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        426 => "Upgrade Required",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

/// Decode `%xx` and `+` (in queries only).
pub fn percent_decode(s: &str, plus_is_space: bool) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                let h = (hexval(b[i + 1]), hexval(b[i + 2]));
                match h {
                    (Some(hi), Some(lo)) => {
                        out.push(hi * 16 + lo);
                        i += 3;
                    }
                    _ => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' if plus_is_space => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hexval(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (percent_decode(k, true), percent_decode(v, true)),
            None => (percent_decode(p, true), String::new()),
        })
        .collect()
}

fn is_token(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

/// Read a request head (first line plus headers). `Ok(None)` means the peer
/// closed (or went quiet) before sending anything — a clean end.
pub fn read_head<R: BufRead>(r: &mut R) -> Result<Option<Head>, HttpError> {
    let mut head: Vec<u8> = Vec::with_capacity(512);
    let mut first = true;
    loop {
        let avail = match r.fill_buf() {
            Ok(b) => b,
            Err(e)
                if first
                    && (e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut
                        || e.kind() == io::ErrorKind::UnexpectedEof) =>
            {
                return Ok(None)
            }
            Err(e) => return Err(e.into()),
        };
        if avail.is_empty() {
            return if first {
                Ok(None)
            } else {
                Err(HttpError::Malformed("connection closed mid-request"))
            };
        }
        first = false;
        if avail.contains(&b'\n') {
            let mut done = head.len();
            for (i, &c) in avail.iter().enumerate() {
                if c == b'\n' {
                    done = i + 1;
                    break;
                }
            }
            head.extend_from_slice(&avail[..done]);
            r.consume(done);
            if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
                break;
            }
        } else {
            head.extend_from_slice(avail);
            let n = avail.len();
            r.consume(n);
        }
        if head.len() > MAX_HEAD {
            return Err(HttpError::TooLarge("request head"));
        }
    }
    let text = std::str::from_utf8(&head).map_err(|_| HttpError::Malformed("head is not ascii"))?;
    let mut lines = text.split("\r\n").flat_map(|l| l.split('\n'));
    let line = lines
        .next()
        .ok_or(HttpError::Malformed("empty request"))?
        .to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    for l in lines {
        if l.is_empty() {
            continue;
        }
        if l.starts_with(' ') || l.starts_with('\t') {
            return Err(HttpError::Malformed("obs-fold headers"));
        }
        let (n, v) = l
            .split_once(':')
            .ok_or(HttpError::Malformed("header without a colon"))?;
        if n.is_empty() || !n.bytes().all(|c| is_token(c as char)) {
            return Err(HttpError::Malformed("header name"));
        }
        let v = v.trim_matches(|c| c == ' ' || c == '\t');
        headers.push((n.to_ascii_lowercase(), v.to_string()));
    }
    Ok(Some((line, headers)))
}

fn headers_get<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

/// Read one request from a buffered stream. `Ok(None)` means the peer closed
/// (or went quiet) before sending anything — a clean end.
pub fn read_request<R: BufRead>(r: &mut R) -> Result<Option<Request>, HttpError> {
    let Some((line, headers)) = read_head(r)? else {
        return Ok(None);
    };
    let mut parts = line.split(' ');
    let method = parts.next().ok_or(HttpError::Malformed("no method"))?;
    let target = parts.next().ok_or(HttpError::Malformed("no target"))?;
    let version = parts.next().ok_or(HttpError::Malformed("no version"))?;
    if parts.next().is_some()
        || method.is_empty()
        || !method
            .bytes()
            .all(|c| c.is_ascii_uppercase() || (!c.is_ascii_alphabetic() && is_token(c as char)))
    {
        return Err(HttpError::Malformed("request line"));
    }
    if !target.starts_with('/') {
        return Err(HttpError::Malformed("only origin-form targets"));
    }
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(HttpError::Malformed("only HTTP/1.0 and HTTP/1.1"));
    }
    if headers_get(&headers, "transfer-encoding").is_some() {
        return Err(HttpError::Unsupported("transfer-encoding"));
    }
    let length = match headers_get(&headers, "content-length") {
        Some(v) => v
            .parse::<usize>()
            .map_err(|_| HttpError::Malformed("content-length"))?,
        None => 0,
    };
    if length > MAX_BODY {
        return Err(HttpError::TooLarge("body"));
    }
    let mut body = vec![0u8; length];
    r.read_exact(&mut body)
        .map_err(|_| HttpError::Malformed("body shorter than content-length"))?;
    let (raw_path, q) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };
    let path = percent_decode(raw_path, false);
    let path = if path.len() > 1 && path.ends_with('/') {
        path[..path.len() - 1].to_string()
    } else {
        path
    };
    Ok(Some(Request {
        method: method.to_string(),
        target: target.to_string(),
        path,
        query: parse_query(q),
        version: version.to_string(),
        headers,
        body,
    }))
}

/// A response head, as a client reads it.
#[derive(Debug, Clone)]
pub struct RespHead {
    /// Status.
    pub status: u16,
    /// Headers, lower-case names.
    pub headers: Vec<(String, String)>,
}

impl RespHead {
    /// A header's value.
    pub fn header(&self, name: &str) -> Option<&str> {
        headers_get(&self.headers, name)
    }

    /// `Content-Length`, when present.
    pub fn content_length(&self) -> Option<usize> {
        self.header("content-length")
            .and_then(|v| v.trim().parse().ok())
    }
}

/// Read a response head. `Ok(None)` means the server closed first.
pub fn read_response_head<R: BufRead>(r: &mut R) -> Result<Option<RespHead>, HttpError> {
    let Some((line, headers)) = read_head(r)? else {
        return Ok(None);
    };
    let mut parts = line.split(' ');
    let proto = parts.next().ok_or(HttpError::Malformed("status line"))?;
    let status = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or(HttpError::Malformed("status line"))?;
    if !(proto == "HTTP/1.1" || proto == "HTTP/1.0") {
        return Err(HttpError::Malformed("only HTTP/1.0 and HTTP/1.1 responses"));
    }
    Ok(Some(RespHead { status, headers }))
}

/// Read a response body given its head.
pub fn read_body<R: Read>(r: &mut R, head: &RespHead, max: usize) -> Result<Vec<u8>, HttpError> {
    if head.header("transfer-encoding").is_some() {
        return Err(HttpError::Unsupported("transfer-encoding"));
    }
    let n = head.content_length().unwrap_or(0);
    if n > max {
        return Err(HttpError::TooLarge("response body"));
    }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body)
        .map_err(|_| HttpError::Malformed("response body shorter than content-length"))?;
    Ok(body)
}

/// One plain HTTP exchange with `host:port`, for clients and tests. Returns
/// the status, the headers and the body.
pub fn exchange(
    host: &str,
    port: u16,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    timeout: std::time::Duration,
) -> Result<Exchanged, HttpError> {
    let mut stream = TcpStream::connect((host, port))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let mut req = format!(
        "{method} {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (n, v) in headers {
        req.push_str(&format!("{n}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes())?;
    stream.write_all(body)?;
    let mut reader = BufReader::new(stream);
    let head = read_response_head(&mut reader)?
        .ok_or(HttpError::Malformed("server closed without answering"))?;
    let body = read_body(&mut reader, &head, MAX_BODY)?;
    Ok((head.status, head.headers, body))
}

/// Write a response. `head_only` omits the body (`HEAD`). A `101` is written
/// as the bare upgrade the caller built (its own headers, nothing added).
pub fn write_response<W: Write>(
    w: &mut W,
    resp: &Response,
    keep_alive: bool,
    head_only: bool,
) -> io::Result<()> {
    let mut out = format!("HTTP/1.1 {} {}\r\n", resp.status, reason(resp.status));
    for (n, v) in &resp.headers {
        out.push_str(n);
        out.push_str(": ");
        out.push_str(v);
        out.push_str("\r\n");
    }
    if resp.status == 101 {
        out.push_str("\r\n");
        return w.write_all(out.as_bytes()).and_then(|_| w.flush());
    }
    out.push_str(&format!("Content-Length: {}\r\n", resp.body.len()));
    out.push_str(if keep_alive {
        "Connection: keep-alive\r\n"
    } else {
        "Connection: close\r\n"
    });
    out.push_str("X-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\n\r\n");
    w.write_all(out.as_bytes())?;
    if !head_only {
        w.write_all(&resp.body)?;
    }
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn read(raw: &str) -> Result<Option<Request>, HttpError> {
        let mut c = Cursor::new(raw.as_bytes().to_vec());
        read_request(&mut c)
    }

    #[test]
    fn requests_parse_and_bodies_are_framed() {
        let r = read("GET /room?since=3&x=a%20b&y=a+b HTTP/1.1\r\nHost: q.local\r\nAuthorization: Bearer t1\r\n\r\n").unwrap().unwrap();
        assert_eq!(
            (r.method.as_str(), r.version.as_str(), r.path.as_str()),
            ("GET", "HTTP/1.1", "/room")
        );
        assert_eq!(r.query("since"), Some("3"));
        assert_eq!(r.query("x"), Some("a b"));
        assert_eq!(r.query("y"), Some("a b"), "+ is a space in a query");
        assert_eq!(r.query("nope"), None);
        assert_eq!(r.header("authorization"), Some("Bearer t1"));
        assert_eq!(
            r.header("AUTHORIZATION"),
            Some("Bearer t1"),
            "names match without case"
        );
        assert!(!r.wants_close());
        let r = read("POST /rpc HTTP/1.1\r\nContent-Length: 7\r\n\r\n{\"a\":1}")
            .unwrap()
            .unwrap();
        assert_eq!(r.json().unwrap().get("a"), Some(&Json::i(1)));
        let r = read("POST /rpc HTTP/1.0\r\nContent-Length: 2\r\n\r\n{}")
            .unwrap()
            .unwrap();
        assert!(r.wants_close(), "HTTP/1.0 closes unless asked otherwise");
        let r = read("GET / HTTP/1.0\r\nConnection: keep-alive\r\n\r\n")
            .unwrap()
            .unwrap();
        assert!(!r.wants_close());
        let r = read("GET / HTTP/1.1\r\nConnection: close\r\n\r\n")
            .unwrap()
            .unwrap();
        assert!(r.wants_close());
        let r = read("GET /apps/ HTTP/1.1\r\n\r\n").unwrap().unwrap();
        assert_eq!(r.path, "/apps", "one trailing slash is dropped");
        assert_eq!(read("").unwrap(), None, "a clean close before any byte");
        assert_eq!(
            percent_decode("/a%2Fb/%zz/%41", false),
            "/a/b/%zz/A",
            "a bad escape is left alone; a good one is decoded"
        );
        assert_eq!(
            parse_query("a=1&b=&c"),
            vec![
                ("a".to_string(), "1".to_string()),
                ("b".to_string(), "".to_string()),
                ("c".to_string(), "".to_string())
            ]
        );
    }

    #[test]
    fn what_is_refused_is_named() {
        assert!(matches!(
            read("GET /\r\n\r\n"),
            Err(HttpError::Malformed(_))
        ));
        assert!(matches!(
            read("get / HTTP/1.1\r\n\r\n"),
            Err(HttpError::Malformed("request line"))
        ));
        assert!(matches!(
            read("GET / HTTP/2.0\r\n\r\n"),
            Err(HttpError::Malformed(_))
        ));
        assert!(matches!(
            read("GET http://x/ HTTP/1.1\r\n\r\n"),
            Err(HttpError::Malformed("only origin-form targets"))
        ));
        assert!(matches!(
            read("GET / HTTP/1.1\r\nBad Header: x\r\n\r\n"),
            Err(HttpError::Malformed("header name"))
        ));
        assert!(matches!(
            read("GET / HTTP/1.1\r\nA: 1\r\n  folded\r\n\r\n"),
            Err(HttpError::Malformed("obs-fold headers"))
        ));
        assert!(matches!(
            read("GET / HTTP/1.1\r\nA 1\r\n\r\n"),
            Err(HttpError::Malformed("header without a colon"))
        ));
        assert!(
            matches!(
                read("POST / HTTP/1.1\r\nContent-Length: 4\r\n\r\n{}"),
                Err(HttpError::Malformed(_))
            ),
            "short body"
        );
        assert!(matches!(
            read("POST / HTTP/1.1\r\nContent-Length: x\r\n\r\n"),
            Err(HttpError::Malformed("content-length"))
        ));
        assert!(matches!(
            read("POST / HTTP/1.1\r\nContent-Length: 9999999\r\n\r\n"),
            Err(HttpError::TooLarge("body"))
        ));
        assert!(matches!(
            read("POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"),
            Err(HttpError::Unsupported("transfer-encoding"))
        ));
        assert!(matches!(
            read(&format!(
                "GET /{} HTTP/1.1\r\n\r\n",
                "a".repeat(MAX_HEAD + 10)
            )),
            Err(HttpError::TooLarge("request head"))
        ));
        let e = read("GET / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap_err();
        assert_eq!(
            (e.status(), e.to_string()),
            (501, "transfer-encoding is not supported".to_string())
        );
        assert_eq!(HttpError::TooLarge("body").status(), 413);
        assert_eq!(HttpError::Malformed("x").status(), 400);
        let deep = "[".repeat(65) + &"]".repeat(65);
        let r = read(&format!(
            "POST /rpc HTTP/1.1\r\nContent-Length: {}\r\n\r\n{deep}",
            deep.len()
        ))
        .unwrap()
        .unwrap();
        assert_eq!(
            r.json().unwrap_err().to_string(),
            "malformed request: body is not valid JSON: nesting deeper than 64 at byte 64"
        );
        assert_eq!(percent_decode("%41", true), "A");
        assert_eq!(
            percent_decode("%4", true),
            "%4",
            "a truncated escape is literal"
        );
    }

    #[test]
    fn responses_are_written_complete() {
        let r = Response::json(200, &Json::obj(vec![("ok", Json::Bool(true))]))
            .with_header("Retry-After", "10");
        let mut out = Vec::new();
        write_response(&mut out, &r, true, false).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.starts_with("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nRetry-After: 10\r\nContent-Length: 11\r\nConnection: keep-alive\r\n"));
        assert!(s.ends_with("\r\n\r\n{\"ok\":true}"));
        let mut out = Vec::new();
        write_response(&mut out, &Response::status(204), false, true).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s, "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\n\r\n");
        assert_eq!(reason(101), "Switching Protocols");
        assert_eq!(reason(999), "Status");
        let err: HttpError = io::Error::new(io::ErrorKind::TimedOut, "slow").into();
        assert!(err.is_idle());
    }
}
