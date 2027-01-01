//! The LAN surface: HTTP routes and the room's WebSocket, bound to a
//! [`KernelHandle`]. The page is a view. Everything here translates between
//! the wire and kernel calls and owns no state of its own — so two pages, a
//! CLI and an MCP server all see the same room, and the log stays the only
//! record of what happened.
//!
//! Authentication is a bearer token from `POST /session`; WebSocket clients
//! may pass it as `?token=` because a browser cannot set headers on a
//! socket. `/health` is public and minimal; everything else needs a session.

use std::io::{self, BufRead, BufReader};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use qroom_core::json::Json;
use qroom_core::perm::Role;
use qroom_forge::forge::ForgeTask;
use qroom_forge::kernel::{KernelHandle, Receipt};

use crate::http::{read_request, write_response, Request, Response};
use crate::ws::{self, Message, Reader};

/// How the server is set up.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// The page served at `/` (a single HTML file, inline CSS and JS).
    pub page: Option<Arc<str>>,
    /// The `Server` header value.
    pub server_name: String,
    /// Connections served at once; beyond it, `503`.
    pub max_connections: usize,
    /// How long a keep-alive connection may sit idle.
    pub idle_timeout: Duration,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            page: None,
            server_name: format!("qroomd/{}", env!("CARGO_PKG_VERSION")),
            max_connections: 32,
            idle_timeout: Duration::from_secs(20),
        }
    }
}

