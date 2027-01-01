//! The log adversarial battery (QB9 §1.1): each named attack on the chain
//! is a test that fails if the bug returns. Three laws every case pins:
//! replay never panics; a break is cut and reported; and nothing after the
//! break is kept or trusted. A deterministic mutator over one golden room
//! arc supplies the bytes — no third-party property crate (zero-dep law).
//!
//! The golden arc is real-shaped: one record of each class in the order a
//! room produces them (QB9 battery item 1: "flip one body byte at seq 1,
//! mid, and last" is generalized to every record).

use std::path::PathBuf;

use qroom_core::codec::hex_encode;
use qroom_core::json::Json;
use qroom_core::log::{hash_line, EventLog};
use qroom_core::time::{ManualClock, Stamp};

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("qroom-battery-{}-{name}", std::process::id()));
    let _ = std::fs::remove_file(&p);
    p
}

struct Golden {
    path: PathBuf,
    lines: Vec<String>,
}

impl Golden {
    /// Re-write the file with these lines (one per record, newline-terminated).
    fn write(&self, lines: &[&str]) {
        let mut text = lines.join("\n");
        text.push('\n');
        std::fs::write(&self.path, text).unwrap();
    }
    fn line(&self, i: usize) -> String {
        self.lines[i].clone()
    }
}

/// A log that looks exactly like a live room's: real record classes in real
/// order, appended through `EventLog` so the bytes are kernel-shaped.
fn golden(name: &str) -> Golden {
    let path = tmp(name);
    let clock = ManualClock::default();
    let mut log = EventLog::open(&path, false).unwrap();
    let arc: Vec<(&str, &str, Json)> = vec![
        (
            "room.open",
            "system",
            Json::obj(vec![
                ("room", Json::s("68a2ae251159")),
                ("board", Json::s("uno-q")),
                ("version", Json::s("0.1.0")),
            ]),
        ),
        (
            "pairing.rotate",
            "system",
            Json::obj(vec![("hash", Json::s("0".repeat(64)))]),
        ),
        (
            "session.open",
            "system",
            Json::obj(vec![
                ("id", Json::i(1)),
                ("name", Json::s("casey")),
                ("role", Json::s("owner")),
            ]),
        ),
        (
            "app.install",
            "agent",
            Json::obj(vec![
                ("app", Json::s("blink")),
                ("digest", Json::s("65f5cf15")),
            ]),
        ),
        (
            "approval.request",
            "agent",
            Json::obj(vec![("id", Json::i(4)), ("action", Json::s("app.trial"))]),
        ),
        (
            "approval.decide",
            "owner",
            Json::obj(vec![("id", Json::i(4)), ("approve", Json::Bool(true))]),
        ),
        (
            "deploy.trial.begin",
            "agent",
            Json::obj(vec![("app", Json::s("blink"))]),
        ),
        (
            "deploy.trial.end",
            "agent",
            Json::obj(vec![
                ("app", Json::s("blink")),
                ("pass", Json::Bool(true)),
                ("ticks", Json::i(8)),
            ]),
        ),
        (
            "deploy.promote.commit",
            "agent",
            Json::obj(vec![
                ("app", Json::s("blink")),
                ("slot", Json::s("a")),
                ("watchdog_ms", Json::i(5000)),
            ]),
        ),
        (
            "vitality.band",
            "system",
            Json::obj(vec![("band", Json::i(1)), ("temp_c", Json::n(46.5))]),
        ),
        (
            "deploy.rollback",
            "watchdog",
            Json::obj(vec![(
                "reason",
                Json::s("watchdog: heartbeat silent for 5000 ms"),
            )]),
        ),
        ("mcu.reconcile", "system", Json::Null),
        (
            "kernel.stop",
            "system",
            Json::obj(vec![("reason", Json::s("exit"))]),
        ),
    ];
    for (kind, actor, data) in arc {
        log.append(kind, actor, data, Stamp::now(&clock)).unwrap();
        clock.advance_ms(5);
    }
    assert_eq!(log.len(), 13);
    assert!(log.verify());
    let lines = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    Golden { path, lines }
}

fn body_of(line: &str) -> &str {
    line.rsplit_once(' ').unwrap().0
}

/// Chain head of the first `keep` golden lines (the attacker's readable past).
fn head_after(g: &Golden, keep: usize) -> [u8; 32] {
    let mut head = [0u8; 32];
    for line in &g.lines[..keep] {
        head = hash_line(&head, body_of(line).as_bytes());
    }
    head
}

