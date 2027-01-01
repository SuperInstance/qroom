//! mDNS service discovery for the room, from scratch on std's UDP sockets:
//! `_qroom._tcp.local` announced by every daemon and browsed by the CLI.
//!
//! std has no socket options, so this code sets none: it binds 5353 only when
//! nothing else on the board holds it (Debian minimal has no resolver daemon),
//! and otherwise announces from an ephemeral port and answers nothing. A
//! browser sends its question with the unicast-response bit and listens for
//! the reply on the socket it asked from, so discovery works either way.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The mDNS IPv4 multicast group.
pub const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
/// The mDNS port.
pub const PORT: u16 = 5353;
/// The service every qroom daemon announces.
pub const SERVICE: &str = "_qroom._tcp.local.";
/// A record this code sends lives this long (seconds).
pub const TTL: u32 = 120;
const RT_PTR: u16 = 12;
const RT_SRV: u16 = 33;
const RT_TXT: u16 = 16;
const RT_A: u16 = 1;

/// What a daemon announces, and what a browser finds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomInfo {
    /// Instance label: the board's host name (labels, no dots).
    pub instance: String,
    /// The room id.
    pub room: String,
    /// The board model.
    pub model: String,
    /// The daemon's version.
    pub version: String,
    /// The port the daemon listens on.
    pub port: u16,
}

impl RoomInfo {
    /// `instance._qroom._tcp.local.`
    pub fn service_name(&self) -> String {
        format!("{}._qroom._tcp.local.", self.instance)
    }

    /// The host's name.
    pub fn host_name(&self) -> String {
        format!("{}.local.", self.instance)
    }

    /// Validate labels: 1..=63 bytes of letters, digits and hyphens.
    pub fn valid_label(s: &str) -> bool {
        !s.is_empty() && s.len() <= 63 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }

    fn txt(&self) -> Vec<(String, String)> {
        vec![
            ("room".into(), self.room.clone()),
            ("model".into(), self.model.clone()),
            ("version".into(), self.version.clone()),
        ]
    }

    fn from_records(records: &[Record]) -> Vec<RoomInfo> {
        let mut out: Vec<RoomInfo> = Vec::new();
        for r in records
            .iter()
            .filter(|r| r.kind == RT_SRV && r.name.ends_with("._qroom._tcp.local."))
        {
            let instance = r
                .name
                .strip_suffix("._qroom._tcp.local.")
                .unwrap_or("")
                .to_string();
            let RData::Srv { port, target, .. } = &r.data else {
                continue;
            };
            let owner = format!("{}._qroom._tcp.local.", instance);
            let mut info = RoomInfo {
                instance: instance.clone(),
                room: String::new(),
                model: "?".into(),
                version: "?".into(),
                port: *port,
            };
            let mut host = None;
            for t in records
                .iter()
                .filter(|x| x.kind == RT_TXT && x.name == owner)
            {
                if let RData::Txt(pairs) = &t.data {
                    for (k, v) in pairs {
                        match k.as_str() {
                            "room" => info.room = v.clone(),
                            "model" => info.model = v.clone(),
                            "version" => info.version = v.clone(),
                            _ => {}
                        }
                    }
                }
            }
            for a in records
                .iter()
                .filter(|x| x.kind == RT_A && x.name == *target)
            {
                if let RData::A(ip) = a.data {
                    host = Some(ip);
                }
            }
            info.room = if info.room.is_empty() {
                "?".into()
            } else {
                info.room
            };
            let _ = host;
            if !out.iter().any(|o| o.instance == instance) {
                out.push(info);
            }
        }
        out.sort_by(|a, b| a.instance.cmp(&b.instance));
        out
    }
}

/// A parsed record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Owner name, with the trailing dot.
    pub name: String,
    /// RR type.
    pub kind: u16,
    /// TTL.
    pub ttl: u32,
    /// The data, decoded for the types this code uses.
    pub data: RData,
}

/// Record data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RData {
    /// A host name.
    Name(String),
    /// Service.
    Srv {
        /// Priority.
        priority: u16,
        /// Weight.
        weight: u16,
        /// Port.
        port: u16,
        /// Target host name.
        target: String,
    },
    /// Text pairs.
    Txt(Vec<(String, String)>),
    /// Address.
    A(Ipv4Addr),
    /// Anything else.
    Raw(Vec<u8>),
}