/// A running server.
#[derive(Debug)]
pub struct ServerHandle {
    /// Where it listens.
    pub local_addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ServerHandle {
    /// Ask the server to stop; connections end at their next request.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Wait for the accept thread to finish (after [`stop`](Self::stop)).
    pub fn join(mut self) {
        self.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn err(status: u16, code: &str, message: &str) -> Response {
    Response::json(
        status,
        &Json::obj(vec![("code", Json::s(code)), ("message", Json::s(message))]),
    )
}

/// The session a request carries, or the `401` to answer with.
pub fn session_of(kernel: &KernelHandle, req: &Request) -> Result<u64, Response> {
    let token = req
        .header("authorization")
        .and_then(|a| a.strip_prefix("Bearer "))
        .map(str::trim)
        .or_else(|| req.query("token"))
        .filter(|t| !t.is_empty());
    let Some(token) = token else {
        return Err(err(
            401,
            "unauthenticated",
            "pair first (POST /session) and send the bearer token",
        ));
    };
    kernel.resolve(token).ok_or_else(|| {
        err(
            401,
            "unauthenticated",
            "that token belongs to no open session",
        )
    })
}

/// A receipt on the wire (the kernel's shape, which already carries `code`
/// and `message` at the top).
fn receipt_response(r: Receipt) -> Response {
    Response::json(r.http_status(), &r.to_json())
}

/// What a request resolved to.
pub enum Handled {
    /// Send this and go on.
    Respond(Response),
    /// Complete a WebSocket upgrade.
    Upgrade {
        /// The session that asked.
        sid: u64,
        /// What the client offered.
        up: ws::Upgrade,
    },
}

fn pair_status(code: &str) -> u16 {
    match code {
        "bad_code" => 401,
        "locked" => 429,
        "too_many" => 503,
        "io" | "kernel_gone" => 500,
        _ => 400,
    }
}

const METHODS: &str = "GET, HEAD, POST, DELETE, OPTIONS";

/// Route one request. Every branch ends in a kernel call or a response built
/// from the request alone; nothing here is remembered between requests.
pub fn route(kernel: &KernelHandle, req: &Request, cfg: &ServerConfig) -> Handled {
    let m = req.method.as_str();
    let p = req.path.as_str();
    match (m, p) {
        ("OPTIONS", _) => Handled::Respond(Response::status(204).with_header("Allow", METHODS)),
        ("GET" | "HEAD", "/health") => Handled::Respond(Response::json(
            200,
            &kernel.health().unwrap_or_else(|_| {
                Json::obj(vec![
                    ("ok", Json::Bool(false)),
                    ("code", Json::s("kernel_gone")),
                ])
            }),
        )),
        ("GET" | "HEAD", "/") => match &cfg.page {
            Some(html) => Handled::Respond(Response::html(200, html)),
            None => Handled::Respond(Response::json(200, &index())),
        },
        ("POST", "/session") => pair(kernel, req),
        ("DELETE", "/session") => match session_of(kernel, req) {
            Ok(sid) => Handled::Respond(receipt_response(kernel.call(
                "session.close",
                Json::Null,
                Some(sid),
            ))),
            Err(r) => Handled::Respond(r),
        },
        ("GET", "/room/ws") => match session_of(kernel, req) {
            Ok(sid) => match ws::upgrade(req) {
                Ok(up) => Handled::Upgrade { sid, up },
                Err(r) => Handled::Respond(r),
            },
            Err(r) => Handled::Respond(r),
        },
        _ if !known(p) => {
            Handled::Respond(err(404, "not_found", "no such endpoint; GET / lists them"))
        }
        _ if !allowed(p).split(", ").any(|x| x == m) => Handled::Respond(
            err(
                405,
                "method_not_allowed",
                &format!("{p} speaks {}", allowed(p)),
            )
            .with_header("Allow", allowed(p)),
        ),
        _ => {
            let Ok(sid) = session_of(kernel, req) else {
                return Handled::Respond(err(
                    401,
                    "unauthenticated",
                    "pair first (POST /session) and send the bearer token",
                ));
            };
            let call = |action: &str, args: Json| {
                Handled::Respond(receipt_response(kernel.call(action, args, Some(sid))))
            };
            match (m, p) {
                ("GET", "/capabilities") => call("board.profile", Json::Null),
                ("GET", "/room") => Handled::Respond(Response::json(
                    200,
                    &kernel.snapshot().unwrap_or(Json::Null),
                )),
                ("POST", "/rpc") => {
                    match req.json().map_err(|e| e.to_string()).and_then(|b| {
                        match b.str("action") {
                            Some(a) => Ok(a.to_string()),
                            None => Err("body needs {action, args?}".to_string()),
                        }
                    }) {
                        Ok(action) => {
                            let args = req
                                .json()
                                .ok()
                                .and_then(|b| b.get("args").cloned())
                                .unwrap_or(Json::Null);
                            call(&action, args)
                        }
                        Err(e) => Handled::Respond(err(400, "bad_request", &e)),
                    }
                }
                ("GET", "/logs") => {
                    let mut args = Json::obj(vec![]);
                    for k in ["since", "limit"] {
                        if let Some(v) = req.query(k).and_then(|v| v.parse::<u32>().ok()) {
                            args.set_in_place(k, Json::i(v as i64));
                        }
                    }
                    call("log.read", args)
                }
                ("GET", "/apps") => call("app.list", Json::Null),
                ("POST", "/apps") => match req.json() {
                    Ok(body) => call("app.install", body),
                    Err(e) => Handled::Respond(err(e.status(), "bad_request", &e.to_string())),
                },
                ("POST", "/apps/trial") => call("app.trial", Json::Null),
                ("POST", "/apps/promote") => call("app.promote", Json::Null),
                ("POST", "/apps/rollback") => {
                    call("app.rollback", req.json().unwrap_or(Json::Null))
                }
                ("GET", "/approvals") => call("approval.list", Json::Null),
                ("POST", x) if x.starts_with("/approvals/") => match (
                    x.rsplit('/').next(),
                    req.json().ok().and_then(|b| b.bool("approve")),
                ) {
                    (Some(id), Some(approve)) => match id.parse::<u64>() {
                        Ok(id) => call(
                            "approval.decide",
                            Json::obj(vec![
                                ("id", Json::i(id as i64)),
                                ("approve", Json::Bool(approve)),
                            ]),
                        ),
                        Err(_) => Handled::Respond(err(
                            400,
                            "bad_request",
                            "the approval id goes in the path: POST /approvals/{id}",
                        )),
                    },
                    _ => Handled::Respond(err(
                        400,
                        "bad_request",
                        "POST /approvals/{id} with {approve: true|false}",
                    )),
                },
                ("GET", "/vitals") => call("vitality.read", Json::Null),
                ("GET", "/mcu") => call("mcu.info", Json::Null),
                ("GET", "/actions") => Handled::Respond(Response::json(
                    200,
                    &kernel
                        .snapshot()
                        .ok()
                        .and_then(|s| s.get("actions").cloned())
                        .unwrap_or(Json::arr(vec![])),
                )),
                ("POST", "/forge") => match req
                    .json()
                    .map_err(|e| e.to_string())
                    .and_then(|b| ForgeTask::from_json(&b))
                {
                    Ok(task) => match kernel.forge(task, None, sid) {
                        Ok(t) => Handled::Respond(Response::json(200, &t.to_json())),
                        Err(r) => Handled::Respond(receipt_response(r)),
                    },
                    Err(e) => Handled::Respond(err(400, "bad_request", &e)),
                },
                _ => Handled::Respond(err(405, "method_not_allowed", "not here")),
            }
        }
    }
}

fn index() -> Json {
    Json::obj(vec![
        ("room", Json::s("")),
        (
            "endpoints",
            Json::arr(
                [
                    "GET /health",
                    "GET /capabilities",
                    "POST /session",
                    "DELETE /session",
                    "GET /room",
                    "GET /room/ws",
                    "POST /rpc",
                    "GET /logs",
                    "GET /apps",
                    "POST /apps",
                    "POST /apps/trial",
                    "POST /apps/promote",
                    "POST /apps/rollback",
                    "GET /approvals",
                    "POST /approvals/{id}",
                    "GET /vitals",
                    "GET /mcu",
                    "GET /actions",
                    "POST /forge",
                ]
                .iter()
                .map(|s| Json::s(*s))
                .collect(),
            ),
        ),
    ])
}

fn pair(kernel: &KernelHandle, req: &Request) -> Handled {
    let body = match req.json() {
        Ok(b) => b,
        Err(e) => return Handled::Respond(err(e.status(), "bad_request", &e.to_string())),
    };
    let Some(code) = body.str("code").filter(|c| !c.is_empty()) else {
        return Handled::Respond(err(
            400,
            "bad_request",
            "body needs {code, role?, name?, want?}",
        ));
    };
    let role = body
        .str("role")
        .and_then(Role::parse)
        .unwrap_or(Role::Client);
    let name = body.str("name").unwrap_or("client");
    let want: Option<Vec<&str>> = match body.get("want") {
        None | Some(Json::Null) => None,
        Some(w) => match w.as_arr() {
            Some(a) => Some(a.iter().filter_map(|x| x.as_str()).collect()),
            None => {
                return Handled::Respond(err(
                    400,
                    "bad_request",
                    "want must be an array of permission names",
                ))
            }
        },
    };
    match kernel.pair(code, role, name, want) {
        Ok((p, _)) => Handled::Respond(Response::json(
            201,
            &Json::obj(vec![
                ("session", p.session.to_json()),
                ("token", Json::s(p.token)),
            ]),
        )),
        Err((code, message)) => {
            let mut r = err(pair_status(code), code, &message);
            if code == "locked" {
                r = r.with_header("Retry-After", "10");
            }
            Handled::Respond(r)
        }
    }
}

/// The paths the server knows, beyond the ones handled before authentication.
fn known(p: &str) -> bool {
    p == "/"
        || p == "/health"
        || CONST_PATHS.contains(&p)
        || (p.starts_with("/approvals/") && p.len() > "/approvals/".len())
}

const CONST_PATHS: &[&str] = &[
    "/capabilities",
    "/room",
    "/logs",
    "/apps",
    "/apps/trial",
    "/apps/promote",
    "/apps/rollback",
    "/approvals",
    "/vitals",
    "/mcu",
    "/actions",
    "/forge",
    "/rpc",
];

/// The methods a path speaks, for `Allow` and for `405`s.
fn allowed(p: &str) -> &'static str {
    match p {
        "/" | "/health" => "GET, HEAD, OPTIONS",
        "/room" | "/capabilities" | "/logs" | "/approvals" | "/vitals" | "/mcu" | "/actions"
        | "/room/ws" => "GET, OPTIONS",
        "/apps" => "GET, POST, OPTIONS",
        "/session" => "POST, DELETE, OPTIONS",
        _ => "POST, OPTIONS",
    }
}

/// Serve `kernel` on `listener` until the handle is dropped.
pub fn serve(
    listener: TcpListener,
    kernel: KernelHandle,
    cfg: ServerConfig,
) -> io::Result<ServerHandle> {
    let local_addr = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let stop = Arc::new(AtomicBool::new(false));
    let live = Arc::new(AtomicUsize::new(0));
    let (stop2, live2, cfg2, kernel2) = (stop.clone(), live.clone(), Arc::new(cfg), kernel.clone());
    let thread = std::thread::Builder::new()
        .name("qroom-http".into())
        .spawn(move || loop {
            if stop2.load(Ordering::SeqCst) {
                break;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    if live2.load(Ordering::SeqCst) >= cfg2.max_connections {
                        let mut s = stream;
                        let _ = write_response(
                            &mut s,
                            &err(503, "busy", "too many connections"),
                            false,
                            false,
                        );
                        continue;
                    }
                    live2.fetch_add(1, Ordering::SeqCst);
                    let (st, lv, cf, kn) =
                        (stop2.clone(), live2.clone(), cfg2.clone(), kernel2.clone());
                    let _ =
                        std::thread::Builder::new()
                            .name("qroom-conn".into())
                            .spawn(move || {
                                let _ = connection(stream, kn, cf, st);
                                lv.fetch_sub(1, Ordering::SeqCst);
                            });
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        })
        .map_err(|e| io::Error::new(e.kind(), format!("cannot start the HTTP thread: {e}")))?;
    Ok(ServerHandle {
        local_addr,
        stop,
        thread: Some(thread),
    })
}

fn connection(
    stream: TcpStream,
    kernel: KernelHandle,
    cfg: Arc<ServerConfig>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    stream.set_read_timeout(Some(cfg.idle_timeout))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    stream.set_nodelay(true).ok();
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let req = match read_request(&mut reader) {
            Ok(Some(r)) => r,
            Ok(None) => return Ok(()),
            Err(e) if e.is_idle() => return Ok(()),
            Err(e) => {
                let body = Json::obj(vec![
                    ("code", Json::s("bad_request")),
                    ("message", Json::s(e.to_string())),
                ]);
                let _ = write_response(
                    &mut writer,
                    &Response::json(e.status(), &body).with_header("Server", &cfg.server_name),
                    false,
                    false,
                );
                return Ok(());
            }
        };
        let head_only = req.method == "HEAD";
        match route(&kernel, &req, &cfg) {
            Handled::Upgrade { sid, up } => {
                if write_response(&mut writer, &ws::handshake(&up), true, false).is_err() {
                    return Ok(());
                }
                return ws_session(reader, writer, kernel, sid, stop);
            }
            Handled::Respond(mut resp) => {
                let keep = !req.wants_close();
                resp.headers
                    .push(("Server".into(), cfg.server_name.clone()));
                write_response(&mut writer, &resp, keep, head_only)?;
                if !keep {
                    return Ok(());
                }
            }
        }
    }
}

/// Whether a frame is waiting to be read.
#[derive(Debug, PartialEq, Eq)]
enum Peek {
    /// Bytes are there: read a whole frame from the stream.
    Frame,
    /// Nothing yet.
    Idle,
    /// The peer closed, or sent something unusable.
    Closed,
    /// The frame did not arrive whole before the read timed out.
    Torn,
}

/// A WebSocket session: a snapshot, then every event; calls in, receipts out.
pub fn ws_session(
    mut reader: BufReader<TcpStream>,
    mut writer: TcpStream,
    kernel: KernelHandle,
    sid: u64,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let (sub, rx, snap) = kernel
        .subscribe()
        .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "kernel_gone"))?;
    let result = run_ws(&mut reader, &mut writer, &kernel, &rx, sid, &stop, snap);
    kernel.unsubscribe(sub);
    result
}