fn rehashed_line(prev: &[u8; 32], body: &str) -> String {
    format!("{body} {}", hex_encode(&hash_line(prev, body.as_bytes())))
}

/// Open an attacked file and pin the contract: no panic (this line runs it),
/// reported cut at exactly `keep`, nothing past the break kept, the prefix
/// still verifies, and the room still appendable (new events chain from the
/// kept prefix — the post-break bytes must not poison what comes after).
fn assert_cut(g: &Golden, keep: usize, dropped: usize, reason: &str) {
    let mut log = EventLog::open(&g.path, false).unwrap();
    let r = log
        .recovered
        .clone()
        .unwrap_or_else(|| panic!("{}: the break must be reported", g.path.display()));
    assert_eq!(r.kept, keep, "kept wrong: {:?}", r.reason);
    assert_eq!(r.dropped, dropped, "dropped wrong: {:?}", r.reason);
    assert!(
        r.reason.contains(reason),
        "reason {:?} must contain {reason:?}",
        r.reason
    );
    assert_eq!(log.len(), keep, "nothing past the break is kept or trusted");
    assert!(log.verify(), "the kept prefix must still verify");
    // The repair is stable: the on-disk file was cut at the break.
    let cut_len = std::fs::read_to_string(&g.path).unwrap().lines().count();
    assert_eq!(cut_len, keep);
    // And the room continues off the prefix.
    let clock = ManualClock::default();
    let ev = log
        .append("after", "system", Json::Null, Stamp::now(&clock))
        .unwrap();
    assert_eq!(ev.seq, keep as u64 + 1);
    assert!(log.verify());
    let again = EventLog::open(&g.path, false).unwrap();
    assert_eq!(again.len(), keep + 1);
    assert!(again.verify());
    assert!(again.recovered.is_none(), "the repaired log opens clean");
    let _ = std::fs::remove_file(&g.path);
}

// QB9 battery item 1, generalized to every record class: a body byte flip
// at seq 1, mid, and last must cut there and report a hash mismatch.
#[test]
fn one_byte_flip_in_every_record_class_cuts_and_reports() {
    for i in 0..13 {
        let g = golden(&format!("flip-{i}"));
        let line = g.line(i);
        let b = body_of(&line);
        let mut bytes: Vec<u8> = b.as_bytes().to_vec();
        bytes[2] ^= 0x01; // the `s` of "seq" — inside the hashed body always
        let mut mutated = String::from_utf8(bytes).unwrap();
        mutated.push(' ');
        mutated.push_str(line.rsplit_once(' ').unwrap().1);
        let lines: Vec<String> = (0..13)
            .map(|j| if j == i { mutated.clone() } else { g.line(j) })
            .collect();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        g.write(&refs);
        assert_cut(&g, i, 13 - i, "hash mismatch");
    }
}

// QB9 battery item 2: flip one hash hex digit, including the already-`0`
// trap the CHARTER recorded (flipping toward a digit it already is).
#[test]
fn a_flipped_hash_digit_breaks_that_line_including_the_zero_trap() {
    for i in 0..13 {
        let g = golden(&format!("hexp-{i}"));
        let line = g.line(i);
        let (b, h) = line.rsplit_once(' ').unwrap();
        let last = h.chars().last().unwrap();
        let flip = if last == '0' { '1' } else { '0' };
        let mut badh = String::from(&h[..h.len() - 1]);
        badh.push(flip);
        let mut lines: Vec<String> = g.lines.clone();
        lines[i] = format!("{b} {badh}");
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        g.write(&refs);
        assert_cut(&g, i, 13 - i, "hash mismatch");
    }
}

// QB9 battery item 3: swap two lines; delete a middle line; duplicate a
// line (mid-chain). Every ordering edit breaks the chain behind it.
#[test]
fn swapped_and_missing_lines_break_the_chain_behind_them() {
    let g = golden("swap");
    let mut lines = g.lines.clone();
    lines.swap(1, 2);
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    g.write(&refs);
    assert_cut(&g, 1, 12, "hash mismatch");

    let g = golden("middelete");
    let mut lines = g.lines.clone();
    lines.remove(4); // the approval.request record vanishes
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    g.write(&refs);
    assert_cut(&g, 4, 8, "hash mismatch");
}