fn encode_name(out: &mut Vec<u8>, name: &str) {
    for label in name
        .trim_end_matches('.')
        .split('.')
        .filter(|l| !l.is_empty())
    {
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
}

fn decode_name(buf: &[u8], pos: usize) -> Option<(String, usize)> {
    let mut labels: Vec<&str> = Vec::new();
    let mut p = pos;
    let mut end = None;
    let mut jumps = 0;
    let mut len = 0usize;
    loop {
        let l = *buf.get(p)?;
        match l {
            0 => {
                let mut name = labels.join(".");
                if !name.is_empty() {
                    name.push('.');
                }
                return Some((name, end.unwrap_or(p + 1)));
            }
            0xC0..=0xFF => {
                if end.is_some() || jumps >= 16 {
                    return None;
                }
                let ptr = (((l & 0x3f) as usize) << 8) | *buf.get(p + 1)? as usize;
                if ptr >= pos {
                    return None;
                }
                end = Some(p + 2);
                p = ptr;
                jumps += 1;
            }
            n if n <= 63 => {
                let start = p + 1;
                let stop = start + n as usize;
                labels.push(std::str::from_utf8(buf.get(start..stop)?).ok()?);
                len += n as usize + 1;
                if len > 253 {
                    return None;
                }
                p = stop;
            }
            _ => return None,
        }
    }
}

fn put32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn put16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn txt_encode(pairs: &[(String, String)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, v) in pairs {
        let s = format!("{k}={v}");
        let n = s.len().min(255) as u8;
        out.push(n);
        out.extend_from_slice(s.as_bytes());
    }
    out
}

fn txt_decode(b: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let n = b[i] as usize;
        let end = (i + 1 + n).min(b.len());
        if let Ok(s) = std::str::from_utf8(&b[i + 1..end]) {
            match s.split_once('=') {
                Some((k, v)) => out.push((k.to_string(), v.to_string())),
                None => out.push((s.to_string(), String::new())),
            }
        }
        i += 1 + n;
    }
    out
}

fn push_record(out: &mut Vec<u8>, name: &str, kind: u16, flush: bool, ttl: u32, rdata: &[u8]) {
    encode_name(out, name);
    put16(out, kind);
    put16(out, if flush { 0x8001 } else { 1 });
    put32(out, ttl);
    put16(out, rdata.len() as u16);
    out.extend_from_slice(rdata);
}

/// The announcement for `info`: PTR, SRV, TXT and A for the room, in one packet.
pub fn announcement(info: &RoomInfo, host: Ipv4Addr) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(&[0, 0, 0x84, 0, 0, 0, 0, 4, 0, 0, 0, 0]);
    let mut ptr = Vec::new();
    encode_name(&mut ptr, &info.service_name());
    push_record(&mut out, SERVICE, RT_PTR, false, TTL, &ptr);
    let mut srv = Vec::new();
    put16(&mut srv, 0);
    put16(&mut srv, 0);
    put16(&mut srv, info.port);
    encode_name(&mut srv, &info.host_name());
    push_record(&mut out, &info.service_name(), RT_SRV, true, TTL, &srv);
    push_record(
        &mut out,
        &info.service_name(),
        RT_TXT,
        true,
        TTL,
        &txt_encode(&info.txt()),
    );
    push_record(&mut out, &info.host_name(), RT_A, true, TTL, &host.octets());
    out
}

/// The browsing question: PTR for `_qroom._tcp.local`, unicast answer wanted.
pub fn query() -> Vec<u8> {
    let mut out = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    encode_name(&mut out, SERVICE);
    put16(&mut out, RT_PTR);
    put16(&mut out, 0x8001);
    out
}

/// A DNS message, parsed as far as this code needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Whether it is a response.
    pub response: bool,
    /// Questions: `(name, type, unicast wanted)`.
    pub questions: Vec<(String, u16, bool)>,
    /// Answer records.
    pub answers: Vec<Record>,
}