fn run_ws(
    reader: &mut BufReader<TcpStream>,
    writer: &mut TcpStream,
    kernel: &KernelHandle,
    rx: &std::sync::mpsc::Receiver<Json>,
    sid: u64,
    stop: &AtomicBool,
    snap: Json,
) -> io::Result<()> {
    let out =
        |w: &mut TcpStream, text: &str| ws::write_frame(w, ws::OP_TEXT, text.as_bytes(), false);
    out(writer, &snap.to_string())?;
    // The read timeout is the idle poll: it only ever hits between frames,
    // because a frame that has begun is read whole (or the socket is closed).
    reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(200)))?;
    let mut r = Reader::new();
    let mut ping_at = Instant::now() + Duration::from_secs(20);
    loop {
        if stop.load(Ordering::SeqCst) {
            return ws::write_close(writer, ws::close::NORMAL, "server stopping", false);
        }
        let peek = match reader.fill_buf() {
            Ok([]) => Peek::Closed,
            Ok(_) => Peek::Frame,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Peek::Idle
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Peek::Closed,
            Err(_) => Peek::Torn,
        };
        if peek == Peek::Frame {
            let mut ponger = writer.try_clone()?;
            let got = r.read(reader, true, |op, p| {
                if op == ws::OP_PING {
                    let _ = ws::write_frame(&mut ponger, ws::OP_PONG, p, false);
                }
            });
            match got {
                Ok(Ok(Message::Text(t))) => match call_text(kernel, &t, sid) {
                    Ok(reply) => {
                        if out(writer, &reply).is_err() {
                            return Ok(());
                        }
                    }
                    Err((code, why)) => return ws::write_close(writer, code, &why, false),
                },
                Ok(Ok(Message::Binary(_))) => {
                    return ws::write_close(
                        writer,
                        ws::close::PROTOCOL,
                        "binary frames are not spoken here",
                        false,
                    )
                }
                Ok(Ok(Message::Close(_))) => {
                    return ws::write_close(writer, ws::close::NORMAL, "bye", false)
                }
                Ok(Err(code)) => return ws::write_close(writer, code, "protocol", false),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return ws::write_close(
                        writer,
                        ws::close::PROTOCOL,
                        "a frame must arrive whole",
                        false,
                    )
                }
                Err(e) => return Err(e),
            }
        } else if peek == Peek::Torn {
            return ws::write_close(writer, ws::close::NORMAL, "bye", false);
        }
        // Events out, until the channel is empty.
        let mut gone = false;
        loop {
            match rx.try_recv() {
                Ok(ev) => {
                    if out(writer, &ev.to_string()).is_err() {
                        return Ok(());
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    gone = true;
                    break;
                }
            }
        }
        if gone {
            return ws::write_close(writer, ws::close::NORMAL, "kernel gone", false);
        }
        if Instant::now() >= ping_at {
            if ws::write_frame(writer, ws::OP_PING, b"hb", false).is_err() {
                return Ok(());
            }
            ping_at = Instant::now() + Duration::from_secs(20);
        }
        if peek == Peek::Idle {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// One text frame in: `{"id": 7, "action": "hal.read", "args": {"pin": "D2"}}`.
/// One text frame out: the receipt with the `id` copied in.
fn call_text(kernel: &KernelHandle, text: &str, sid: u64) -> Result<String, (u16, String)> {
    let v = Json::parse(text).map_err(|e| (ws::close::BAD_TEXT, format!("not JSON: {e}")))?;
    let action = v
        .str("action")
        .ok_or((ws::close::PROTOCOL, "action is missing".into()))?
        .to_string();
    let args = v.get("args").cloned().unwrap_or(Json::Null);
    let r = kernel.call(&action, args, Some(sid));
    let mut j = r.to_json();
    if let Some(id) = v.get("id") {
        j.set_in_place("id", id.clone());
    }
    Ok(j.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_status_maps_codes() {
        assert_eq!(
            (
                pair_status("bad_code"),
                pair_status("locked"),
                pair_status("too_many"),
                pair_status("io"),
                pair_status("bad_name")
            ),
            (401, 429, 503, 500, 400)
        );
        assert!(
            known("/apps") && known("/approvals/3") && !known("/approvals/") && !known("/nope")
        );
        let e = err(404, "not_found", "x");
        assert_eq!(e.status, 404);
    }
}
