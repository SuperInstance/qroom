//! The event log: append-only, hash-chained, and the only source of truth.
//!
//! Every line is `<json body> <hex sha-256>\n`. The hash of line *n* covers
//! the hash of line *n-1*, a domain tag, and the body bytes, so a changed,
//! removed or reordered line breaks every later line. The body must be the
//! canonical serialization of its own fields (lines written here always
//! are; a hand-written line that hashes right but does not round-trip is
//! refused like any other break). On open, the log is replayed and verified;
//! a torn tail (power loss mid-write) or a tampered line stops replay at the
//! break: the repair is reported and nothing after the break is kept or
//! trusted — the kernel never reasons past a break in the chain.
//!
//! Room state is a pure fold of these events ([`crate`] keeps no other
//! truth), so two kernels fed the same log reach the same state.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::codec::{hex_decode, hex_encode, sha256_parts};
use crate::json::{Json, JsonError};
use crate::time::Stamp;

/// Domain tag inside every hash, so a log hash is a log hash.
const TAG: &[u8] = b"qroom-event-v1";

/// One thing that happened in the room.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// 1-based position in the log.
    pub seq: u64,
    /// Monotonic milliseconds since the kernel started.
    pub mono_ms: u64,
    /// Wall time, ISO-8601.
    pub t: String,
    /// Kind, e.g. `session.pair` or `deploy.rollback`.
    pub kind: String,
    /// Who did it: a session label or `system`.
    pub actor: String,
    /// Kind-specific payload.
    pub data: Json,
}

impl Event {
    /// The hashed part of the line.
    pub fn body(&self) -> String {
        Json::obj(vec![
            ("seq", Json::i(self.seq as i64)),
            ("ms", Json::i(self.mono_ms as i64)),
            ("t", Json::s(self.t.clone())),
            ("kind", Json::s(self.kind.clone())),
            ("actor", Json::s(self.actor.clone())),
            ("data", self.data.clone()),
        ])
        .to_string()
    }

    /// The event as the page and MCP clients see it.
    pub fn to_json(&self) -> Json {
        Json::parse(&self.body()).unwrap_or(Json::Null)
    }

    /// The event as the wire shows it: the body fields plus the chain hash
    /// of its line, so a client can walk the chain without reading the file.
    pub fn to_wire(&self, hash: &[u8; 32]) -> Json {
        let mut j = self.to_json();
        j.set_in_place("hash", Json::s(crate::codec::hex_encode(hash)));
        j
    }

    /// Read an event from its body bytes. `seq` comes from the *body*, never
    /// from position — a re-hashed line cannot rewrite its own place in the
    /// chain silently ([`decode_line`] checks it against the position).
    fn from_body(body: &[u8]) -> Result<Event, String> {
        let v: Json =
            Json::parse(std::str::from_utf8(body).map_err(|_| "body is not utf-8".to_string())?)
                .map_err(|e: JsonError| e.to_string())?;
        Ok(Event {
            seq: v.uint("seq").ok_or("seq")? as u64,
            mono_ms: v.uint("ms").ok_or("ms")? as u64,
            t: v.str("t").ok_or("t")?.to_string(),
            kind: v.str("kind").ok_or("kind")?.to_string(),
            actor: v.str("actor").ok_or("actor")?.to_string(),
            data: v.get("data").cloned().ok_or("data")?,
        })
    }
}

/// Hash of a line, given the previous line's hash and this line's body.
pub fn hash_line(prev: &[u8; 32], body: &[u8]) -> [u8; 32] {
    sha256_parts(&[prev, TAG, body])
}

/// A repair made while opening a log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovered {
    /// Lines that verified.
    pub kept: usize,
    /// Lines that did not (including a partial trailing line).
    pub dropped: usize,
    /// Why replay stopped.
    pub reason: String,
}

