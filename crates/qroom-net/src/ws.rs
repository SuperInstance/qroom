//! WebSocket (RFC 6455) from scratch: the handshake, the frame codec, a
//! server-side reader and a client. Rules this file enforces rather than
//! trusts: client frames must be masked (and server frames never are),
//! control frames are small and whole, a message is bounded, and a text
//! frame is UTF-8. Everything wrong is answered with the close code that
//! says what was wrong.

use std::io::{self, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};

use crate::http::{read_body, read_response_head, Request, Response};
use qroom_core::codec::{b64_encode, random_bytes, sha1, B64};

/// The RFC 6455 GUID.
pub const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// The sub-protocol every qroom endpoint speaks.
pub const PROTOCOL: &str = "qroom-v1";
/// Most bytes of one message, assembled.
pub const MAX_MESSAGE: usize = 64 * 1024;

/// Close codes this code sends.
pub mod close {
    /// Normal end.
    pub const NORMAL: u16 = 1000;
    /// Protocol error (bad opcode, unmasked client frame, fragmented control frame).
    pub const PROTOCOL: u16 = 1002;
    /// Text that is not UTF-8.
    pub const BAD_TEXT: u16 = 1007;
    /// Message over the limit.
    pub const TOO_BIG: u16 = 1009;
    /// Going away; heard from peers, never sent here.
    pub const GOING_AWAY: u16 = 1001;
}

/// The `Sec-WebSocket-Accept` for a `Sec-WebSocket-Key`.
pub fn accept_key(key: &str) -> String {
    b64_encode(&sha1(format!("{key}{GUID}").as_bytes()), B64::Std, true)
}

/// What an upgrade request asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upgrade {
    /// The client's key.
    pub key: String,
    /// The sub-protocol, if it offered an acceptable one.
    pub protocol: Option<String>,
}

/// Whether the request is a WebSocket upgrade, and what it wants. `Err` is the
/// response to send instead.
pub fn upgrade(req: &Request) -> Result<Upgrade, Response> {
    let up = req.header("upgrade").unwrap_or("").to_ascii_lowercase();
    let conn = req.header("connection").unwrap_or("").to_ascii_lowercase();
    if up != "websocket" || !conn.split(',').any(|t| t.trim() == "upgrade") {
        return Err(Response::json(
            426,
            &Json::obj(vec![
                ("code", Json::s("upgrade_required")),
                (
                    "message",
                    Json::s("this endpoint speaks WebSocket (RFC 6455)"),
                ),
            ]),
        ));
    }
    let key = req
        .header("sec-websocket-key")
        .filter(|k| !k.is_empty())
        .ok_or_else(|| {
            Response::json(
                400,
                &Json::obj(vec![
                    ("code", Json::s("bad_handshake")),
                    ("message", Json::s("Sec-WebSocket-Key is missing")),
                ]),
            )
        })?;
    let version = req.header("sec-websocket-version").unwrap_or("");
    if version.trim() != "13" {
        return Err(Response::json(
            400,
            &Json::obj(vec![
                ("code", Json::s("bad_handshake")),
                ("message", Json::s("Sec-WebSocket-Version must be 13")),
            ]),
        )
        .with_header("Sec-WebSocket-Version", "13"));
    }
    let protocol = req
        .header("sec-websocket-protocol")
        .and_then(|p| p.split(',').map(|t| t.trim()).find(|t| *t == PROTOCOL))
        .map(str::to_string);
    Ok(Upgrade {
        key: key.to_string(),
        protocol,
    })
}

use qroom_core::json::Json;

/// The `101` that completes a handshake.
pub fn handshake(up: &Upgrade) -> Response {
    let mut r = Response::status(101)
        .with_header("Upgrade", "websocket")
        .with_header("Connection", "Upgrade")
        .with_header("Sec-WebSocket-Accept", &accept_key(&up.key));
    if let Some(p) = &up.protocol {
        r = r.with_header("Sec-WebSocket-Protocol", p);
    }
    r
}

/// Continuation.
pub const OP_CONT: u8 = 0x0;
/// Text.
pub const OP_TEXT: u8 = 0x1;
/// Binary.
pub const OP_BINARY: u8 = 0x2;
/// Close.
pub const OP_CLOSE: u8 = 0x8;
/// Ping.
pub const OP_PING: u8 = 0x9;
/// Pong.
pub const OP_PONG: u8 = 0xA;

