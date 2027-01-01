//! The binary, end to end: the daemon on a simulated board, the CLI against
//! it, MCP over stdio, and a forge run through a canned model server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use qroom_core::json::Json;

fn qroomd() -> Command {
    Command::new(env!("CARGO_BIN_EXE_qroomd"))
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("qroomd-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn run(args: &[&str]) -> (bool, String, String) {
    let out = qroomd().args(args).output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

struct Daemon {
    child: Child,
    port: u16,
    dir: PathBuf,
    code: String,
    banner: Json,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.stdin.take();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn start(tag: &str, approval: &str, extra: &[&str]) -> Daemon {
    let dir = tmp(tag);
    let mut child = qroomd()
        .args([
            "serve",
            "--sim",
            "uno-q",
            "--listen",
            "127.0.0.1:0",
            "--approval",
            approval,
            "--until-stdin-close",
            "--state",
        ])
        .arg(&dir)
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let banner =
        Json::parse(line.trim()).unwrap_or_else(|e| panic!("banner is not JSON ({e}): {line}"));
    let listen = banner.str("listen").unwrap().to_string();
    let port: u16 = listen.rsplit(':').next().unwrap().parse().unwrap();
    let code = banner.str("pairing_code").unwrap().to_string();
    Daemon {
        child,
        port,
        dir,
        code,
        banner,
    }
}

/// A zoo room: one hardware piece, one daemon, one state directory.
fn start_zoo(tag: &str, profile: &str, approval: &str) -> Daemon {
    let dir = tmp(tag);
    let mut child = qroomd()
        .args([
            "serve",
            "--sim-profile",
            profile,
            "--listen",
            "127.0.0.1:0",
            "--approval",
            approval,
            "--until-stdin-close",
            "--state",
        ])
        .arg(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let banner =
        Json::parse(line.trim()).unwrap_or_else(|e| panic!("banner is not JSON ({e}): {line}"));
    let listen = banner.str("listen").unwrap().to_string();
    let port: u16 = listen.rsplit(':').next().unwrap().parse().unwrap();
    let code = banner.str("pairing_code").unwrap().to_string();
    Daemon {
        child,
        port,
        dir,
        code,
        banner,
    }
}

impl Daemon {
    fn http(&self, method: &str, path: &str, body: &str, token: Option<&str>) -> (u16, Json) {
        let bearer = token.map(|t| format!("Bearer {t}"));
        let headers: Vec<(&str, &str)> = bearer
            .as_deref()
            .map(|b| vec![("Authorization", b)])
            .unwrap_or_default();
        let (status, _, out) = qroom_net::http::exchange(
            "127.0.0.1",
            self.port,
            method,
            path,
            &headers,
            body.as_bytes(),
            Duration::from_secs(10),
        )
        .unwrap();
        (
            status,
            Json::parse(&String::from_utf8_lossy(&out)).unwrap_or(Json::Null),
        )
    }

    /// Pair with the code on record right now (it rotates with every pairing).
    fn pair(&self, role: &str, want: Option<&str>) -> String {
        let (ok, code, _) = run(&["--state", self.dir.to_str().unwrap(), "pair"]);
        assert!(ok);
        let want = want.map(|w| format!(",\"want\":{w}")).unwrap_or_default();
        let (s, j) = self.http(
            "POST",
            "/session",
            &format!(
                "{{\"code\":\"{}\",\"role\":\"{role}\",\"name\":\"cli\"{want}}}",
                code.trim()
            ),
            None,
        );
        assert_eq!(s, 201, "{j}");
        j.str("token").unwrap().to_string()
    }

    fn install_ship(&self, token: &str) {
        let (s, j) = self.http("POST", "/apps", MANIFEST, Some(token));
        assert_eq!(s, 200, "{j}");
        let (s, j) = self.http("POST", "/apps/trial", "", Some(token));
        assert_eq!(
            (s, j.get("result").unwrap().bool("pass")),
            (200, Some(true)),
            "{j}"
        );
        let (s, j) = self.http("POST", "/apps/promote", "", Some(token));
        assert_eq!(s, 200, "{j}");
    }

    fn room(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

const MANIFEST: &str = r#"{"manifest":{"app":"blink","version":"1.0.0","title":"Blink","components":["mcu"],"needs":["rtos_sketch","gpio_read","gpio_write"],"flash_kb":4,"ram_mb":0,"storage_mb":1,
"health":{"settle_ms":100,"heartbeat_ms":500,"watchdog_ms":5000,"tests":[{"name":"button","steps":[{"set":{"pin":"D2","level":"high"}},{"expect":{"pin":"LED","level":"high","within_ms":300}}]}]}},
"sketch":{"name":"button-led","tick_ms":20,"inputs":[{"name":"btn","digital":{"pin":"D2"}}],"rules":[{"id":"on","when":{"input":"btn","op":"==","value":1},"then":[{"set":{"pin":"LED","level":"high"}}],"else":[{"set":{"pin":"LED","level":"low"}}]}]}}"#;

fn parse(out: &str) -> Json {
    Json::parse(out).unwrap()
}

#[test]
fn version_help_probe_and_misuse() {
    let (ok, out, _) = run(&["version"]);
    assert!(ok && out.trim() == format!("qroomd {}", env!("CARGO_PKG_VERSION")));
    let (ok, out, _) = run(&["help"]);
    assert!(ok && out.contains("serve") && out.contains("discover") && out.contains("--approval"));
    let (ok, out, _) = run(&["--help"]);
    assert!(ok && out.contains("usage: qroomd"));
    let (ok, out, _) = run(&["probe", "--sim", "ventuno-q"]);
    assert!(ok, "{out}");
    let p = parse(&out);
    assert_eq!(p.str("model"), Some("ventuno-q"));
    assert_eq!(p.str("source"), Some("sim"));
    assert!(p
        .get("mcu")
        .unwrap()
        .str("name")
        .unwrap()
        .to_uppercase()
        .contains("STM32"));
    let (ok, out, _) = run(&["probe", "--sim", "due-q"]);
    assert!(!ok && out.is_empty());
    let (ok, out, err) = run(&["probe"]);
    assert!(ok, "probing a dev machine still yields a profile: {err}");
    let p = parse(&out);
    assert!(p.get("model").is_some() && p.get("caps").is_some());
    let (ok, _, err) = run(&["nope"]);
    assert!(!ok && err.contains("no command \"nope\"") && err.contains("usage: qroomd"));
    let (ok, _, err) = run(&["serve", "--approval", "maybe"]);
    assert!(!ok && err.contains("required or off"));
    let (ok, _, err) = run(&["logs", "--state", "/nonexistent-qroom-dir"]);
    assert!(!ok && err.contains("events.log"));
    let (ok, _, err) = run(&["rpc", "app.list"]);
    assert!(!ok && err.contains("QROOM_ROOM"));
    let (ok, _, err) = run(&["pair", "--state", "/nonexistent-qroom-dir"]);
    assert!(!ok && err.contains("no pairing code"));
}

#[test]
fn the_zoo_boots_stages_and_the_tape_reads() {
    let mut d = start_zoo("zoo-gantry", "gantry-estop", "required");
    assert_eq!(d.banner.str("profile"), Some("gantry-estop"));
    assert!(d.banner.str("sim").unwrap().starts_with("SIMULATION"));
    assert_eq!(d.banner.str("mcu_plane"), Some("simulator"));
    assert_eq!(d.banner.str("observation"), Some("observations.jsonl"));
    let (s, h) = d.http("GET", "/health", "", None);
    assert_eq!((s, h.str("profile")), (200, Some("gantry-estop")));
    let owner = d.pair("owner", None);
    let client = d.pair("client", Some(r#"["read","operate","logs"]"#));
    // estop is never gated: a client stops the winch with no approval.
    let (s, j) = d.http(
        "POST",
        "/rpc",
        r#"{"action":"pipeline.stage","args":{"stage":"estop","ops":[{"pin":"W_PWM","duty":0},{"pin":"W_DIR","level":"low"}]}}"#,
        Some(&client),
    );
    assert_eq!((s, j.bool("ok")), (200, Some(true)), "{j}");
    // While latched, a gated stage refuses before any approval.
    let (s, j) = d.http(
        "POST",
        "/rpc",
        r#"{"action":"pipeline.stage","args":{"stage":"raise","ops":[]}}"#,
        Some(&client),
    );
    assert_eq!((s, j.str("code")), (400, Some("latched")), "{j}");
    // And the room's snapshot carries the profile and the latch.
    let (s, j) = d.http("GET", "/room", "", Some(&owner));
    let prof = j.get("profile").cloned().unwrap_or_else(|| panic!("{j}"));
    assert_eq!(
        (s, prof.str("id"), prof.bool("latched")),
        (200, Some("gantry-estop"), Some(true))
    );
    // The tape: frames printed by the CLI, chain verified.
    let (ok, out, _) = run(&["--state", d.dir.to_str().unwrap(), "logs", "--observations"]);
    assert!(ok, "{out}");
    assert!(
        out.lines().any(|l| l.contains("\"kind\":\"obs.frame\"")),
        "{out}"
    );
    assert!(out.contains("\"trigger\":\"stage\"") && out.contains("\"stage\":\"estop\""));
    // Stop the daemon, tamper one frame byte, and the CLI says so with exit 1.
    drop(d.child.stdin.take());
    let _ = d.child.wait();
    let path = d.dir.join("observations.jsonl");
    let mut bytes = std::fs::read(&path).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] = if bytes[mid] == b'0' { b'1' } else { b'0' };
    std::fs::write(&path, &bytes).unwrap();
    let (ok, _, err) = run(&["--state", d.dir.to_str().unwrap(), "logs", "--observations"]);
    assert!(!ok && err.contains("chain breaks"), "{err}");
}

#[test]
fn probe_prints_a_zoo_profile_as_data() {
    let (ok, out, _) = run(&["probe", "--sim-profile", "arm-6dof"]);
    assert!(ok, "{out}");
    let p = parse(&out);
    assert_eq!(
        (p.str("schema"), p.str("id")),
        (Some("qroom-sim-profile/v0"), Some("arm-6dof"))
    );
    assert!(out.contains("\"pipeline\"") && out.contains("approach") && out.contains("SIMULATION"));
    let (ok, _, err) = run(&["probe", "--sim-profile", "quadruped"]);
    assert!(!ok && err.contains("quadruped"), "{err}");
}

#[test]
fn the_daemon_the_cli_and_the_page() {
    let d = start("daemon", "off", &["--no-mdns"]);
    let b = &d.banner;
    assert_eq!(b.str("room").unwrap().len(), 12);
    assert_eq!(
        (
            b.str("board"),
            b.str("board_source"),
            b.str("mcu_plane"),
            b.str("approval"),
            b.str("pairing_code"),
            b.str("mdns"),
            b.get("shell")
        ),
        (
            Some("uno-q"),
            Some("sim"),
            Some("simulator"),
            Some("off"),
            Some(d.code.as_str()),
            Some("off"),
            Some(&Json::Bool(false))
        )
    );
    assert_eq!(
        d.code.len(),
        6,
        "the pairing code is shown once, where the daemon starts"
    );
    let (s, h) = d.http("GET", "/health", "", None);
    assert_eq!(
        (s, h.bool("ok"), h.str("model"), h.str("mcu")),
        (200, Some(true), Some("uno-q"), Some("running"))
    );
    let (status, heads, body) = qroom_net::http::exchange(
        "127.0.0.1",
        d.port,
        "GET",
        "/",
        &[],
        &[],
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(status, 200);
    assert!(heads
        .iter()
        .any(|(n, v)| n == "content-type" && v.starts_with("text/html")));
    let page = String::from_utf8_lossy(&body).into_owned();
    assert!(
        page.contains("WebSocket(")
            && page.contains("/room/ws?token=")
            && !page.contains("src=\"")
            && !page.contains("<link"),
        "the page is one self-contained file"
    );
    let t = d.pair("owner", None);
    d.install_ship(&t);
    // `pair` and `logs` read the state directory; the rest talk to the daemon.
    let (ok, out, _) = run(&["--state", d.dir.to_str().unwrap(), "pair"]);
    assert!(
        ok && out.trim().len() == 6 && out.trim() != d.code,
        "the code rotated when the owner paired"
    );
    let (ok, out, _) = run(&["--state", d.dir.to_str().unwrap(), "logs"]);
    assert!(
        ok && out.contains("deploy.promote.commit") && out.contains("\"room\""),
        "{out}"
    );
    let (ok, out, _) = run(&["--state", d.dir.to_str().unwrap(), "logs", "--since", "999"]);
    assert!(!ok && out.is_empty());
    let (ok, out, _) = run(&[
        "--state",
        d.dir.to_str().unwrap(),
        "logs",
        "--since",
        "2",
        "--limit",
        "1",
    ]);
    assert!(ok && out.lines().count() == 1 && out.contains("\"seq\":2"));
    let room = d.room();
    let (ok, out, err) = run(&["--room", &room, "--token", &t, "rpc", "app.list"]);
    assert!(ok, "{err}");
    let r = parse(&out);
    assert_eq!(
        (
            r.bool("ok"),
            r.get("result")
                .unwrap()
                .get("active")
                .unwrap()
                .str("version")
        ),
        (Some(true), Some("1.0.0"))
    );
    let (ok, out, _) = run(&["--room", &room, "--token", &t, "apps"]);
    assert!(
        ok && out.contains("blink 1.0.0 @ a") && out.contains("installed: blink 1.0.0 [active]"),
        "{out}"
    );
    let (ok, out, _) = run(&["--room", &room, "--token", &t, "whoami"]);
    assert!(ok && parse(&out).get("result").unwrap().str("role") == Some("owner"));
    let (ok, out, _) = run(&[
        "--room", &room, "--token", &t, "rollback", "--reason", "hot",
    ]);
    assert!(ok && parse(&out).get("result").unwrap().str("reason") == Some("hot"));
    let (ok, out, _) = run(&["--room", &room, "--token", &t, "promote"]);
    assert!(
        !ok && parse(&out).str("code") == Some("nothing_staged"),
        "a refusal is a receipt and exit 1"
    );
    let (ok, _, err) = run(&["--room", &room, "--token", "not-a-token", "rpc", "app.list"]);
    assert!(!ok && err.contains("opens no session"));
    let (ok, _, err) = run(&["--room", "http://127.0.0.1:1", "--token", "t", "apps"]);
    assert!(!ok && err.contains("cannot reach"));
    let (ok, _, err) = run(&["--room", "https://x", "--token", "t", "apps"]);
    assert!(!ok && err.contains("http://"));
    let file = d.dir.join("app.json");
    std::fs::write(&file, MANIFEST).unwrap();
    let (ok, out, _) = run(&[
        "--room",
        &room,
        "--token",
        &t,
        "install",
        file.to_str().unwrap(),
    ]);
    assert!(ok && parse(&out).bool("ok") == Some(true), "{out}");
    let (ok, out, _) = run(&["--room", &room, "--token", &t, "trial"]);
    assert!(ok && parse(&out).get("result").unwrap().bool("pass") == Some(true));
    let task = d.dir.join("task.json");
    std::fs::write(&task, r#"{"app":"blink","version":"9.0.0","title":"B","brief":"on when pressed","ram_mb":0,"storage_mb":1,"flash_kb":4,"health":{"settle_ms":100,"heartbeat_ms":500,"watchdog_ms":5000,"tests":[{"name":"t","steps":[{"set":{"pin":"D2","level":"high"}}]}]}}"#).unwrap();
    let (ok, out, _) = run(&[
        "--room",
        &room,
        "--token",
        &t,
        "forge",
        task.to_str().unwrap(),
    ]);
    assert!(
        !ok && parse(&out).str("code") == Some("no_model"),
        "no model configured: {out}"
    );
    let (ok, _, err) = run(&[
        "--room",
        &room,
        "--token",
        &t,
        "forge",
        "/nonexistent-task.json",
    ]);
    assert!(!ok && err.contains("/nonexistent-task.json"));
    // MCP over stdio, against the running daemon.
    let mut mcp = qroomd()
        .args(["--room", &room, "--token", &t, "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\nnot json\n{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"board_profile\"}}\n{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"app_stage\",\"arguments\":{}}}\n";
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let mut stdout = mcp.stdout.take().unwrap();
    let mut raw = Vec::new();
    stdout.read_to_end(&mut raw).unwrap();
    assert!(mcp.wait().unwrap().success());
    let lines: Vec<Json> = String::from_utf8_lossy(&raw).lines().map(parse).collect();
    assert_eq!(
        lines.len(),
        5,
        "four answers and one parse error; the notification gets none"
    );
    assert_eq!(
        lines[0].get("result").unwrap().str("protocolVersion"),
        Some(qroom_mcp::server::PROTOCOL)
    );
    assert_eq!(
        lines[1].get("result").unwrap().list("tools").unwrap().len(),
        18
    );
    assert_eq!(lines[2].get("error").unwrap().int("code"), Some(-32700));
    let t3 = &lines[3].get("result").unwrap();
    assert_eq!(
        (
            t3.bool("isError"),
            t3.list("content").unwrap()[0]
                .str("text")
                .unwrap()
                .contains("uno-q")
        ),
        (Some(false), true)
    );
    let t4 = &lines[4].get("result").unwrap();
    assert_eq!(
        t4.bool("isError"),
        Some(true),
        "bad args: a refusal, not a crash"
    );
    let (ok, _, err) = run(&["--room", &room, "--token", &t, "mcp", "--help"]);
    assert!(ok && err.is_empty());
}

#[test]
fn approvals_required_and_mdns_on() {
    let d = start("approve", "required", &["--instance", "qroom-test-cli"]);
    let mdns = d.banner.str("mdns");
    assert!(
        mdns == Some("listen+announce") || mdns == Some("announce"),
        "mdns mode was {mdns:?}"
    );
    let owner = d.pair("owner", None);
    let agent = d.pair("agent", Some(r#"["read","stage","promote"]"#));
    let (s, j) = d.http("POST", "/apps", MANIFEST, Some(&agent));
    assert_eq!(s, 200, "{j}");
    let (s, j) = d.http("POST", "/apps/trial", "", Some(&agent));
    assert_eq!(
        (s, j.str("code"), j.uint("approval_required").is_some()),
        (202, Some("approval_required"), true)
    );
    let id = j.uint("approval_required").unwrap();
    let room = d.room();
    let (ok, out, _) = run(&[
        "--room",
        &room,
        "--token",
        &owner,
        "rpc",
        "approval.decide",
        &format!("{{\"id\":{id},\"approve\":true}}"),
    ]);
    assert!(ok && parse(&out).bool("ok") == Some(true), "{out}");
    let (s, j) = d.http("POST", "/apps/trial", "", Some(&agent));
    assert_eq!(
        (s, j.bool("ok"), j.get("result").unwrap().bool("pass")),
        (200, Some(true), Some(true)),
        "through the gate: the trial runs"
    );
    let (ok, _, _) = run(&["discover", "--seconds", "1"]);
    let _ = ok;
    let (ok, _, err) = run(&[
        "serve",
        "--ram",
        "many",
        "--until-stdin-close",
        "--state",
        d.dir.to_str().unwrap(),
    ]);
    assert!(!ok && err.contains("--ram must be a number"), "{err}");
}

/// A canned OpenAI-compatible server: one reply per call, then it answers `ok`.
fn canned_model(replies: Vec<String>) -> (u16, std::thread::JoinHandle<()>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let t = std::thread::spawn(move || {
        for reply in replies {
            let (s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut head = String::new();
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                head.push_str(&line);
            }
            let len: usize = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().to_string())
                })
                .unwrap()
                .parse()
                .unwrap();
            let mut body = vec![0u8; len];
            r.read_exact(&mut body).unwrap();
            assert!(
                String::from_utf8_lossy(&body).contains("\"role\":\"system\""),
                "the system prompt is sent"
            );
            let content = Json::obj(vec![(
                "choices",
                Json::arr(vec![Json::obj(vec![(
                    "message",
                    Json::obj(vec![("content", Json::s(reply))]),
                )])]),
            )])
            .to_string();
            let mut s = s;
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{content}", content.len()).unwrap();
        }
    });
    (port, t)
}

#[test]
fn forge_runs_through_the_daemon_and_a_model() {
    let (mport, server) = canned_model(vec!["sure".to_string(), "Plan: read the button, drive the LED.".to_string(), r#"{"needs":["rtos_sketch","gpio_read","gpio_write"],"sketch":{"name":"button-led","tick_ms":20,"inputs":[{"name":"btn","digital":{"pin":"D2"}}],"rules":[{"id":"on","when":{"input":"btn","op":"==","value":1},"then":[{"set":{"pin":"LED","level":"high"}}],"else":[{"set":{"pin":"LED","level":"low"}}]}]}}"#.to_string()]);
    let d = start(
        "forge",
        "off",
        &[
            "--no-mdns",
            "--model",
            &format!("tiny=http://127.0.0.1:{mport}/v1/chat/completions"),
        ],
    );
    let t = d.pair("owner", None);
    let (s, j) = d.http(
        "POST",
        "/rpc",
        r#"{"action":"model.infer","args":{"system":"s","user":"u"}}"#,
        Some(&t),
    );
    let res = j.get("result").unwrap_or_else(|| panic!("{j}"));
    assert_eq!(
        (s, j.bool("ok"), res.str("model"), res.str("text")),
        (200, Some(true), Some("tiny"), Some("sure"))
    );
    let task = d.dir.join("task.json");
    std::fs::write(&task, r#"{"app":"blink","version":"7.0.0","title":"Blink","brief":"The LED follows the button.","ram_mb":0,"storage_mb":1,"flash_kb":4,
      "health":{"settle_ms":100,"heartbeat_ms":500,"watchdog_ms":5000,"tests":[{"name":"button","steps":[{"set":{"pin":"D2","level":"high"}},{"expect":{"pin":"LED","level":"high","within_ms":300}}]}]}}"#).unwrap();
    let room = d.room();
    let (ok, out, err) = run(&[
        "--room",
        &room,
        "--token",
        &t,
        "forge",
        task.to_str().unwrap(),
    ]);
    assert!(ok, "{err}");
    let trace = parse(&out);
    assert_eq!(
        (
            trace.str("outcome"),
            trace.int("attempts"),
            trace.str("model")
        ),
        (Some("promoted"), Some(1), Some("tiny"))
    );
    assert_eq!(trace.str("tag"), Some("gpio_read+gpio_write+rtos_sketch"));
    server.join().unwrap();
    let (_, j) = d.http("GET", "/apps", "", Some(&t));
    assert_eq!(
        j.get("result")
            .unwrap()
            .get("active")
            .unwrap()
            .str("version"),
        Some("7.0.0")
    );
    let (ok, out, _) = run(&["--state", d.dir.to_str().unwrap(), "logs"]);
    assert!(
        ok && out.contains("forge.trace") && out.contains("\"outcome\":\"promoted\""),
        "{out}"
    );
    let trace = out.lines().find(|l| l.contains("forge.trace")).unwrap();
    assert!(
        !trace.contains("uno-q") && trace.contains("gpio_read+gpio_write+rtos_sketch"),
        "traces are tagged by capability, never by board: {trace}"
    );
}