/// An open, verified, append-only log.
#[derive(Debug)]
pub struct EventLog {
    path: PathBuf,
    file: File,
    events: Vec<(Event, [u8; 32])>,
    sync_each: bool,
    /// Set when opening had to cut a bad tail off.
    pub recovered: Option<Recovered>,
}

impl EventLog {
    /// Open (creating if needed), replay and verify, and repair the tail if
    /// it is torn or tampered.
    pub fn open(path: &Path, sync_each: bool) -> io::Result<EventLog> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut bytes = Vec::new();
        if let Ok(mut f) = File::open(path) {
            f.read_to_end(&mut bytes)?;
        }
        let mut events: Vec<(Event, [u8; 32])> = Vec::new();
        let mut head = [0u8; 32];
        let mut pos = 0usize;
        let mut reason: Option<String> = None;
        while let Some(nl) = bytes[pos..].iter().position(|&b| b == b'\n') {
            match decode_line(&bytes[pos..pos + nl], &head, events.len() as u64 + 1) {
                Ok((ev, h)) => {
                    head = h;
                    events.push((ev, h));
                    pos += nl + 1;
                }
                Err(e) => {
                    reason = Some(e);
                    break;
                }
            }
        }
        let recovered = if pos < bytes.len() {
            Some(Recovered {
                kept: events.len(),
                dropped: {
                    let rest = &bytes[pos..];
                    rest.iter().filter(|&&b| b == b'\n').count()
                        + usize::from(!rest.is_empty() && *rest.last().unwrap() != b'\n')
                },
                reason: reason.unwrap_or_else(|| "partial trailing line".into()),
            })
        } else {
            None
        };
        let file = OpenOptions::new()
            .read(true)
            .create(true)
            .append(true)
            .open(path)?;
        if pos < bytes.len() {
            file.set_len(pos as u64)?;
            file.sync_data()?;
        }
        Ok(EventLog {
            path: path.to_path_buf(),
            file,
            events,
            sync_each,
            recovered,
        })
    }

    /// Append an event; `sync_each` decides whether it is on disk before
    /// the call returns.
    pub fn append(
        &mut self,
        kind: &str,
        actor: &str,
        data: Json,
        stamp: Stamp,
    ) -> io::Result<Event> {
        self.append_hashed(kind, actor, data, stamp)
            .map(|(ev, _)| ev)
    }

    /// Append an event and return it with the chain hash of its line — the
    /// value the HTTP/WS wire ships as `hash`, so every producer of wire
    /// events uses the same number a verifier recomputes.
    pub fn append_hashed(
        &mut self,
        kind: &str,
        actor: &str,
        data: Json,
        stamp: Stamp,
    ) -> io::Result<(Event, [u8; 32])> {
        let seq = self.events.len() as u64 + 1;
        let ev = Event {
            seq,
            mono_ms: stamp.mono_ms,
            t: stamp.iso8601(),
            kind: kind.to_string(),
            actor: actor.to_string(),
            data,
        };
        let body = ev.body();
        let h = hash_line(&self.head(), body.as_bytes());
        let mut line = body.into_bytes();
        line.push(b' ');
        line.extend_from_slice(hex_encode(&h).as_bytes());
        line.push(b'\n');
        self.file.write_all(&line)?;
        if self.sync_each {
            self.file.sync_data()?;
        }
        self.events.push((ev.clone(), h));
        Ok((ev, h))
    }

    /// Events in order.
    pub fn events(&self) -> impl Iterator<Item = &Event> {
        self.events.iter().map(|(e, _)| e)
    }

    /// Events in order, each with the chain hash of its line.
    pub fn events_hashed(&self) -> impl Iterator<Item = (&Event, &[u8; 32])> {
        self.events.iter().map(|(e, h)| (e, h))
    }

    /// The event at `seq` (1-based).
    pub fn get(&self, seq: u64) -> Option<&Event> {
        self.events
            .get(seq.checked_sub(1)? as usize)
            .map(|(e, _)| e)
    }

    /// Hash of the last line; all zeros for an empty log.
    pub fn head(&self) -> [u8; 32] {
        self.events.last().map_or([0u8; 32], |(_, h)| *h)
    }

    /// Number of events.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether the log is empty.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Recompute the whole chain from the bodies; `false` if anything moved.
    pub fn verify(&self) -> bool {
        let mut head = [0u8; 32];
        for (i, (ev, stored)) in self.events.iter().enumerate() {
            if ev.seq != i as u64 + 1 {
                return false;
            }
            head = hash_line(&head, ev.body().as_bytes());
            if head != *stored {
                return false;
            }
        }
        true
    }

    /// Where the log lives.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Verify one line against the previous hash; return the event and this
