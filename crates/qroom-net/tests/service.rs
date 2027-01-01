//! The LAN surface, end to end over real sockets: a kernel on a simulated
//! board, served by `qroom-net`, talked to with `qroom-net`'s own client code
//! and with raw bytes where the point is what raw bytes get answered.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

use qroom_core::json::Json;
use qroom_core::perm::Role;
use qroom_forge::kernel::{spawn, ApprovalPolicy, KernelConfig, KernelHandle};
use qroom_hal::{sim_board, SimBridge};
use qroom_net::http::exchange;
use qroom_net::ws::{Message, WsClient};
use qroom_net::{serve, ServerConfig, ServerHandle};

const CODE: &str = "123456";

struct Lab {
    dir: std::path::PathBuf,
    kernel: KernelHandle,
    server: Option<ServerHandle>,
    port: u16,
}

impl Drop for Lab {
    fn drop(&mut self) {
        if let Some(s) = &self.server {
            s.stop();
        }
        let _ = self.kernel.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn lab(tag: &str, approval: ApprovalPolicy, page: Option<&str>) -> Lab {
    let dir = std::env::temp_dir().join(format!("qroom-net-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut cfg = KernelConfig::new(&dir, sim_board("uno-q", 2048, 16384));
    cfg.approval = approval;
    cfg.pairing_code = Some(CODE.into());
    cfg.sync_each = false;
    let kernel = spawn(
        cfg,
        Box::new(SimBridge::new(&sim_board("uno-q", 2048, 16384))),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = serve(
        listener,
        kernel.clone(),
        ServerConfig {
            page: page.map(std::sync::Arc::from),
            ..ServerConfig::default()
        },
    )
    .unwrap();
    let port = server.local_addr.port();
    Lab {
        dir,
        kernel,
        server: Some(server),
        port,
    }
}

fn parse_body(b: &[u8]) -> Json {
    Json::parse(&String::from_utf8_lossy(b)).unwrap_or(Json::Null)
}

/// Read from a keep-alive socket until the response is whole.
fn read_until(s: &mut TcpStream, done: impl Fn(&str) -> bool) -> String {
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut out = Vec::new();
    loop {
        let mut buf = [0u8; 4096];
        let n = s.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        let t = String::from_utf8_lossy(&out).into_owned();
        if done(&t) {
            return t;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn auth(t: &str) -> String {
    format!("Bearer {t}")
}

impl Lab {
    fn req(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: &[u8],
    ) -> (u16, Vec<(String, String)>, Json) {
        let headers: Vec<(&str, &str)> = token
            .map(|t| vec![("Authorization", t)])
            .unwrap_or_default();
        let (s, h, b) = exchange(
            "127.0.0.1",
            self.port,
            method,
            path,
            &headers,
            body,
            Duration::from_secs(5),
        )
        .unwrap();
        (s, h, parse_body(&b))
    }

    fn get(&self, path: &str, token: Option<&str>) -> (u16, Json) {
        let (s, _, j) = self.req("GET", path, token, &[]);
        (s, j)
    }

    fn post(&self, path: &str, body: &str, token: Option<&str>) -> (u16, Json) {
        let (s, _, j) = self.req("POST", path, token, body.as_bytes());
        (s, j)
    }

    fn owner(&self) -> String {
        let (s, j) = self.post(
            "/session",
            &format!("{{\"code\":\"{CODE}\",\"role\":\"owner\",\"name\":\"casey\"}}"),
            None,
        );
        assert_eq!(s, 201, "{j}");
        j.str("token").unwrap().to_string()
    }

    fn client(&self, role: &str, name: &str, want: Option<&str>) -> String {
        let code = self.kernel.pairing_code().unwrap();
        let want = want.map(|w| format!(",\"want\":{w}")).unwrap_or_default();
        let (s, j) = self.post(
            "/session",
            &format!("{{\"code\":\"{code}\",\"role\":\"{role}\",\"name\":\"{name}\"{want}}}"),
            None,
        );
        assert_eq!(s, 201, "{j}");
        j.str("token").unwrap().to_string()
    }

    /// Send raw bytes, read everything back.
    fn raw(&self, bytes: &[u8]) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.write_all(bytes).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }
}

fn manifest(v: &str) -> String {
    format!(
        r#"{{"manifest":{{"app":"blink","version":"{v}","title":"Blink","components":["mcu"],"needs":["rtos_sketch","gpio_read","gpio_write"],"flash_kb":4,"ram_mb":0,"storage_mb":1,
           "health":{{"settle_ms":100,"heartbeat_ms":500,"watchdog_ms":5000,"tests":[{{"name":"button","steps":[{{"set":{{"pin":"D2","level":"high"}}}},{{"expect":{{"pin":"LED","level":"high","within_ms":300}}}}]}}]}}}},
           "sketch":{{"name":"button-led","tick_ms":20,"inputs":[{{"name":"btn","digital":{{"pin":"D2"}}}}],"rules":[{{"id":"on","when":{{"input":"btn","op":"==","value":1}},"then":[{{"set":{{"pin":"LED","level":"high"}}}}],"else":[{{"set":{{"pin":"LED","level":"low"}}}}]}}]}}}}"#
    )
}

#[test]
fn health_is_public_and_everything_else_needs_a_token() {
    let l = lab(
        "public",
        ApprovalPolicy::Off,
        Some("<!doctype html><title>qroom</title>"),
    );
    let (s, h) = l.get("/health", None);
    assert_eq!(s, 200);
    assert_eq!(
        (h.bool("ok"), h.str("model"), h.str("mcu")),
        (Some(true), Some("uno-q"), Some("running"))
    );
    assert!(l.kernel.health().unwrap().str("room") == h.str("room"));
    let (_, heads, j) = l.req("GET", "/", None, &[]);
    assert!(
        heads
            .iter()
            .any(|(n, v)| n == "content-type" && v.starts_with("text/html")),
        "{heads:?}"
    );
    assert_eq!(j, Json::Null, "the page is HTML, not JSON");
    let html = l.raw(b"GET / HTTP/1.1\r\nHost: q\r\nConnection: close\r\n\r\n");
    assert!(
        html.ends_with("<!doctype html><title>qroom</title>"),
        "{html}"
    );
    let (s, _) = l.get("/room", None);
    assert_eq!(s, 401, "no token, no room");
    let (_, j) = l.get("/room", Some("Bearer not-a-token-00000000000000000000"));
    assert_eq!(j.str("code"), Some("unauthenticated"));
    let (s, j) = l.get("/nope", None);
    assert_eq!((s, j.str("code")), (404, Some("not_found")));
    let (s, heads, _) = l.req("OPTIONS", "/rpc", None, &[]);
    assert_eq!(s, 204);
    assert!(
        heads
            .iter()
            .any(|(n, v)| n == "allow" && v.contains("POST")),
        "{heads:?}"
    );
    let (s, j) = l.post("/session", r#"{"code":"000000"}"#, None);
    assert_eq!((s, j.str("code")), (401, Some("bad_code")));
    let (s, j) = l.post("/session", "not json", None);
    assert_eq!((s, j.str("code")), (400, Some("bad_request")));
    let (s, j) = l.post("/session", r#"{"code":"123456","want":"read"}"#, None);
    assert_eq!(
        (s, j.str("code")),
        (400, Some("bad_request")),
        "want is an array or absent"
    );
    let (s, j) = l.post(
        "/session",
        r#"{"code":"123456","role":"client","want":["manage"]}"#,
        None,
    );
    assert_eq!((s, j.str("code")), (400, Some("perms_too_wide")));
    let (s, j) = l.post("/health", "", None);
    assert_eq!((s, j.str("code")), (405, Some("method_not_allowed")));
    // Without a page, `/` is the index.
    let bare = lab("index", ApprovalPolicy::Off, None);
    let (s, j) = bare.get("/", None);
    assert_eq!(s, 200);
    assert!(j.list("endpoints").unwrap().len() >= 15);
}

#[test]
fn one_token_carries_the_whole_room() {
    let l = lab("room", ApprovalPolicy::Off, None);
    let o = auth(&l.owner());
    let (s, j) = l.get("/capabilities", Some(&o));
    let j = j.get("result").unwrap().clone();
    assert_eq!(
        (s, j.str("model"), j.get("mcu").unwrap().str("name")),
        (200, Some("uno-q"), Some("STM32U585"))
    );
    let (s, j) = l.get("/room", Some(&o));
    assert_eq!(s, 200);
    assert_eq!(j.str("room"), Some(l.kernel.room_id.as_str()));
    assert_eq!(j.list("actions").unwrap().len(), 24);
    let (s, j) = l.get("/actions", Some(&o));
    assert_eq!((s, j.as_arr().unwrap().len()), (200, 24));
    let (s, j) = l.post("/rpc", r#"{"action":"app.install","args":null}"#, Some(&o));
    assert_eq!(
        (s, j.bool("ok"), j.str("code")),
        (400, Some(false), Some("bad_args"))
    );
    let (s, j) = l.post("/apps", &manifest("1.0.0"), Some(&o));
    assert_eq!(s, 200, "{j}");
    assert_eq!(j.get("result").unwrap().str("digest").unwrap().len(), 64);
    let (s, j) = l.post("/apps/trial", "", Some(&o));
    assert_eq!(
        (
            s,
            j.bool("ok"),
            j.get("result").unwrap().bool("pass"),
            j.get("result").unwrap().bool("heartbeat_ok")
        ),
        (200, Some(true), Some(true), Some(true))
    );
    let (s, j) = l.post("/apps/promote", "", Some(&o));
    assert_eq!(s, 200, "{j}");
    assert_eq!(
        j.get("result")
            .unwrap()
            .get("active")
            .unwrap()
            .str("version"),
        Some("1.0.0")
    );
    let (s, j) = l.get("/apps", Some(&o));
    let j = j.get("result").unwrap().clone();
    assert_eq!((s, j.get("active").unwrap().str("slot")), (200, Some("a")));
    let (s, j) = l.get("/vitals", Some(&o));
    let j = j.get("result").unwrap().clone();
    assert_eq!(
        (s, j.str("band"), j.str("directive")),
        (200, Some("nominal"), Some("continue"))
    );
    let (s, j) = l.get("/mcu", Some(&o));
    let j = j.get("result").unwrap().clone();
    assert_eq!(
        (s, j.str("state"), j.uint("owned_pins")),
        (200, Some("running"), Some(2))
    );
    let (s, j) = l.get("/logs?since=0&limit=5", Some(&o));
    let j = j.get("result").unwrap().clone();
    assert_eq!(
        (
            s,
            j.list("events").unwrap().len(),
            j.int("from"),
            j.int("to")
        ),
        (200, 5, Some(0), Some(5))
    );
    let evs = j.list("events").unwrap();
    assert_eq!(
        evs[0].str("kind"),
        Some("room.open"),
        "since the beginning, in the log's order"
    );
    let total = j.int("total").unwrap();
    let (_, j) = l.get(&format!("/logs?since={}", total - 3), Some(&o));
    let tail = j.get("result").unwrap().list("events").unwrap();
    assert_eq!(tail.len(), 3);
    assert_eq!(
        tail[2].str("kind"),
        Some("deploy.promote.commit"),
        "the log ends with what just happened"
    );
    let (s, j) = l.get("/logs?since=999999", Some(&o));
    let j = j.get("result").unwrap().clone();
    assert_eq!(
        (s, j.list("events").unwrap().len(), j.int("to")),
        (200, 0, Some(999999))
    );
    let (s, j) = l.post(
        "/rpc",
        r#"{"action":"app.rollback","args":{"reason":"from http"}}"#,
        Some(&o),
    );
    assert_eq!(
        (s, j.bool("ok"), j.get("result").unwrap().str("reason")),
        (200, Some(true), Some("from http"))
    );
    let (s, j) = l.post("/rpc", r#"{"action":"no.such"}"#, Some(&o));
    assert_eq!((s, j.str("code")), (404, Some("unknown_action")));
    let (s, j) = l.post("/rpc", "garbage", Some(&o));
    assert_eq!((s, j.str("code")), (400, Some("bad_request")));
    let (s, j) = l.post("/approvals/1", r#"{"approve":true}"#, Some(&o));
    assert_eq!((s, j.str("code")), (404, Some("not_found")));
    let (s, j) = l.post("/approvals/x", r#"{"approve":true}"#, Some(&o));
    assert_eq!((s, j.str("code")), (400, Some("bad_request")));
    let (s, j) = l.get("/approvals", Some(&o));
    assert_eq!(
        (s, j.get("result").unwrap().list("approvals").unwrap().len()),
        (200, 0)
    );
    let (s, j) = l.post("/forge", "nope", Some(&o));
    assert_eq!((s, j.str("code")), (400, Some("bad_request")));
    // A client token can do only what a client may.
    let c = auth(&l.client("client", "phone", None));
    let (s, j) = l.post("/apps/trial", "", Some(&c));
    assert_eq!((s, j.str("code")), (403, Some("forbidden")));
    let (s, j) = l.post(
        "/rpc",
        r#"{"action":"hal.write","args":{"pin":"D3","level":"high"}}"#,
        Some(&c),
    );
    assert_eq!(
        (s, j.bool("ok"), j.get("result").unwrap().str("level")),
        (200, Some(true), Some("high"))
    );
    // Closing a session ends its token at once.
    let (s, _, j) = l.req("DELETE", "/session", Some(&c), &[]);
    assert_eq!((s, j.get("result").unwrap().uint("closed")), (200, Some(2)));
    let (s, _) = l.get("/room", Some(&c));
    assert_eq!(s, 401);
    let (s, _) = l.get("/room", Some(&o));
    assert_eq!(s, 200, "other sessions are untouched");
}

#[test]
fn approvals_flow_over_http() {
    let l = lab("approve", ApprovalPolicy::Required, None);
    let o = auth(&l.owner());
    let a = auth(&l.client("agent", "forge", Some(r#"["read","stage","promote"]"#)));
    let (s, j) = l.post("/apps/trial", "", Some(&a));
    assert_eq!(
        (
            s,
            j.bool("ok"),
            j.str("code"),
            j.uint("approval_required").is_some()
        ),
        (202, Some(false), Some("approval_required"), true)
    );
    let id = j.uint("approval_required").unwrap();
    let (s, j) = l.get("/approvals", Some(&o));
    let j = j.get("result").unwrap().clone();
    let list = j.list("approvals").unwrap();
    assert_eq!(
        (
            s,
            list.len(),
            list[0].uint("id"),
            list[0].str("action"),
            list[0].uint("requester")
        ),
        (200, 1, Some(id), Some("app.trial"), Some(2))
    );
    // The agent cannot decide its own request, and the owner can.
    let (s, j) = l.post(&format!("/approvals/{id}"), r#"{"approve":true}"#, Some(&a));
    assert_eq!((s, j.str("code")), (403, Some("forbidden")));
    let (s, j) = l.post(&format!("/approvals/{id}"), r#"{"approve":true}"#, Some(&o));
    let d = j.get("result").unwrap();
    assert_eq!(
        (s, d.bool("approve"), d.str("action")),
        (200, Some(true), Some("app.trial"))
    );
    let (s, j) = l.post("/apps/trial", "", Some(&a));
    assert_eq!(
        (s, j.str("code")),
        (400, Some("nothing_staged")),
        "through the gate, and answered"
    );
    let (s, j) = l.post("/apps/trial", "", Some(&o));
    assert_eq!(
        (s, j.str("code")),
        (400, Some("nothing_staged")),
        "owners never wait"
    );
    // Pairing locks after five wrong codes, and the wire says so.
    for _ in 0..5 {
        assert_eq!(l.post("/session", r#"{"code":"000000"}"#, None).0, 401);
    }
    let (_, heads, j) = l.req(
        "POST",
        "/session",
        None,
        format!("{{\"code\":\"{}\"}}", l.kernel.pairing_code().unwrap()).as_bytes(),
    );
    assert_eq!(j.str("code"), Some("locked"));
    assert!(
        heads.iter().any(|(n, v)| n == "retry-after" && v == "10"),
        "{heads:?}"
    );
}

#[test]
fn the_websocket_is_a_view() {
    let l = lab("ws", ApprovalPolicy::Off, None);
    let t = l.owner();
    // An app is running, so a rollback has something to do and something to log.
    let (s, _) = l.post("/apps", &manifest("1.0.0"), Some(&auth(&t)));
    assert_eq!(s, 200);
    assert_eq!(l.post("/apps/trial", "", Some(&auth(&t))).0, 200);
    assert_eq!(l.post("/apps/promote", "", Some(&auth(&t))).0, 200);
    // A browser cannot set headers on a socket: the token goes in the query.
    let mut c =
        WsClient::connect(("127.0.0.1", l.port), &format!("/room/ws?token={t}"), &[]).unwrap();
    let Message::Text(snap) = c.recv().unwrap() else {
        panic!("snapshot first")
    };
    let snap = Json::parse(&snap).unwrap();
    assert_eq!(
        (
            snap.str("room"),
            snap.uint("sessions"),
            snap.uint("subscribers")
        ),
        (Some(l.kernel.room_id.as_str()), Some(1), Some(1))
    );
    c.send_text(r#"{"id":7,"action":"board.profile"}"#).unwrap();
    let Message::Text(r1) = c.recv().unwrap() else {
        panic!()
    };
    let r1 = Json::parse(&r1).unwrap();
    let res = r1.get("result").unwrap_or_else(|| panic!("{r1}"));
    assert_eq!(
        (r1.uint("id"), r1.bool("ok"), res.str("model")),
        (Some(7), Some(true), Some("uno-q"))
    );
    // A refused call appends nothing: just a receipt.
    c.send_text(r#"{"id":8,"action":"app.install","args":null}"#)
        .unwrap();
    let Message::Text(r2) = c.recv().unwrap() else {
        panic!()
    };
    let r2 = Json::parse(&r2).unwrap();
    assert_eq!(
        (
            r2.uint("id"),
            r2.bool("ok"),
            r2.get("error").unwrap().str("code")
        ),
        (Some(8), Some(false), Some("bad_args"))
    );
    // A call that appends an event: the receipt, then the event, with the same seq.
    c.send_text(r#"{"id":9,"action":"app.rollback","args":{"reason":"ws"}}"#)
        .unwrap();
    let Message::Text(r3) = c.recv().unwrap() else {
        panic!()
    };
    let r3 = Json::parse(&r3).unwrap();
    let r3r = r3.get("result").unwrap_or_else(|| panic!("{r3}"));
    assert_eq!(
        (r3.uint("id"), r3.bool("ok"), r3r.str("reason")),
        (Some(9), Some(true), Some("ws"))
    );
    let Message::Text(ev) = c.recv().unwrap() else {
        panic!()
    };
    let ev = Json::parse(&ev).unwrap();
    assert_eq!(
        (ev.str("kind"), ev.uint("seq"), ev.str("actor")),
        (Some("deploy.rollback"), r3.uint("seq"), Some("owner#1"))
    );
    // A session pairing from elsewhere reaches this page as events.
    let code = l.kernel.pairing_code().unwrap();
    l.kernel
        .pair(&code, Role::Client, "elsewhere", None)
        .unwrap();
    let mut kinds = Vec::new();
    while kinds.len() < 3 {
        match c.recv().unwrap() {
            Message::Text(t) => {
                let j = Json::parse(&t).unwrap();
                // Observation tape frames ride the same subscription; they
                // are the sim tape, not room mutations, and never count here.
                if j.bool("observation") == Some(true) {
                    continue;
                }
                kinds.push(j.str("kind").unwrap().to_string())
            }
            m => panic!("{m:?}"),
        }
    }
    assert_eq!(
        kinds,
        vec!["session.open", "pairing.rotate", "presence.join"],
        "every mutation, in order"
    );
    // Unknown actions are receipts, not drops.
    c.send_text(r#"{"id":10,"action":"nope"}"#).unwrap();
    let Message::Text(r4) = c.recv().unwrap() else {
        panic!()
    };
    let r4 = Json::parse(&r4).unwrap();
    assert_eq!(
        (
            r4.uint("id"),
            r4.bool("ok"),
            r4.get("error").unwrap().str("code")
        ),
        (Some(10), Some(false), Some("unknown_action"))
    );
    // Garbage ends the socket with the code that says why.
    c.send_text("this is not json").unwrap();
    match c.recv() {
        Ok(Message::Close(Some((1007, why)))) => assert!(why.contains("not JSON")),
        Err(e) => assert!(e.to_string().contains("1007"), "{e}"),
        m => panic!("{m:?}"),
    }
    // A token that opens nothing is refused before the upgrade.
    let e = WsClient::connect(("127.0.0.1", l.port), "/room/ws?token=nope", &[]).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::ConnectionRefused);
    let e = WsClient::connect(
        ("127.0.0.1", l.port),
        "/room/ws",
        &[("Authorization", "Bearer nope")],
    )
    .unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::ConnectionRefused);
    // A GET /room/ws that is not an upgrade is told what is needed.
    let (s, j) = l.get(&format!("/room/ws?token={t}"), None);
    assert_eq!((s, j.str("code")), (426, Some("upgrade_required")));
    // Two pages see the same events; a closed page is forgotten.
    let mut c2 = WsClient::connect(
        ("127.0.0.1", l.port),
        &format!("/room/ws?token={t}"),
        &[("Authorization", &format!("Bearer {t}"))],
    )
    .unwrap();
    let _ = c2.recv().unwrap();
    let (sub, rx, _) = l.kernel.subscribe().unwrap();
    l.kernel.unsubscribe(sub);
    // Unsubscribing is asynchronous: the stream ends once the kernel thread has dropped it.
    let mut ended = false;
    for _ in 0..50 {
        if matches!(rx.try_recv(), Err(TryRecvError::Disconnected)) {
            ended = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ended, "an unsubscribed stream ends");
    assert_eq!(
        l.kernel.snapshot().unwrap().uint("subscribers"),
        Some(1),
        "the closed page was pruned; the live one counts"
    );
    c2.close().unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(l.kernel.snapshot().unwrap().uint("subscribers"), Some(0));
}

#[test]
fn raw_bytes_are_answered_by_the_book() {
    let l = lab("raw", ApprovalPolicy::Off, None);
    let t = l.owner();
    let mut s = TcpStream::connect(("127.0.0.1", l.port)).unwrap();
    // Two requests on one connection: keep-alive.
    write!(s, "GET /health HTTP/1.1\r\nHost: q\r\n\r\n").unwrap();
    let first = read_until(&mut s, |t| t.ends_with("}"));
    assert!(
        first.starts_with("HTTP/1.1 200 OK\r\n")
            && first.contains("Connection: keep-alive\r\n")
            && first.ends_with("}"),
        "{first}"
    );
    write!(
        s,
        "GET /health HTTP/1.1\r\nHost: q\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let second = read_until(&mut s, |t| t.ends_with("}"));
    assert!(second.starts_with("HTTP/1.1 200 OK\r\n") && second.contains("Connection: close\r\n"));
    let head = l.raw(b"HEAD /health HTTP/1.1\r\nHost: q\r\nConnection: close\r\n\r\n");
    assert!(
        head.contains("Content-Length: ") && head.ends_with("\r\n\r\n"),
        "HEAD has no body: {head:?}"
    );
    let r = l.raw(b"POST /rpc HTTP/1.1\r\nHost: q\r\nTransfer-Encoding: chunked\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 501 Not Implemented"), "{r}");
    let r = l.raw(b"POST /rpc HTTP/1.1\r\nHost: q\r\nContent-Length: 9999999\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 413 Payload Too Large"), "{r}");
    let r = l.raw(b"GET / HTTP/2.0\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 400 Bad Request"), "{r}");
    let r = l.raw(format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(20_000)).as_bytes());
    assert!(
        r.starts_with("HTTP/1.1 413 Payload Too Large"),
        "{}",
        &r[..40.min(r.len())]
    );
    // The query token works for GETs too, and every response names the server.
    let (s, heads, j) = l.req("GET", &format!("/room?token={t}"), None, &[]);
    assert_eq!(s, 200);
    assert_eq!(j.str("room").unwrap().len(), 12);
    assert!(
        heads
            .iter()
            .any(|(n, v)| n == "server" && v.starts_with("qroomd/0")),
        "{heads:?}"
    );
    assert!(heads
        .iter()
        .any(|(n, v)| n == "cache-control" && v == "no-store"));
    let r = l.raw(b"GET /health HTTP/1.1\r\nHost: q\r\n\r\n\x00\x01garbage\r\n\r\n");
    assert!(
        r.starts_with("HTTP/1.1 200 OK") && r.contains("HTTP/1.1 400 Bad Request"),
        "the first request is served; the junk is answered next"
    );
}

#[test]
fn the_server_stops_cleanly() {
    let mut l = lab(
        "stop",
        ApprovalPolicy::Off,
        Some("<!doctype html><p>room</p>"),
    );
    let (s, heads, j) = l.req("GET", "/", None, &[]);
    assert_eq!(s, 200);
    assert!(heads
        .iter()
        .any(|(n, v)| n == "content-type" && v.starts_with("text/html")));
    assert_eq!(j, Json::Null);
    let cfg = ServerConfig::default();
    assert_eq!(
        (cfg.max_connections, cfg.idle_timeout),
        (32, Duration::from_secs(20))
    );
    l.server.take().unwrap().join();
    let e = exchange(
        "127.0.0.1",
        l.port,
        "GET",
        "/health",
        &[],
        &[],
        Duration::from_millis(500),
    );
    assert!(e.is_err(), "nothing answers after stop: {e:?}");
}

#[test]
fn the_page_is_told_when_the_kernel_stops() {
    let l = lab("gone", ApprovalPolicy::Off, None);
    let t = l.owner();
    let mut c =
        WsClient::connect(("127.0.0.1", l.port), &format!("/room/ws?token={t}"), &[]).unwrap();
    let _ = c.recv().unwrap();
    assert!(l.kernel.shutdown());
    let mut seen = Vec::new();
    loop {
        match c.recv() {
            Ok(Message::Close(Some((code, why)))) => {
                assert_eq!((code, why.as_str()), (1000, "kernel gone"));
                break;
            }
            Ok(Message::Text(t)) => {
                seen.push(Json::parse(&t).unwrap().str("kind").unwrap().to_string())
            }
            Ok(m) => panic!("expected a close, got {m:?}"),
            Err(e) => panic!("the page must hear a close, not an error: {e}"),
        }
    }
    assert_eq!(
        seen,
        vec!["kernel.stop"],
        "the last event the page sees is the kernel's own stop"
    );
}

/// P1: per-event hashes on the wire. `/logs` and WebSocket event frames
/// carry each line's chain hash (`hash`) with its `seq`, so a page verifies
/// liveness by walking hashes it can check against the file — the shape the
/// JS chain walker (KAT'd against `qroomd logs`) consumes.
#[test]
fn the_wire_carries_chain_hashes_a_client_can_walk() {
    let l = lab("wirehash", ApprovalPolicy::Off, None);
    let t = l.owner();
    assert_eq!(l.post("/apps", &manifest("1.0.0"), Some(&auth(&t))).0, 200);
    assert_eq!(l.post("/apps/trial", "", Some(&auth(&t))).0, 200);
    assert_eq!(l.post("/apps/promote", "", Some(&auth(&t))).0, 200);
    // HTTP: every event object carries hash + seq; walk them independently.
    let (s, j) = l.get("/logs?since=0&limit=50", Some(&auth(&t)));
    assert_eq!(s, 200);
    let evs = j.get("result").unwrap().list("events").unwrap().to_vec();
    let text = std::fs::read_to_string(l.dir.join("events.log")).unwrap();
    let mut head = [0u8; 32];
    let mut n = 0usize;
    for line in text.lines() {
        let (body, _hex) = line.rsplit_once(' ').unwrap();
        head = qroom_core::log::hash_line(&head, body.as_bytes());
        let want = qroom_core::codec::hex_encode(&head);
        assert_eq!(
            evs[n].str("hash"),
            Some(want.as_str()),
            "log event {}",
            n + 1
        );
        assert_eq!(evs[n].uint("seq"), Some((n + 1) as u32));
        n += 1;
    }
    assert_eq!(
        n,
        evs.len(),
        "the wire window and the file cover the same lines"
    );
    assert!(n > 3, "the arc produced real events");
    // WebSocket: a mutation that appends arrives with the same shape, and
    // its hash is the last line's hash at that moment.
    let mut c =
        WsClient::connect(("127.0.0.1", l.port), &format!("/room/ws?token={t}"), &[]).unwrap();
    let Message::Text(_snap) = c.recv().unwrap() else {
        panic!("snapshot first")
    };
    c.send_text(r#"{"id":3,"action":"app.rollback","args":{"reason":"wire"}}"#)
        .unwrap();
    let Message::Text(rep) = c.recv().unwrap() else {
        panic!()
    };
    let rep = Json::parse(&rep).unwrap();
    assert_eq!(rep.bool("ok"), Some(true));
    let Message::Text(ev) = c.recv().unwrap() else {
        panic!("event frame")
    };
    let ev = Json::parse(&ev).unwrap();
    let text = std::fs::read_to_string(l.dir.join("events.log")).unwrap();
    let (body, _hex) = text.lines().last().unwrap().rsplit_once(' ').unwrap();
    let mut head = [0u8; 32];
    // Recompute the full chain to the new head and compare.
    for line in text.lines() {
        let (b, _) = line.rsplit_once(' ').unwrap();
        head = qroom_core::log::hash_line(&head, b.as_bytes());
    }
    assert_eq!(
        (ev.str("kind"), ev.uint("seq"), ev.str("hash")),
        (
            Some("deploy.rollback"),
            rep.uint("seq"),
            Some(qroom_core::codec::hex_encode(&head).as_str())
        ),
        "the frame proves which line it is"
    );
    assert!(
        body.contains("deploy.rollback"),
        "the last line is the rollback"
    );
}
