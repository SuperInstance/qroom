//! The MCP server: tools that are kernel actions, dispatched over JSON-RPC.

use std::io::{self, BufRead, Write};

use qroom_core::json::Json;

use crate::client::KernelClient;

/// The protocol version this server speaks.
pub const PROTOCOL: &str = "2024-11-05";
/// The server's name, for `initialize`.
pub const NAME: &str = "qroom-mcp";
/// Most bytes of one line of input.
pub const MAX_LINE: usize = 256 * 1024;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// One tool: a kernel action with a name and a schema.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    /// Tool name.
    pub name: &'static str,
    /// What it does, including what it will refuse.
    pub description: &'static str,
    /// JSON Schema for the arguments.
    pub schema: Json,
    /// The kernel action it calls.
    pub action: &'static str,
}

fn schema(props: Vec<(&str, Json)>, required: &[&str]) -> Json {
    Json::obj(vec![
        ("type", Json::s("object")),
        ("properties", Json::obj(props)),
        (
            "required",
            Json::arr(required.iter().map(|r| Json::s(*r)).collect()),
        ),
        ("additionalProperties", Json::Bool(false)),
    ])
}

fn s(desc: &str) -> Json {
    Json::obj(vec![
        ("type", Json::s("string")),
        ("description", Json::s(desc)),
    ])
}

/// Every tool, in listing order.
pub fn tools() -> Vec<Tool> {
    vec![
        Tool { name: "board_profile", description: "The board's hardware: model, MCU, pins, buses, capabilities. Read this before writing a sketch.", schema: schema(vec![], &[]), action: "board.profile" },
        Tool { name: "vitals", description: "The room's own state: temperature, load, memory, and the band that decides whether forge work runs, waits or is refused.", schema: schema(vec![], &[]), action: "vitality.read" },
        Tool { name: "mcu_info", description: "The MCU: state, running slot, heartbeat tick, every pin's mode and level.", schema: schema(vec![], &[]), action: "mcu.info" },
        Tool { name: "hal_read", description: "One pin's mode, level and duty.", schema: schema(vec![("pin", s("Pin label, e.g. D2 or LED"))], &["pin"]), action: "hal.read" },
        Tool { name: "hal_write", description: "Drive a pin from outside a sketch (needs operate). Refused while a running sketch owns the pin.", schema: schema(vec![("pin", s("Pin label")), ("level", Json::obj(vec![("type", Json::s("string")), ("enum", Json::arr(vec![Json::s("low"), Json::s("high"), Json::s("float")]))]))], &["pin", "level"]), action: "hal.write" },
        Tool { name: "hal_pwm", description: "Drive a PWM pin (needs operate).", schema: schema(vec![("pin", s("PWM-capable pin label")), ("duty", Json::obj(vec![("type", Json::s("integer")), ("minimum", Json::i(0)), ("maximum", Json::i(255))]))], &["pin", "duty"]), action: "hal.pwm" },
        Tool { name: "app_list", description: "Installed apps: what is staged, running and on fallback, and the last trial report.", schema: schema(vec![], &[]), action: "app.list" },
        Tool { name: "app_stage", description: "Validate, fit to the board, compile and write an app to the stage slot. Never runs it. The manifest carries the operator's acceptance tests; the sketch is the RTOS rule table.", schema: schema(vec![("manifest", s("The app manifest (see docs/PROTOCOL.md)")), ("sketch", s("The sketch: {name, tick_ms, inputs, rules}"))], &["manifest", "sketch"]), action: "app.install" },
        Tool { name: "app_trial", description: "Boot the staged build in the stage slot and run the operator's tests on real I/O. Returns the report; promotes nothing. Waits for the owner's approval when approvals are required.", schema: schema(vec![], &[]), action: "app.trial" },
        Tool { name: "app_promote", description: "Promote the staged build that passed its trial to the inactive boot slot. Waits for the owner's approval when required.", schema: schema(vec![], &[]), action: "app.promote" },
        Tool { name: "app_rollback", description: "Fall back to the previous app, or stop the running one when there is none.", schema: schema(vec![("reason", s("Why"))], &[]), action: "app.rollback" },
        Tool { name: "app_logs", description: "The room's event log since a sequence number (needs logs). The log is hash-chained; it is the record of what really happened.", schema: schema(vec![("since", Json::obj(vec![("type", Json::s("integer")), ("minimum", Json::i(0))])), ("limit", Json::obj(vec![("type", Json::s("integer")), ("minimum", Json::i(1)), ("maximum", Json::i(5000))]))], &[]), action: "log.read" },
        Tool { name: "pipeline_stage", description: "Record a pipeline stage on a hardware-zoo sim profile (--sim-profile). Ops drive profiled pins; gated pins and gated stages wait for the owner's approval.", schema: schema(vec![("stage", s("Stage name from the profile pipeline")), ("note", s("Optional note for the record")), ("ops", s("Optional pin ops: [{pin, duty} or {pin, level}]"))], &["stage"]), action: "pipeline.stage" },
        Tool { name: "fs_list", description: "List the agent's workspace files under a prefix.", schema: schema(vec![("prefix", s("Path prefix"))], &[]), action: "fs.list" },
        Tool { name: "fs_read", description: "Read a workspace text file.", schema: schema(vec![("path", s("Relative path"))], &["path"]), action: "fs.read" },
        Tool { name: "fs_write", description: "Write a workspace text file (at most 256 KB).", schema: schema(vec![("path", s("Relative path")), ("content", s("Text"))], &["path", "content"]), action: "fs.write" },
        Tool { name: "model_infer", description: "Spend a call on the room's configured model (needs model_infer).", schema: schema(vec![("system", s("The contract")), ("user", s("The situation"))], &["system", "user"]), action: "model.infer" },
        Tool { name: "approvals_pending", description: "Approvals waiting for the owner. There is no tool to grant one: the owner decides on the page.", schema: schema(vec![], &[]), action: "approval.list" },
    ]
}