/// line's hash (which covers the body only, never the hash itself).
fn decode_line(line: &[u8], head: &[u8; 32], expect_seq: u64) -> Result<(Event, [u8; 32]), String> {
    let sp = line
        .iter()
        .rposition(|&b| b == b' ')
        .ok_or("line has no hash")?;
    let (body, hash_hex) = (&line[..sp], &line[sp + 1..]);
    let stored =
        hex_decode(std::str::from_utf8(hash_hex).map_err(|_| "hash is not hex".to_string())?)
            .map_err(|_| "hash is not hex".to_string())?;
    let stored: [u8; 32] = match stored.try_into() {
        Ok(h) => h,
        Err(_) => return Err("hash has the wrong length".to_string()),
    };
    let computed = hash_line(head, body);
    if computed != stored {
        return Err("hash mismatch: the line or an earlier one was changed".to_string());
    }
    let ev = Event::from_body(body)?;
    if ev.seq != expect_seq {
        return Err(format!(
            "seq {} out of order, expected {}",
            ev.seq, expect_seq
        ));
    }
    // A body must be the canonical serialization of its own fields. The
    // chain hash covers raw bytes, so a hand-written line that hashes right
    // but does not round-trip (spacing, number form, key order) would let
    // the fold and the verifier disagree — it is cut and reported like any
    // other break. Lines written by `append` always round-trip.
    if ev.body().as_bytes() != body {
        return Err("body is not canonical (it did not round-trip)".to_string());
    }
    Ok((ev, computed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::ManualClock;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("qroom-log-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn events_append_in_order_and_reopen() {
        let p = tmp("basic");
        let clock = ManualClock::default();
        let mut log = EventLog::open(&p, true).unwrap();
        assert!(log.recovered.is_none());
        for k in ["room.open", "session.pair", "deploy.stage"] {
            log.append(
                k,
                "system",
                Json::obj(vec![("k", Json::s(k))]),
                Stamp::now(&clock),
            )
            .unwrap();
            clock.advance_ms(10);
        }
        assert_eq!(log.len(), 3);
        assert!(log.verify());
        let head = log.head();
        let mut again = EventLog::open(&p, true).unwrap();
        assert_eq!(again.len(), 3);
        assert_eq!(again.head(), head);
        assert_eq!(again.get(2).unwrap().kind, "session.pair");
        assert_eq!(again.get(2).unwrap().mono_ms, 10);
        assert_eq!(again.get(2).unwrap().t, "2027-01-01T00:00:00.010Z");
        again
            .append("after", "system", Json::Null, Stamp::now(&clock))
            .unwrap();
        assert_eq!(again.get(4).unwrap().seq, 4);
        assert_eq!(std::fs::read_to_string(&p).unwrap().lines().count(), 4);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn a_torn_tail_is_cut_off_and_repaired() {
        let p = tmp("torn");
        let clock = ManualClock::default();
        let mut log = EventLog::open(&p, true).unwrap();
        for k in ["a", "b", "c"] {
            log.append(k, "system", Json::Null, Stamp::now(&clock))
                .unwrap();
        }
        // Simulate power loss mid-write.
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"{\"seq\":4,\"ms\":30,\"t\":\"2027-01-01T00:00:")
            .unwrap();
        f.sync_all().unwrap();
        drop(f);
        let log = EventLog::open(&p, true).unwrap();
        let r = log.recovered.as_ref().unwrap();
        assert_eq!((r.kept, r.dropped), (3, 1));
        assert!(r.reason.contains("partial"));
        assert_eq!(std::fs::read_to_string(&p).unwrap().lines().count(), 3);
        let mut log = log;
        log.append("d", "system", Json::Null, Stamp::now(&clock))
            .unwrap();
        assert_eq!(log.get(4).unwrap().seq, 4);
        assert!(log.verify());
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn a_tampered_line_stops_replay_there() {
        let p = tmp("tamper");
        let clock = ManualClock::default();
        let mut log = EventLog::open(&p, true).unwrap();
        for k in ["one", "two", "three"] {
            log.append(k, "system", Json::Null, Stamp::now(&clock))
                .unwrap();
        }
        drop(log);
        let text = std::fs::read_to_string(&p).unwrap();
        let patched = text.replace("\"two\"", "\"TWO\"");
        assert_eq!(patched.lines().count(), 3);
        std::fs::write(&p, patched).unwrap();
        let log = EventLog::open(&p, true).unwrap();
        let r = log.recovered.as_ref().unwrap();
        assert_eq!((r.kept, r.dropped), (1, 2));
        assert!(r.reason.contains("hash mismatch"));
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn every_edit_breaks_the_chain() {
        let p = tmp("swap");
        let clock = ManualClock::default();
        let mut log = EventLog::open(&p, true).unwrap();
        for k in ["one", "two", "three"] {
            log.append(k, "system", Json::Null, Stamp::now(&clock))
                .unwrap();
        }
        let lines: Vec<String> = std::fs::read_to_string(&p)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        let _ = std::fs::remove_file(&p);
        std::fs::write(&p, format!("{}\n{}\n{}\n", lines[0], lines[2], lines[1])).unwrap();
        let log = EventLog::open(&p, true).unwrap();
        assert_eq!(log.recovered.as_ref().map(|r| r.kept), Some(1));
        std::fs::remove_file(&p).unwrap();
        // Deleting a line also breaks what follows.
        std::fs::write(&p, format!("{}\n{}\n", lines[0], lines[2])).unwrap();
        let log = EventLog::open(&p, true).unwrap();
        assert_eq!(log.len(), 1);
        assert!(log.verify());
        std::fs::remove_file(&p).unwrap();
        // A log opens in directories that do not exist yet.
        let nested = std::env::temp_dir()
            .join(format!("qroom-nested-{}", std::process::id()))
            .join("a/b/events.log");
        let mut nested_log = EventLog::open(&nested, false).unwrap();
        assert!(nested.exists());
        nested_log
            .append("x", "system", Json::Null, Stamp::now(&clock))
            .unwrap();
        assert!(!nested_log.is_empty());
        std::fs::remove_dir_all(nested.parent().unwrap().parent().unwrap().parent().unwrap())
            .unwrap();
    }

    #[test]
    fn hashes_depend_on_every_part() {
        let a = hash_line(&[0; 32], b"x");
        assert_ne!(a, hash_line(&[1; 32], b"x"));
        assert_ne!(a, hash_line(&[0; 32], b"y"));
        assert_eq!(a, hash_line(&[0; 32], b"x"));
        assert_eq!(
            decode_line(b"garbage_no_hash_here", &[0; 32], 1).unwrap_err(),
            "line has no hash"
        );
        assert_eq!(
            decode_line(b"{\"seq\":1} 00", &[0; 32], 1).unwrap_err(),
            "hash has the wrong length"
        );
        let bad = b"{\"seq\":1} deadbeef";
        assert!(decode_line(bad, &[0; 32], 1)
            .unwrap_err()
            .contains("wrong length"));
    }
}