/// One frame as it came off the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFrame {
    /// Final frame of a message.
    pub fin: bool,
    /// Opcode.
    pub opcode: u8,
    /// Payload, unmasked.
    pub payload: Vec<u8>,
}

fn ctrl_fail() -> io::Result<Result<RawFrame, u16>> {
    Ok(Err(close::PROTOCOL))
}

/// How many bytes the frame starting at `buf[0]` takes, if the whole header
/// is there. `None` when more bytes are needed (or the head is nonsense, in
/// which case [`read_raw`] will say so).
pub fn frame_len(buf: &[u8]) -> Option<usize> {
    let b1 = *buf.get(1)?;
    let masked = b1 & 0x80 != 0;
    let n = match b1 & 0x7f {
        n @ 0..=125 => n as usize,
        126 => {
            let e = buf.get(2..4)?;
            u16::from_be_bytes([e[0], e[1]]) as usize
        }
        _ => {
            let e = buf.get(2..10)?;
            u64::from_be_bytes(e.try_into().ok()?) as usize
        }
    };
    let head = match b1 & 0x7f {
        0..=125 => 2,
        126 => 4,
        _ => 10,
    };
    Some(head + if masked { 4 } else { 0 } + n)
}

/// Read one frame. Client frames must be masked and server frames must not
/// be — whichever way the peer is, the wrong masking is a protocol error.
pub fn read_raw<R: Read>(
    r: &mut R,
    require_masked: bool,
    max: usize,
) -> io::Result<Result<RawFrame, u16>> {
    let mut h = [0u8; 2];
    r.read_exact(&mut h)?;
    let (b0, b1) = (h[0], h[1]);
    if b0 & 0x70 != 0 {
        return ctrl_fail();
    }
    let fin = b0 & 0x80 != 0;
    let opcode = b0 & 0x0f;
    let masked = b1 & 0x80 != 0;
    if masked != require_masked {
        return ctrl_fail();
    }
    let mut len = (b1 & 0x7f) as u64;
    if opcode >= OP_CLOSE && (len > 125 || !fin) {
        return ctrl_fail();
    }
    if opcode != OP_CONT
        && opcode != OP_TEXT
        && opcode != OP_BINARY
        && opcode != OP_CLOSE
        && opcode != OP_PING
        && opcode != OP_PONG
    {
        return ctrl_fail();
    }
    match len {
        126 => {
            let mut e = [0u8; 2];
            r.read_exact(&mut e)?;
            len = u16::from_be_bytes(e) as u64;
        }
        127 => {
            let mut e = [0u8; 8];
            r.read_exact(&mut e)?;
            len = u64::from_be_bytes(e);
            if len & 0x8000_0000_0000_0000 != 0 {
                return ctrl_fail();
            }
        }
        _ => {}
    }
    if len > max as u64 {
        return Ok(Err(close::TOO_BIG));
    }
    let mut key = [0u8; 4];
    if masked {
        r.read_exact(&mut key)?;
    }
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload)?;
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= key[i % 4];
        }
    }
    Ok(Ok(RawFrame {
        fin,
        opcode,
        payload,
    }))
}