// QB9 battery item 3 (dup) + the old-suffix replay: an exact stale line
// re-emerged at a fresh position is caught whether it sits mid-chain or is
// appended after the head.
#[test]
fn a_duplicated_line_is_caught_whether_midchain_or_appended() {
    let g = golden("dup-mid");
    let mut lines = g.lines.clone();
    let dupe = g.line(6);
    lines.insert(7, dupe);
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    g.write(&refs);
    assert_cut(&g, 7, 7, "hash mismatch");

    // Replay of an old suffix: copy of an early line appended after the head.
    let g = golden("stale-suffix");
    let mut text = std::fs::read_to_string(&g.path).unwrap();
    text.push_str(&g.line(2));
    text.push('\n');
    std::fs::write(&g.path, text).unwrap();
    assert_cut(&g, 13, 1, "hash mismatch");

    // A whole stale suffix (lines 3..5 replayed after the head) cuts at 14.
    let g = golden("stale-run");
    let mut text = std::fs::read_to_string(&g.path).unwrap();
    for i in 2..5 {
        text.push_str(&g.line(i));
        text.push('\n');
    }
    std::fs::write(&g.path, text).unwrap();
    assert_cut(&g, 13, 3, "hash mismatch");
}

// QB9 battery item 7: a `seq` off-by-one WITH a recomputed hash must still
// fail. The hash only binds bytes; the position check is what rejects a
// re-hashed line that lies about its own `seq` — the position of the fold
// and the number inside the record must agree.
#[test]
fn a_rehashed_off_by_one_seq_still_fails() {
    let g = golden("reseq");
    let last = g.line(12);
    let body = body_of(&last).replace("\"seq\":13", "\"seq\":9");
    let line = rehashed_line(&head_after(&g, 13), &body);
    let mut text = std::fs::read_to_string(&g.path).unwrap();
    text.push_str(&line);
    text.push('\n');
    std::fs::write(&g.path, text).unwrap();
    assert_cut(&g, 13, 1, "out of order");
}

// The fold must not disagree with the verifier: a line whose body is valid
// JSON, hashes correctly against the true head, but is NOT the canonical
// serialization of its own event (number form, spacing) is cut and reported
// — it would replay to an event whose bytes differ from the hashed ones.
#[test]
fn a_rehashed_noncanonical_body_is_cut() {
    let g = golden("noncanon-num");
    let body = r#"{"seq":14,"ms":65,"t":"2027-01-01T00:00:00.065Z","kind":"note","actor":"system","data":{"n":1.50}}"#;
    let line = rehashed_line(&head_after(&g, 13), body);
    let mut text = std::fs::read_to_string(&g.path).unwrap();
    text.push_str(&line);
    text.push('\n');
    std::fs::write(&g.path, text).unwrap();
    assert_cut(&g, 13, 1, "canonical");

    let g = golden("noncanon-ws");
    let body = r#"{ "seq" : 14, "ms" : 65, "t" : "2027-01-01T00:00:00.065Z", "kind" : "note", "actor" : "system", "data" : null }"#;
    let line = rehashed_line(&head_after(&g, 13), body);
    let mut text = std::fs::read_to_string(&g.path).unwrap();
    text.push_str(&line);
    text.push('\n');
    std::fs::write(&g.path, text).unwrap();
    assert_cut(&g, 13, 1, "canonical");
}

// A line that is valid JSON, hashes right, but is not an event schema is
// cut at that line — never parsed into state.
#[test]
fn valid_json_invalid_schema_with_a_valid_hash_is_cut() {
    let g = golden("badschema");
    let body = r#"{"seq":14,"hello":"world"}"#;
    let line = rehashed_line(&head_after(&g, 13), body);
    let mut text = std::fs::read_to_string(&g.path).unwrap();
    text.push_str(&line);
    text.push('\n');
    std::fs::write(&g.path, text).unwrap();
    assert_cut(&g, 13, 1, "ms");
}