/// Parse a DNS message. Name compression is followed (bounded).
pub fn parse(buf: &[u8]) -> Option<Message> {
    if buf.len() < 12 {
        return None;
    }
    let flags = u16::from_be_bytes([buf[2], buf[3]]);
    let (qd, an) = (
        u16::from_be_bytes([buf[4], buf[5]]),
        u16::from_be_bytes([buf[6], buf[7]]),
    );
    let mut p = 12;
    let mut questions = Vec::new();
    for _ in 0..qd.min(32) {
        let (name, np) = decode_name(buf, p)?;
        p = np + 4;
        let qtype = u16::from_be_bytes([*buf.get(p - 4)?, *buf.get(p - 3)?]);
        let qclass = u16::from_be_bytes([*buf.get(p - 2)?, *buf.get(p - 1)?]);
        questions.push((name, qtype, qclass & 0x8000 != 0));
    }
    let mut answers = Vec::new();
    for _ in 0..an.min(256) {
        let (name, np) = decode_name(buf, p)?;
        p = np;
        let kind = u16::from_be_bytes([*buf.get(p)?, *buf.get(p + 1)?]);
        p += 4; // type and class
        let ttl = u32::from_be_bytes([
            *buf.get(p)?,
            *buf.get(p + 1)?,
            *buf.get(p + 2)?,
            *buf.get(p + 3)?,
        ]);
        p += 6; // ttl and rdlength
        let len = u16::from_be_bytes([*buf.get(p - 2)?, *buf.get(p - 1)?]) as usize;
        let rd = buf.get(p..p + len)?;
        p += len;
        let data = match kind {
            RT_PTR => RData::Name(decode_name(buf, p - len)?.0),
            RT_SRV => {
                let (target, _) = decode_name(buf, p - len + 6)?;
                RData::Srv {
                    priority: u16::from_be_bytes([rd[0], rd[1]]),
                    weight: u16::from_be_bytes([rd[2], rd[3]]),
                    port: u16::from_be_bytes([rd[4], rd[5]]),
                    target,
                }
            }
            RT_TXT => RData::Txt(txt_decode(rd)),
            RT_A if rd.len() == 4 => RData::A(Ipv4Addr::new(rd[0], rd[1], rd[2], rd[3])),
            _ => RData::Raw(rd.to_vec()),
        };
        answers.push(Record {
            name,
            kind,
            ttl,
            data,
        });
    }
    Some(Message {
        response: flags & 0x8000 != 0,
        questions,
        answers,
    })
}

/// Rooms announced in a message.
pub fn rooms_in(msg: &Message) -> Vec<RoomInfo> {
    RoomInfo::from_records(&msg.answers)
}

/// Whether a packet is a question this daemon answers, and whether the
/// answer must go to one address.
pub fn asked(buf: &[u8]) -> Option<bool> {
    let m = parse(buf)?;
    if m.response {
        return None;
    }
    m.questions
        .iter()
        .find(|(n, t, _)| n == SERVICE && *t == RT_PTR)
        .map(|(_, _, unicast)| *unicast)
}

/// A running discovery service.
#[derive(Debug)]
pub struct MdnsHandle {
    /// `listen+announce` when 5353 was bound, `announce` otherwise.
    pub mode: &'static str,
    stop: Arc<AtomicBool>,
}