/// Write one frame.
pub fn write_frame<W: Write>(w: &mut W, opcode: u8, payload: &[u8], mask: bool) -> io::Result<()> {
    let mut head = Vec::with_capacity(14);
    head.push(0x80 | opcode);
    let flag = if mask { 0x80 } else { 0 };
    match payload.len() {
        n if n < 126 => head.push(flag | n as u8),
        n if n <= u16::MAX as usize => {
            head.push(flag | 126);
            head.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            head.push(flag | 127);
            head.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    let key: [u8; 4] = if mask {
        {
            random_bytes(4)
                .map(|v| v.try_into().unwrap())
                .unwrap_or([0; 4])
        }
    } else {
        [0; 4]
    };
    if mask {
        head.extend_from_slice(&key);
        w.write_all(&head)?;
        w.write_all(
            &payload
                .iter()
                .enumerate()
                .map(|(i, b)| b ^ key[i % 4])
                .collect::<Vec<_>>(),
        )?;
    } else {
        w.write_all(&head)?;
        w.write_all(payload)?;
    }
    w.flush()
}

/// Write a close frame.
pub fn write_close<W: Write>(w: &mut W, code: u16, reason: &str, mask: bool) -> io::Result<()> {
    let mut p = code.to_be_bytes().to_vec();
    p.extend_from_slice(reason.as_bytes());
    write_frame(w, OP_CLOSE, &p, mask)
}

/// A whole message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// Text.
    Text(String),
    /// Binary.
    Binary(Vec<u8>),
    /// Close, with the peer's code and reason if it sent one.
    Close(Option<(u16, String)>),
}

/// The server's close code, in [`Read::read_message`].
pub type CloseCode = u16;

/// Assembles frames into messages, enforces the limits, and hands control
/// frames to a callback so the caller can answer pings.
pub struct Reader {
    partial: Option<(u8, Vec<u8>)>,
}

impl Default for Reader {
    fn default() -> Self {
        Reader::new()
    }
}

impl Reader {
    /// A fresh reader.
    pub fn new() -> Reader {
        Reader { partial: None }
    }

    /// Read the next message. Pings and pongs are passed to `on_control`
    /// and skipped. `Err(Ok(code))` means the peer broke the rules: send
    /// that close code and drop the connection.
    pub fn read<R: Read, F: FnMut(u8, &[u8])>(
        &mut self,
        r: &mut R,
        require_masked: bool,
        on_control: F,
    ) -> io::Result<Result<Message, CloseCode>> {
        self.read_with(r, require_masked, MAX_MESSAGE, on_control)
    }

    /// Like [`read`](Self::read), with an explicit message limit.
    pub fn read_with<R: Read, F: FnMut(u8, &[u8])>(
        &mut self,
        r: &mut R,
        require_masked: bool,
        max: usize,
        mut on_control: F,
    ) -> io::Result<Result<Message, CloseCode>> {
        loop {
            let f = match read_raw(r, require_masked, max)? {
                Ok(f) => f,
                Err(code) => return Ok(Err(code)),
            };
            match f.opcode {
                OP_PING | OP_PONG => {
                    on_control(f.opcode, &f.payload);
                    continue;
                }
                OP_CLOSE => {
                    let info = if f.payload.is_empty() {
                        None
                    } else if f.payload.len() == 1 {
                        return Ok(Err(close::PROTOCOL));
                    } else {
                        let code = u16::from_be_bytes([f.payload[0], f.payload[1]]);
                        let reason = match std::str::from_utf8(&f.payload[2..]) {
                            Ok(s) => s.to_string(),
                            Err(_) => return Ok(Err(close::BAD_TEXT)),
                        };
                        Some((code, reason))
                    };
                    return Ok(Ok(Message::Close(info)));
                }
                OP_CONT => {
                    let Some((op, buf)) = self.partial.as_mut() else {
                        return Ok(Err(close::PROTOCOL));
                    };
                    if buf.len() + f.payload.len() > max {
                        return Ok(Err(close::TOO_BIG));
                    }
                    buf.extend_from_slice(&f.payload);
                    if f.fin {
                        let (op, buf) = self.partial.take().unwrap_or((OP_TEXT, Vec::new()));
                        return Ok(self.finish(op, buf));
                    }
                    let _ = op;
                }
                OP_TEXT | OP_BINARY => {
                    if self.partial.is_some() {
                        return Ok(Err(close::PROTOCOL));
                    }
                    if f.fin {
                        return Ok(self.finish(f.opcode, f.payload));
                    }
                    self.partial = Some((f.opcode, f.payload));
                }
                _ => return Ok(Err(close::PROTOCOL)),
            }
        }
    }

    fn finish(&mut self, opcode: u8, payload: Vec<u8>) -> Result<Message, CloseCode> {
        if opcode == OP_TEXT {
            match String::from_utf8(payload) {
                Ok(s) => Ok(Message::Text(s)),
                Err(_) => Err(close::BAD_TEXT),
            }
        } else {
            Ok(Message::Binary(payload))
        }
    }
}

/// A WebSocket client: speaks the handshake, masks its frames, answers pings.
pub struct WsClient {
    writer: TcpStream,
    reader: BufReader<TcpStream>,
    reader_state: Reader,
}

impl std::fmt::Debug for WsClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsClient")
            .field("peer", &self.writer.peer_addr().ok())
            .finish()
    }
}