// Unicode payloads are data and must survive intact (the page XSS strings
// ride through the chain unchanged); raw control characters and newline
// injection are cut, never parsed into state.
#[test]
fn unicode_survives_and_control_injection_is_cut() {
    // (a) legitimate unicode + hostile-looking strings round-trip.
    let g = golden("unicode-ok");
    {
        let mut log = EventLog::open(&g.path, false).unwrap();
        log.append(
            "note",
            "system",
            Json::obj(vec![("s", Json::s("tëmp ☃ <img src=x onerror=alert(1)>"))]),
            Stamp::now(&ManualClock::default()),
        )
        .unwrap();
    }
    let log = EventLog::open(&g.path, false).unwrap();
    assert!(log.recovered.is_none());
    assert!(log.verify());
    let last = log.get(14).unwrap();
    assert_eq!(
        last.data.get("s").and_then(Json::as_str),
        Some("tëmp ☃ <img src=x onerror=alert(1)>")
    );
    let _ = std::fs::remove_file(&g.path);

    // (b) a raw carriage return inside a string, hash recomputed: refused.
    let g = golden("cr-inject");
    let body = body_of(&g.lines[3]).replace("blink", "blink\rb");
    let line = rehashed_line(&head_after(&g, 3), &body);
    let mut out: Vec<String> = g.lines[..3].to_vec();
    out.push(line);
    out.extend(g.lines[4..].iter().cloned());
    let refs: Vec<&str> = out.iter().map(String::as_str).collect();
    g.write(&refs);
    assert_cut(&g, 3, 10, "control");

    // (c) a raw newline spliced into the middle of line 6 splits the line;
    // the headless piece has no hash, and everything after it is untrusted.
    let g = golden("lf-inject");
    let line = g.line(5);
    let (b, h) = line.rsplit_once(' ').unwrap();
    let a = String::from(&b[..20]);
    let c = format!("{} {h}", &b[20..]);
    let mut out: Vec<String> = g.lines[..5].to_vec();
    out.push(a);
    out.push(c);
    out.extend(g.lines[6..].iter().cloned());
    let refs: Vec<&str> = out.iter().map(String::as_str).collect();
    g.write(&refs);
    assert_cut(&g, 5, 9, "line has no hash");

    // (d) invalid UTF-8 bytes in a body: cut, not panic.
    let g = golden("badutf");
    let mut bytes = std::fs::read(&g.path).unwrap();
    bytes.push(b'x');
    bytes.push(0xff);
    bytes.push(0xfe);
    bytes.extend_from_slice(b" 0000000000000000000000000000000000000000000000000000000000000000\n");
    std::fs::write(&g.path, bytes).unwrap();
    let log = EventLog::open(&g.path, false).unwrap();
    let r = log.recovered.clone().expect("the bad-UTF tail is reported");
    assert_eq!(r.kept, 13);
    assert_eq!(r.dropped, 1);
    assert_eq!(log.len(), 13);
    assert!(log.verify());
    let _ = std::fs::remove_file(&g.path);
}

// QB9 battery item 4: tear at every byte offset of the last line, not only
// "minus 20". Every tear must cut the same way: partial trailing line.
#[test]
fn tears_at_every_offset_of_the_last_line_cut_the_same() {
    let g = golden("tear-all");
    let head: String = g.lines[..12].iter().map(|l| format!("{l}\n")).collect();
    let last = g.lines[12].clone();
    for k in 1..last.len() {
        std::fs::write(&g.path, format!("{}{}", head, &last[..k])).unwrap();
        let log = EventLog::open(&g.path, false).unwrap();
        let r = log
            .recovered
            .clone()
            .unwrap_or_else(|| panic!("tear {k} must be reported"));
        assert_eq!((r.kept, r.dropped), (12, 1), "tear {k}: {:?}", r.reason);
        assert!(r.reason.contains("partial"), "tear {k}: {:?}", r.reason);
        assert_eq!(log.len(), 12);
        assert!(log.verify());
        let _ = std::fs::remove_file(&g.path);
    }
}

// QB9 battery item 6: empty file, file of newlines, missing trailing
// newline. The empty file is clean; stray newlines and an unterminated
// last line are cut and reported.
#[test]
fn empty_newline_and_unterminated_files() {
    // (a) empty file opens clean.
    let path = tmp("empty");
    std::fs::write(&path, "").unwrap();
    let mut log = EventLog::open(&path, false).unwrap();
    assert!(log.recovered.is_none());
    assert!(log.is_empty());
    let (ev, _) = log
        .append_hashed(
            "room.open",
            "system",
            Json::Null,
            Stamp::now(&ManualClock::default()),
        )
        .unwrap();
    assert_eq!(ev.seq, 1);
    assert!(log.verify());
    let _ = std::fs::remove_file(&path);

    // (b) a file of newlines cuts at line 1 with nothing kept.
    let path = tmp("newlines");
    std::fs::write(&path, "\n\n").unwrap();
    let log = EventLog::open(&path, false).unwrap();
    let r = log.recovered.clone().expect("newlines must be reported");
    assert_eq!((r.kept, r.dropped), (0, 2));
    assert_eq!(log.len(), 0);
    assert!(
        std::fs::read_to_string(&path).unwrap().is_empty(),
        "cut to nothing"
    );
    let _ = std::fs::remove_file(&path);

    // (c) missing trailing newline: the unterminated line is partial tail.
    let g = golden("no-final-nl");
    let text = std::fs::read_to_string(&g.path).unwrap();
    std::fs::write(&g.path, text.trim_end_matches('\n')).unwrap();
    assert_cut(&g, 12, 1, "partial");
}