fn error(id: Json, code: i64, message: &str) -> Json {
    Json::obj(vec![
        ("jsonrpc", Json::s("2.0")),
        ("id", id),
        (
            "error",
            Json::obj(vec![("code", Json::i(code)), ("message", Json::s(message))]),
        ),
    ])
}

fn result(id: Json, v: Json) -> Json {
    Json::obj(vec![("jsonrpc", Json::s("2.0")), ("id", id), ("result", v)])
}

fn tool_list() -> Json {
    Json::obj(vec![(
        "tools",
        Json::arr(
            tools()
                .iter()
                .map(|t| {
                    Json::obj(vec![
                        ("name", Json::s(t.name)),
                        ("description", Json::s(t.description)),
                        ("inputSchema", t.schema.clone()),
                    ])
                })
                .collect(),
        ),
    )])
}

/// Handle one JSON-RPC request. `Ok(None)` is a notification (nothing to send);
/// `Err` is a response to a request that could not be parsed at all.
pub fn handle(client: &dyn KernelClient, request: &Json) -> Result<Option<Json>, Json> {
    if !request.as_obj().map(|o| !o.is_empty()).unwrap_or(false) {
        return Err(error(
            Json::Null,
            INVALID_REQUEST,
            "a request is a JSON object",
        ));
    }
    let id = request.get("id").cloned().unwrap_or(Json::Null);
    let is_notification = request.get("id").is_none();
    if request.str("jsonrpc") != Some("2.0") {
        return if is_notification {
            Ok(None)
        } else {
            Err(error(id, INVALID_REQUEST, "jsonrpc must be \"2.0\""))
        };
    }
    let Some(method) = request.str("method") else {
        return if is_notification {
            Ok(None)
        } else {
            Err(error(id, INVALID_REQUEST, "method is missing"))
        };
    };
    if is_notification || method.starts_with("notifications/") {
        return Ok(None);
    }
    let params = request.get("params").cloned().unwrap_or(Json::Null);
    let reply = match method {
        "initialize" => Json::obj(vec![
            ("protocolVersion", Json::s(PROTOCOL)),
            ("capabilities", Json::obj(vec![("tools", Json::obj(vec![("listChanged", Json::Bool(false))]))])),
            ("serverInfo", Json::obj(vec![("name", Json::s(NAME)), ("version", Json::s(env!("CARGO_PKG_VERSION")))])),
            (
                "instructions",
                Json::s(
                    "This is a room on a real board (or its simulator): Linux on the MPU, an RTOS on the MCU. \
                     Read board_profile first. Build with app_stage, prove it with app_trial, then app_promote. \
                     The acceptance tests are the operator's, not yours. Dangerous actions wait for the owner; \
                     when a receipt says approval_required, tell the user and stop. Never claim hardware the board lacks: \
                     app_stage refuses it before anything reaches the MCU.",
                ),
            ),
        ]),
        "ping" => Json::obj(vec![]),
        "tools/list" => tool_list(),
        "tools/call" => {
            let Some(name) = params.str("name") else {
                return Err(error(id, INVALID_PARAMS, "tools/call needs {name, arguments?}"));
            };
            let all = tools();
            let Some(tool) = all.iter().find(|t| t.name == name) else {
                return Err(error(id, INVALID_PARAMS, &format!("no tool {name:?}")));
            };
            let arguments = params.get("arguments").cloned().unwrap_or(Json::obj(vec![]));
            if !arguments.as_obj().is_some() {
                return Err(error(id, INVALID_PARAMS, "arguments must be an object"));
            }
            match client.call(tool.action, arguments) {
                Ok(receipt) => Json::obj(vec![
                    ("content", Json::arr(vec![Json::obj(vec![("type", Json::s("text")), ("text", Json::s(receipt.to_string()))])])),
                    ("isError", Json::Bool(receipt.bool("ok") != Some(true))),
                ]),
                Err(e) => return Err(error(id, -32000, &e)),
            }
        }
        _ => return Err(error(id, METHOD_NOT_FOUND, &format!("no method {method:?}"))),
    };
    Ok(Some(result(id, reply)))
}