impl WsClient {
    /// Connect to `addr` with request target `target` (path and query) and
    /// extra headers (for example `Authorization: Bearer ...`).
    pub fn connect<A: ToSocketAddrs>(
        addr: A,
        target: &str,
        headers: &[(&str, &str)],
    ) -> io::Result<WsClient> {
        let mut stream = TcpStream::connect(addr)?;
        stream.set_read_timeout(Some(std::time::Duration::from_secs(30)))?;
        stream.set_write_timeout(Some(std::time::Duration::from_secs(30)))?;
        let key = b64_encode(&random_bytes(16)?, B64::Std, true);
        let mut req = format!("GET {target} HTTP/1.1\r\nHost: qroom\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: {PROTOCOL}\r\n");
        for (n, v) in headers {
            req.push_str(&format!("{n}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes())?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m);
        let head = read_response_head(&mut reader)
            .map_err(|e| bad(&e.to_string()))?
            .ok_or_else(|| bad("no handshake response"))?;
        if head.status != 101 {
            let body = read_body(&mut reader, &head, MAX_MESSAGE).unwrap_or_default();
            return Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                format!(
                    "websocket handshake refused: {} {}",
                    head.status,
                    String::from_utf8_lossy(&body)
                ),
            ));
        }
        let accept = head
            .header("sec-websocket-accept")
            .ok_or_else(|| bad("no Sec-WebSocket-Accept"))?;
        if accept != accept_key(&key) {
            return Err(bad("wrong Sec-WebSocket-Accept"));
        }
        Ok(WsClient {
            writer: stream,
            reader,
            reader_state: Reader::new(),
        })
    }

    /// The server's address.
    pub fn peer(&self) -> io::Result<SocketAddr> {
        self.writer.peer_addr()
    }

    /// Send text.
    pub fn send_text(&mut self, text: &str) -> io::Result<()> {
        write_frame(&mut self.writer, OP_TEXT, text.as_bytes(), true)
    }

    /// Send bytes.
    pub fn send_binary(&mut self, data: &[u8]) -> io::Result<()> {
        write_frame(&mut self.writer, OP_BINARY, data, true)
    }

    /// Send a close and drop the socket.
    pub fn close(mut self) -> io::Result<()> {
        write_close(&mut self.writer, close::NORMAL, "bye", true)
    }

    /// Receive the next message, answering pings along the way.
    pub fn recv(&mut self) -> io::Result<Message> {
        let mut writer = self.writer.try_clone()?;
        let r = self
            .reader_state
            .read(&mut self.reader, false, move |op, p| {
                if op == OP_PING {
                    let _ = write_frame(&mut writer, OP_PONG, p, true);
                }
            })?;
        r.map_err(|code| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("server broke the protocol: close {code}"),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{read_request, write_response};
    use std::io::Cursor;
    use std::net::TcpListener;

    fn frame(op: u8, payload: &[u8], fin: bool, mask: bool) -> Vec<u8> {
        let mut out = vec![if fin { 0x80 | op } else { op }];
        let flag = if mask { 0x80 } else { 0 };
        match payload.len() {
            n if n < 126 => out.push(flag | n as u8),
            n if n <= 0xffff => {
                out.push(flag | 126);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                out.push(flag | 127);
                out.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        let key = [1u8, 2, 3, 4];
        if mask {
            out.extend_from_slice(&key);
            out.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
        } else {
            out.extend_from_slice(payload);
        }
        out
    }

    fn server_reads(bytes: &[u8]) -> io::Result<Result<Message, u16>> {
        let mut c = Cursor::new(bytes.to_vec());
        Reader::new().read(&mut c, true, |_, _| {})
    }

    #[test]
    fn the_handshake_is_rfc6455() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        assert_eq!(
            accept_key("x3JJHMbDL1EzLkh9GBhXDw=="),
            "HSmrc0sMlYUkAGmm5OPpG2HaGWk="
        );
        let req = Request {
            method: "GET".into(),
            target: "/room/ws".into(),
            path: "/room/ws".into(),
            query: vec![],
            version: "HTTP/1.1".into(),
            headers: vec![
                ("upgrade".into(), "WebSocket".into()),
                ("connection".into(), "keep-alive, Upgrade".into()),
                (
                    "sec-websocket-key".into(),
                    "dGhlIHNhbXBsZSBub25jZQ==".into(),
                ),
                ("sec-websocket-version".into(), "13".into()),
                ("sec-websocket-protocol".into(), "chat, qroom-v1".into()),
            ],
            body: vec![],
        };
        let up = upgrade(&req).unwrap();
        assert_eq!(up.protocol.as_deref(), Some(PROTOCOL));
        let h = handshake(&up);
        assert_eq!(h.status, 101);
        let heads: Vec<(&str, &str)> = h
            .headers
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        assert!(heads.contains(&("Sec-WebSocket-Accept", "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")));
        assert!(heads.contains(&("Sec-WebSocket-Protocol", PROTOCOL)));
        let mut bad = req.clone();
        bad.headers[0].1 = "h2c".into();
        assert_eq!(upgrade(&bad).unwrap_err().status, 426);
        let mut bad = req.clone();
        bad.headers[2].1 = String::new();
        assert_eq!(upgrade(&bad).unwrap_err().status, 400);
        let mut bad = req.clone();
        bad.headers[3].1 = "8".into();
        let e = upgrade(&bad).unwrap_err();
        assert_eq!(
            (e.status, e.headers[1].0.as_str(), e.headers[1].1.as_str()),
            (400, "Sec-WebSocket-Version", "13")
        );
    }

    #[test]
    fn frames_roundtrip_through_the_writer_and_reader() {
        let mut out = Vec::new();
        write_frame(&mut out, OP_TEXT, b"hello", false).unwrap();
        assert_eq!(
            out,
            vec![0x81, 5, b'h', b'e', b'l', b'l', b'o'],
            "server frames are not masked"
        );
        let mut c = Cursor::new(out);
        let f = read_raw(&mut c, false, 1024).unwrap().unwrap();
        assert_eq!(
            (f.fin, f.opcode, f.payload),
            (true, OP_TEXT, b"hello".to_vec())
        );
        let mut out = Vec::new();
        write_frame(&mut out, OP_BINARY, &vec![7u8; 300], true).unwrap();
        assert_eq!(out[0], 0x82);
        assert_eq!(
            (out[1], u16::from_be_bytes([out[2], out[3]])),
            (0x80 | 126, 300)
        );
        let mut c = Cursor::new(out.clone());
        let f = read_raw(&mut c, true, 1024).unwrap().unwrap();
        assert_eq!(f.payload, vec![7u8; 300]);
        // Masked and unmasked are read with the same function: only the requirement flips.
        let mut c = Cursor::new(out);
        assert_eq!(
            read_raw(&mut c, false, 1024).unwrap(),
            Err(close::PROTOCOL),
            "a masked frame where none may be"
        );
        let mut out = Vec::new();
        write_frame(&mut out, OP_BINARY, &vec![7u8; 70_000], false).unwrap();
        let mut c = Cursor::new(out);
        assert_eq!(read_raw(&mut c, false, 1024).unwrap(), Err(close::TOO_BIG));
        let mut out = Vec::new();
        write_close(&mut out, close::NORMAL, "done", false).unwrap();
        let mut c = Cursor::new(out);
        let f = read_raw(&mut c, false, 1024).unwrap().unwrap();
        assert_eq!(
            (f.opcode, &f.payload[..2]),
            (OP_CLOSE, close::NORMAL.to_be_bytes().as_slice())
        );
    }

    #[test]
    fn messages_assemble_and_rules_hold() {
        // A fragmented text message, interleaved with a ping.
        let mut bytes = Vec::new();
        bytes.extend(frame(OP_TEXT, b"hel", false, true));
        bytes.extend(frame(OP_PING, b"p", true, true));
        bytes.extend(frame(OP_CONT, b"lo", true, true));
        let mut c = Cursor::new(bytes);
        let mut seen = Vec::new();
        let m = Reader::new()
            .read(&mut c, true, |_, p| seen.push(p.to_vec()))
            .unwrap()
            .unwrap();
        assert_eq!(m, Message::Text("hello".into()));
        assert_eq!(seen, vec![b"p".to_vec()]);
        assert_eq!(
            server_reads(&frame(OP_BINARY, b"\x00\x01", true, true))
                .unwrap()
                .unwrap(),
            Message::Binary(vec![0, 1])
        );
        assert_eq!(
            server_reads(&frame(OP_CLOSE, b"", true, true))
                .unwrap()
                .unwrap(),
            Message::Close(None)
        );
        let mut close = close::GOING_AWAY.to_be_bytes().to_vec();
        close.extend_from_slice(b"gone");
        assert_eq!(
            server_reads(&frame(OP_CLOSE, &close, true, true))
                .unwrap()
                .unwrap(),
            Message::Close(Some((close::GOING_AWAY, "gone".into())))
        );
        assert_eq!(
            server_reads(&frame(OP_TEXT, b"\xff", true, true)).unwrap(),
            Err(close::BAD_TEXT),
            "text is utf-8 or nothing"
        );
        assert_eq!(
            server_reads(&frame(OP_TEXT, b"x", true, false)).unwrap(),
            Err(close::PROTOCOL),
            "a client frame must be masked"
        );
        assert_eq!(
            server_reads(&frame(OP_CONT, b"x", true, true)).unwrap(),
            Err(close::PROTOCOL),
            "a continuation with nothing to continue"
        );
        assert_eq!(
            server_reads(&frame(OP_PING, &[7u8; 126], true, true)).unwrap(),
            Err(close::PROTOCOL),
            "control frames are at most 125 bytes"
        );
        let mut rsv = frame(OP_TEXT, b"x", true, true);
        rsv[0] |= 0x40;
        assert_eq!(
            server_reads(&rsv).unwrap(),
            Err(close::PROTOCOL),
            "no extensions"
        );
        let mut newctl = frame(OP_PING, b"", true, true);
        newctl[0] = 0x89 & !0x80;
        assert_eq!(
            server_reads(&newctl).unwrap(),
            Err(close::PROTOCOL),
            "control frames are never fragmented"
        );
        let mut unknown = frame(OP_TEXT, b"x", true, true);
        unknown[0] = 0x83;
        assert_eq!(
            server_reads(&unknown).unwrap(),
            Err(close::PROTOCOL),
            "reserved opcodes are refused"
        );
        let mut bytes = Vec::new();
        bytes.extend(frame(OP_TEXT, &[b'a'; 100], false, true));
        bytes.extend(frame(OP_CONT, &[b'b'; 100], true, true));
        let mut c = Cursor::new(bytes);
        assert_eq!(
            Reader::new()
                .read_with(&mut c, true, 150, |_, _| {})
                .unwrap(),
            Err(close::TOO_BIG),
            "the limit is on the message, not the frame"
        );
        let mut bytes = Vec::new();
        bytes.extend(frame(OP_TEXT, b"a", false, true));
        bytes.extend(frame(OP_TEXT, b"b", true, true));
        assert_eq!(
            server_reads(&bytes).unwrap(),
            Err(close::PROTOCOL),
            "a new message inside a fragmented one"
        );
    }

    #[test]
    fn a_client_talks_to_a_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let req = read_request(&mut reader).unwrap().unwrap();
            assert_eq!(req.header("authorization"), Some("Bearer t0k"));
            assert_eq!(req.header("sec-websocket-protocol"), Some(PROTOCOL));
            let mut w = stream;
            write_response(&mut w, &handshake(&upgrade(&req).unwrap()), true, false).unwrap();
            let mut r = Reader::new();
            let on_control = |op: u8, p: &[u8]| {
                if op == OP_PING {
                    let _ = write_frame(&mut w, OP_PONG, p, false);
                }
            };
            match r.read(&mut reader, true, on_control).unwrap().unwrap() {
                Message::Text(t) => {
                    write_frame(&mut w, OP_TEXT, format!("echo:{t}").as_bytes(), false).unwrap();
                    write_frame(&mut w, OP_PING, b"hb", false).unwrap();
                    write_close(&mut w, close::NORMAL, "bye", false).unwrap();
                }
                _ => panic!("expected text"),
            }
            let m = r.read(&mut reader, true, |_, _| {}).unwrap().unwrap();
            assert_eq!(
                m,
                Message::Close(Some((close::NORMAL, "bye".into()))),
                "the client answered the close"
            );
        });
        let mut c = WsClient::connect(
            addr,
            "/room/ws?token=t0k",
            &[("Authorization", "Bearer t0k")],
        )
        .unwrap();
        c.send_text("hi there").unwrap();
        assert_eq!(c.recv().unwrap(), Message::Text("echo:hi there".into()));
        assert_eq!(
            c.recv().unwrap(),
            Message::Close(Some((close::NORMAL, "bye".into()))),
            "the ping was answered with a pong and skipped"
        );
        c.close().unwrap();
        server.join().unwrap();
        let refused = TcpListener::bind("127.0.0.1:0").unwrap();
        let ra = refused.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (s, _) = refused.accept().unwrap();
            let mut w = s;
            write_response(
                &mut w,
                &Response::json(401, &Json::obj(vec![("code", Json::s("unauthenticated"))])),
                false,
                false,
            )
            .unwrap();
        });
        let e = WsClient::connect(ra, "/room/ws", &[]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::ConnectionRefused);
        t.join().unwrap();
    }
}