// A giant line must not panic the replay: a giant broken tail cuts like any
// other break. A giant VALID line is accepted — 0.1 has no size cap; the
// `--log-max-bytes` ruling (QB9 §1.4) is a later lane, and the battery
// pins that today's honest behavior is "verify it, or cut it, never fall
// over".
#[test]
fn giant_lines_cut_or_verify_never_panic() {
    // (a) 256 KiB of garbage carrying a well-shaped hash suffix.
    let g = golden("giant-bad");
    let mut text = std::fs::read_to_string(&g.path).unwrap();
    text.push_str(&"x!".repeat(131_072));
    text.push_str(" 0000000000000000000000000000000000000000000000000000000000000000\n");
    std::fs::write(&g.path, text).unwrap();
    assert_cut(&g, 13, 1, "hash mismatch");

    // (b) a giant but fully valid line is kept and verifies (no cap yet).
    let g = golden("giant-good");
    let big = "y".repeat(262_144);
    let body = format!(
        r#"{{"seq":14,"ms":70,"t":"2027-01-01T00:00:00.070Z","kind":"note","actor":"{big}","data":null}}"#
    );
    let line = rehashed_line(&head_after(&g, 13), &body);
    let mut text = std::fs::read_to_string(&g.path).unwrap();
    text.push_str(&line);
    text.push('\n');
    std::fs::write(&g.path, text).unwrap();
    let log = EventLog::open(&g.path, false).unwrap();
    assert!(log.recovered.is_none());
    assert_eq!(log.len(), 14);
    assert!(log.verify());
    let _ = std::fs::remove_file(&g.path);
}

// QB9 battery item 5: a clean truncation on a line boundary is a complete,
// shorter chain. The hash chain cannot tell a shortened log from a room
// that simply ended there — only an external anchor (the head published by
// `/room` and, since the wire-hash change, by every event frame) can.
// Pinned here as documented behavior, not a bug the chain pretends to fix.
#[test]
fn a_clean_prefix_shortening_is_indistinguishable_and_still_verifies() {
    let g = golden("shortened");
    let refs: Vec<&str> = g.lines[..8].iter().map(String::as_str).collect();
    g.write(&refs);
    let mut log = EventLog::open(&g.path, false).unwrap();
    assert!(
        log.recovered.is_none(),
        "a line-boundary shortening is not a break"
    );
    assert_eq!(log.len(), 8);
    assert!(log.verify());
    let (ev, _) = log
        .append_hashed(
            "after",
            "system",
            Json::Null,
            Stamp::now(&ManualClock::default()),
        )
        .unwrap();
    assert_eq!(
        ev.seq, 9,
        "the room continues where the shortened chain ends"
    );
    assert!(log.verify());
    let _ = std::fs::remove_file(&g.path);
}

// Missing-hash and bad-hex shapes are refused at the line, with the reason
// naming what was wrong (QB9 item 10 note: one kernel thread owns the log;
// concurrent append is out of scope by design).
#[test]
fn malformed_line_shapes_are_refused_by_name() {
    let g = golden("nohash");
    // (a) no hash field at all
    let mut text = g.lines[..12].join("\n");
    text.push('\n');
    text.push_str("{\"seq\":13}\n");
    std::fs::write(&g.path, text).unwrap();
    assert_cut(&g, 12, 1, "line has no hash");

    // (b) hash not hex
    let g = golden("not.hex");
    let mut text = std::fs::read_to_string(&g.path).unwrap();
    text.push_str("{\"seq\":14,\"ms\":70,\"t\":\"2027-01-01T00:00:00.070Z\",\"kind\":\"note\",\"actor\":\"system\",\"data\":null} zzzz\n");
    std::fs::write(&g.path, text).unwrap();
    assert_cut(&g, 13, 1, "not hex");

    // (c) hash with the wrong length
    let g = golden("short.hash");
    let mut line = body_of(&g.lines[0]).to_string();
    line.push_str(" deadbeef\n");
    std::fs::write(&g.path, line).unwrap();
    let log = EventLog::open(&g.path, false).unwrap();
    let r = log.recovered.clone().unwrap();
    assert_eq!(r.kept, 0);
    assert!(r.reason.contains("wrong length"), "{:?}", r.reason);
    let _ = std::fs::remove_file(&g.path);
}