/// Serve newline-delimited JSON-RPC on stdio until stdin closes.
pub fn serve_stdio(client: Box<dyn KernelClient>) -> io::Result<()> {
    let stdin = io::stdin();
    let mut out = io::BufWriter::new(io::stdout());
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if line.len() > MAX_LINE {
            let _ = writeln!(
                out,
                "{}",
                error(Json::Null, PARSE_ERROR, "request line too large")
            );
            continue;
        }
        let reply = match Json::parse(&line) {
            Ok(v) => handle(client.as_ref(), &v).unwrap_or_else(Some),
            Err(e) => Some(error(Json::Null, PARSE_ERROR, &format!("not JSON: {e}"))),
        };
        if let Some(r) = reply {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use qroom_core::perm::Role;
    use qroom_forge::kernel::{ApprovalPolicy, KernelConfig, KernelHandle};
    use qroom_hal::{sim_board, SimBridge};
    use std::sync::Mutex;

    /// An in-memory transport: the kernel is right here, calls are direct.
    struct Mem {
        k: KernelHandle,
        sid: Mutex<Option<u64>>,
    }

    impl KernelClient for Mem {
        fn call(&self, action: &str, args: Json) -> Result<Json, String> {
            let sid = *self.sid.lock().unwrap();
            let r = self.k.call(action, args, sid);
            if r.code() == Some("kernel_gone") {
                Err("kernel_gone".into())
            } else {
                Ok(r.to_json())
            }
        }
        fn health(&self) -> Result<Json, String> {
            self.k.health().map_err(|e| e.to_string())
        }
    }

    fn mem(tag: &str, approval: ApprovalPolicy, want: Option<Vec<&str>>) -> (Mem, String) {
        let dir = std::env::temp_dir().join(format!("qroom-mcp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = KernelConfig::new(&dir, sim_board("uno-q", 2048, 16384));
        cfg.approval = approval;
        cfg.pairing_code = Some("123456".into());
        cfg.sync_each = false;
        let k = spawn_manual(cfg);
        let (p, _) = k.pair("123456", Role::Owner, "casey", None).unwrap();
        let token = if let Some(w) = want {
            let (a, _) = k
                .pair(&k.pairing_code().unwrap(), Role::Agent, "forge", Some(w))
                .unwrap();
            a.token.clone()
        } else {
            p.token.clone()
        };
        let sid = k.resolve(&token).unwrap();
        let m = Mem {
            k,
            sid: Mutex::new(Some(sid)),
        };
        (m, token)
    }

    fn spawn_manual(cfg: KernelConfig) -> KernelHandle {
        // A kernel thread driven by a manual clock is not what spawn() offers;
        // for these tests the real clock is fine.
        qroom_forge::kernel::spawn(
            cfg,
            Box::new(SimBridge::new(&sim_board("uno-q", 2048, 16384))),
        )
        .unwrap()
    }

    fn rpc(m: &Mem, text: &str) -> Option<Json> {
        handle(m, &Json::parse(text).unwrap()).unwrap_or_else(Some)
    }

    fn call(m: &Mem, name: &str, args: &str) -> (bool, Json) {
        let r = rpc(m, &format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{args}}}}}")).unwrap();
        let is_err = r.get("result").unwrap().bool("isError").unwrap_or(true);
        let text = r.get("result").unwrap().list("content").unwrap()[0]
            .str("text")
            .unwrap()
            .to_string();
        (is_err, Json::parse(&text).unwrap_or(Json::Null))
    }

    #[test]
    fn initialize_list_and_call() {
        let (m, _t) = mem("init", ApprovalPolicy::Off, None);
        let r = rpc(&m, r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#).unwrap();
        assert_eq!(
            r.get("result").unwrap().str("protocolVersion"),
            Some(PROTOCOL)
        );
        assert_eq!(
            r.get("result")
                .unwrap()
                .get("serverInfo")
                .unwrap()
                .str("name"),
            Some(NAME)
        );
        assert!(r
            .get("result")
            .unwrap()
            .str("instructions")
            .unwrap()
            .contains("app_trial"));
        assert_eq!(
            rpc(
                &m,
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
            ),
            None,
            "notifications get no reply"
        );
        let l = rpc(&m, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).unwrap();
        let tools = l.get("result").unwrap().list("tools").unwrap();
        assert_eq!(tools.len(), 18);
        assert_eq!(tools[0].str("name"), Some("board_profile"));
        assert_eq!(tools[7].str("name"), Some("app_stage"));
        assert!(tools[7]
            .str("description")
            .unwrap()
            .contains("operator's acceptance tests"));
        assert_eq!(
            tools[7]
                .get("inputSchema")
                .unwrap()
                .list("required")
                .unwrap()
                .len(),
            2
        );
        assert!(
            !tools
                .iter()
                .any(|t| t.str("name").unwrap().contains("approv")
                    && t.str("name") != Some("approvals_pending")),
            "no tool grants approvals"
        );
        let names: Vec<&str> = tools.iter().filter_map(|t| t.str("name")).collect();
        assert_eq!(
            names
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            18,
            "unique names"
        );
        let p = rpc(&m, r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#).unwrap();
        assert_eq!(p.get("result").unwrap(), &Json::obj(vec![]));
        let (err, j) = call(&m, "board_profile", "{}");
        assert_eq!(
            (err, j.bool("ok"), j.get("result").unwrap().str("model")),
            (false, Some(true), Some("uno-q"))
        );
        let (err, j) = call(&m, "vitals", "{}");
        assert_eq!(
            (err, j.get("result").unwrap().str("directive")),
            (false, Some("continue"))
        );
        let (err, j) = call(&m, "hal_read", r#"{"pin":"D2"}"#);
        assert_eq!(
            (err, j.get("result").unwrap().str("mode")),
            (false, Some("unconfigured"))
        );
        let (err, j) = call(&m, "hal_write", r#"{"pin":"D3","level":"high"}"#);
        assert_eq!(
            (err, j.get("result").unwrap().str("level")),
            (false, Some("high"))
        );
        let (err, j) = call(&m, "hal_write", r#"{"pin":"D99","level":"high"}"#);
        assert!(
            err && j.str("code") == Some("hal"),
            "a refusal is a receipt with isError"
        );
        let (err, j) = call(&m, "fs_write", r##"{"path":"notes.md","content":"# hi"}"##);
        assert_eq!(
            (err, j.get("result").unwrap().int("bytes")),
            (false, Some(4))
        );
        let (err, j) = call(&m, "fs_read", r##"{"path":"notes.md"}"##);
        assert_eq!(
            (err, j.get("result").unwrap().str("content")),
            (false, Some("# hi"))
        );
        let (err, j) = call(&m, "fs_read", r#"{"path":"../etc/passwd"}"#);
        assert_eq!((err, j.str("code")), (true, Some("denied")));
        let (err, j) = call(
            &m,
            "app_stage",
            r#"{"manifest":{"app":"blink","version":"1.0.0","title":"B","components":["mcu"],"needs":["rtos_sketch","can_fd"],"flash_kb":4,"ram_mb":0,"storage_mb":1,"health":{"settle_ms":100,"heartbeat_ms":500,"watchdog_ms":5000,"tests":[{"name":"t","steps":[{"set":{"pin":"D2","level":"high"}}]}]}},"sketch":{"name":"x","tick_ms":20,"inputs":[{"name":"b","digital":{"pin":"D2"}}],"rules":[]}}"#,
        );
        assert_eq!(
            (err, j.str("code")),
            (true, Some("does_not_fit")),
            "an over-claim never reaches the MCU"
        );
        let (err, j) = call(&m, "app_logs", r#"{"since":0,"limit":3}"#);
        assert_eq!(
            (err, j.get("result").unwrap().list("events").unwrap().len()),
            (false, 3)
        );
        let e = rpc(&m, r#"{"jsonrpc":"2.0","id":4,"method":"nope"}"#).unwrap();
        assert_eq!(
            (e.get("error").unwrap().int("code"), e.uint("id")),
            (Some(METHOD_NOT_FOUND), Some(4))
        );
        let e = rpc(
            &m,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"nope"}}"#,
        )
        .unwrap();
        assert_eq!(e.get("error").unwrap().int("code"), Some(INVALID_PARAMS));
        let e = rpc(&m, r#"{"jsonrpc":"1.0","id":6,"method":"ping"}"#).unwrap();
        assert_eq!(
            (e.get("error").unwrap().int("code"), e.get("id")),
            (Some(INVALID_REQUEST), Some(&Json::i(6)))
        );
        let e = rpc(&m, "[1,2]").unwrap();
        assert_eq!(e.get("error").unwrap().int("code"), Some(INVALID_REQUEST));
        let e = rpc(&m, r#"{"jsonrpc":"2.0","id":7}"#).unwrap();
        assert_eq!(e.get("error").unwrap().int("code"), Some(INVALID_REQUEST));
        let e = rpc(
            &m,
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled"}"#,
        );
        assert_eq!(e, None);
        let _ = m.k.shutdown();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let e = rpc(
            &m,
            r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"vitals"}}"#,
        )
        .unwrap();
        assert_eq!(
            e.get("error").unwrap().int("code"),
            Some(-32000),
            "a transport failure is a JSON-RPC error, not a receipt"
        );
    }

    #[test]
    fn approvals_wait_for_the_owner_even_through_a_tool() {
        let (m, _t) = mem(
            "approve",
            ApprovalPolicy::Required,
            Some(vec!["read", "stage", "promote"]),
        );
        let (err, j) = call(&m, "app_trial", "{}");
        assert_eq!(
            (err, j.bool("ok"), j.str("code")),
            (true, Some(false), Some("approval_required"))
        );
        assert!(j.uint("approval_required").is_some());
        let (err, j) = call(&m, "approvals_pending", "{}");
        assert_eq!(
            (
                err,
                j.get("result").unwrap().list("approvals").unwrap().len()
            ),
            (false, 1)
        );
        let (err, j) = call(&m, "app_rollback", r#"{"reason":"x"}"#);
        assert_eq!(
            (err, j.str("code")),
            (true, Some("forbidden")),
            "the agent session lacks rollback"
        );
        // The agent asked for read, stage and promote only: model_infer is not theirs to spend.
        let (err, j) = call(&m, "model_infer", r#"{"system":"s","user":"u"}"#);
        assert_eq!(
            (err, j.str("code")),
            (true, Some("forbidden")),
            "the session's permissions bound the tools too"
        );
        let _ = m.k.shutdown();
    }

    #[test]
    fn parse_errors_have_their_code() {
        let e = error(Json::i(9), PARSE_ERROR, "not JSON: x");
        assert_eq!(
            (e.uint("id"), e.get("error").unwrap().int("code")),
            (Some(9), Some(PARSE_ERROR))
        );
        assert_eq!(tools()[8].action, "app.trial");
        assert_eq!(tool_list().list("tools").unwrap().len(), 18);
    }
}