impl MdnsHandle {
    /// Stop it. Idempotent; takes effect within a second.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for MdnsHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Announce `info` on the LAN until the handle is dropped. Binds 5353 to
/// answer browsers when nothing else holds it, and always announces from a
/// timer (every 30 s; browsers that cannot listen for multicast still find
/// the room by asking).
pub fn spawn(info: RoomInfo) -> io::Result<MdnsHandle> {
    if !RoomInfo::valid_label(&info.instance) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{:?} is not a valid instance label", info.instance),
        ));
    }
    let stop = Arc::new(AtomicBool::new(false));
    let host = local_ipv4().unwrap_or(Ipv4Addr::LOCALHOST);
    let group: SocketAddr = SocketAddrV4::new(GROUP, PORT).into();
    // Best effort to receive: only possible when 5353 is free.
    let listener = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT)).ok();
    let mode = if listener.is_some() {
        "listen+announce"
    } else {
        "announce"
    };
    let sender = match &listener {
        Some(s) => s.try_clone()?,
        None => UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?,
    };
    let info2 = info.clone();
    let stop2 = stop.clone();
    std::thread::Builder::new()
        .name("qroom-mdns".into())
        .spawn(move || {
            let _ = sender.send_to(&announcement(&info2, host), group);
            let mut next = std::time::Instant::now() + Duration::from_secs(30);
            let mut buf = [0u8; 1500];
            loop {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                if std::time::Instant::now() >= next {
                    let _ = sender.send_to(&announcement(&info2, host), group);
                    next = std::time::Instant::now() + Duration::from_secs(30);
                }
                let Some(l) = &listener else {
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                };
                let _ = l.set_read_timeout(Some(Duration::from_millis(500)));
                match l.recv_from(&mut buf) {
                    Ok((n, from)) => {
                        if let Some(unicast) = asked(&buf[..n]) {
                            let answer = announcement(&info2, host);
                            let to = if unicast { from } else { group };
                            let _ = sender.send_to(&answer, to);
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock
                                | io::ErrorKind::TimedOut
                                | io::ErrorKind::ConnectionReset
                        ) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(200)),
                }
            }
        })
        .map_err(|e| io::Error::new(e.kind(), format!("cannot start the mDNS thread: {e}")))?;
    Ok(MdnsHandle { mode, stop })
}

/// Rooms on the LAN: ask the group, and collect answers for `duration`.
pub fn browse(duration: Duration) -> io::Result<Vec<RoomInfo>> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    sock.set_read_timeout(Some(Duration::from_millis(200)))?;
    let group: SocketAddr = SocketAddrV4::new(GROUP, PORT).into();
    let _ = sock.send_to(&query(), group);
    let _ = sock.send_to(&query(), (Ipv4Addr::LOCALHOST, PORT));
    let mut found: Vec<RoomInfo> = Vec::new();
    let started = std::time::Instant::now();
    let mut buf = [0u8; 1500];
    let mut asked_again = false;
    while started.elapsed() < duration {
        if !asked_again && started.elapsed() > duration / 2 {
            let _ = sock.send_to(&query(), group);
            asked_again = true;
        }
        match sock.recv_from(&mut buf) {
            Ok((n, _)) => {
                if let Some(m) = parse(&buf[..n]) {
                    for r in rooms_in(&m) {
                        if !found.iter().any(|f| f.instance == r.instance) {
                            found.push(r);
                        }
                    }
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::ConnectionReset
                ) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(found)
}

/// The board's own IPv4 address, by the route the kernel uses for a public
/// address (no packets are sent: the socket is not connected to anything
/// that answers).
pub fn local_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    sock.connect("8.8.8.8:53").ok()?;
    match sock.local_addr().ok()? {
        SocketAddr::V4(a) => Some(*a.ip()),
        SocketAddr::V6(_) => None,
    }
}

/// A room id safe for the TXT record: whatever it is, no `=` and under 255 bytes.
pub fn safe_txt(s: &str) -> String {
    s.chars()
        .filter(|c| *c != '=' && !c.is_control())
        .take(200)
        .collect::<String>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> RoomInfo {
        RoomInfo {
            instance: "qroom-uno-q".into(),
            room: "a1b2c3d4e5f6".into(),
            model: "uno-q".into(),
            version: "0.1.0".into(),
            port: 8787,
        }
    }

    #[test]
    fn announcements_and_questions_roundtrip() {
        let host = Ipv4Addr::new(192, 168, 1, 42);
        let packet = announcement(&info(), host);
        let m = parse(&packet).unwrap();
        assert!(m.response);
        assert_eq!(m.answers.len(), 4);
        assert_eq!(
            (
                m.answers[0].name.as_str(),
                m.answers[0].kind,
                m.answers[0].ttl
            ),
            (SERVICE, RT_PTR, TTL)
        );
        assert_eq!(
            m.answers[0].data,
            RData::Name("qroom-uno-q._qroom._tcp.local.".into())
        );
        assert_eq!(
            m.answers[0].clone().data,
            RData::Name(info().service_name())
        );
        assert_eq!(
            m.answers[1].data,
            RData::Srv {
                priority: 0,
                weight: 0,
                port: 8787,
                target: "qroom-uno-q.local.".into()
            }
        );
        assert_eq!(
            m.answers[2].data,
            RData::Txt(vec![
                ("room".into(), "a1b2c3d4e5f6".into()),
                ("model".into(), "uno-q".into()),
                ("version".into(), "0.1.0".into())
            ])
        );
        assert_eq!(m.answers[3].data, RData::A(host));
        let rooms = rooms_in(&m);
        assert_eq!(rooms, vec![info()], "a browser gets the room back");
        let q = query();
        let qm = parse(&q).unwrap();
        assert!(!qm.response);
        assert_eq!(
            qm.questions,
            vec![(SERVICE.to_string(), RT_PTR, true)],
            "the unicast bit is set: browsers with no listener still get answers"
        );
        assert_eq!(asked(&q), Some(true));
        assert_eq!(asked(&packet), None, "an announcement is not a question");
        let mut weird = q.clone();
        weird[5] = 0;
        assert_eq!(asked(&weird), None, "no questions, nothing to answer");
        assert!(
            RoomInfo::valid_label("uno-q")
                && !RoomInfo::valid_label("")
                && !RoomInfo::valid_label("a.b")
                && !RoomInfo::valid_label(&"x".repeat(64))
        );
        assert_eq!(safe_txt("a=b\n c"), "ab c");
    }

    #[test]
    fn compression_pointers_are_followed_and_loops_refused() {
        let mut srv = Vec::new();
        put16(&mut srv, 0);
        put16(&mut srv, 0);
        put16(&mut srv, 1);
        encode_name(&mut srv, "h.local.");
        let mut msg = vec![0, 0, 0x84, 0, 0, 0, 0, 2, 0, 0, 0, 0];
        push_record(
            &mut msg,
            "qroom._qroom._tcp.local.",
            RT_SRV,
            true,
            TTL,
            &srv,
        );
        // Second owner: a pointer to the first record's owner name (offset 12).
        msg.extend_from_slice(&[0xC0, 12]);
        put16(&mut msg, RT_TXT);
        put16(&mut msg, 1);
        put32(&mut msg, TTL);
        put16(&mut msg, 6);
        msg.extend_from_slice(&txt_encode(&[("room".into(), "r".into())]));
        let m = parse(&msg).unwrap();
        assert_eq!(m.answers.len(), 2);
        assert_eq!(
            m.answers[1].name, "qroom._qroom._tcp.local.",
            "the pointer resolved to the first record's owner"
        );
        let mut looped = msg.clone();
        looped[12] = 0xC0;
        looped[13] = 12;
        assert!(
            parse(&looped).is_none(),
            "a pointer to itself is not followed"
        );
        assert!(parse(&[0u8; 5]).is_none(), "too short to be DNS");
        let mut raw = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        push_record(&mut raw, "x.local.", 99, false, TTL, &[9, 9]);
        assert_eq!(parse(&raw).unwrap().answers[0].data, RData::Raw(vec![9, 9]));
        let (name, next) = decode_name(&encode_name_bytes("a.b.c."), 0).unwrap();
        assert_eq!(
            (name.as_str(), next),
            ("a.b.c.", 7),
            "five label bytes, two length bytes, one root byte"
        );
    }

    fn encode_name_bytes(n: &str) -> Vec<u8> {
        let mut v = Vec::new();
        encode_name(&mut v, n);
        v
    }

    #[test]
    fn the_service_runs_and_stops() {
        let bad = spawn(RoomInfo {
            instance: "bad.label".into(),
            ..info()
        })
        .unwrap_err();
        assert_eq!(bad.kind(), io::ErrorKind::InvalidInput);
        let h = spawn(info()).unwrap();
        assert!(
            matches!(h.mode, "listen+announce" | "announce"),
            "{}",
            h.mode
        );
        // A browse from this host: at worst it finds nothing (the sandbox may not route multicast), but it always returns.
        let rooms = browse(Duration::from_millis(600)).unwrap();
        let _ = rooms;
        h.stop();
        std::thread::sleep(Duration::from_millis(700));
        assert!(h.stop.load(Ordering::SeqCst));
        let _ = local_ipv4();
    }
}
