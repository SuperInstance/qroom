# qroom-mcp

The room as a set of tools for a model that lives elsewhere.

JSON-RPC 2.0 over newline-delimited stdio, in the shape of the Model
Context Protocol (`initialize`, `tools/list`, `tools/call`, `ping`),
with every tool a thin wrapper over one kernel action: the same
permissions, the same approvals, the same log. There is deliberately no
tool to grant an approval — the owner decides on the page, not the agent.

```rust
// Every tool is a wrapper over one kernel action.
for t in qroom_mcp::tools() {
    println!("{:<18} -> {}", t.name, t.action);
}
```

The tools, and the actions they call:

| tool | action |
| --- | --- |
| `board_profile` | `board.profile` |
| `vitals` | `vitality.read` |
| `mcu_info` | `mcu.info` |
| `hal_read` / `hal_write` / `hal_pwm` | `hal.read` / `hal.write` / `hal.pwm` |
| `app_list` | `app.list` |
| `app_stage` | `app.install` |
| `app_trial` | `app.trial` |
| `app_promote` | `app.promote` |
| `app_rollback` | `app.rollback` |
| `app_logs` | `log.read` |
| `pipeline_stage` | `pipeline.stage` |
| `fs_list` / `fs_read` / `fs_write` | `fs.list` / `fs.read` / `fs.write` |
| `model_infer` | `model.infer` |
| `approvals_pending` | `approval.list` |

`handle` serves one JSON-RPC request and is the whole protocol surface:
`Ok(None)` is a notification (nothing to send back), and a refusal is a
receipt with `ok: false`, never an exception. The kernel is reached
through the two-method `KernelClient` trait, so anything can be a kernel
behind it:

```rust
use qroom_core::json::Json;
use qroom_mcp::{handle, KernelClient};

// A stand-in for the daemon: the trait is two methods.
struct Stub;

impl KernelClient for Stub {
    fn call(&self, action: &str, _args: Json) -> Result<Json, String> {
        Ok(Json::obj(vec![
            ("ok", Json::Bool(true)),
            ("action", Json::s(action)),
        ]))
    }
    fn health(&self) -> Result<Json, String> {
        Ok(Json::obj(vec![("ok", Json::Bool(true))]))
    }
}

let request = Json::parse(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).unwrap();
let reply = handle(&Stub, &request).unwrap().unwrap();
assert!(reply.get("result").is_some());
```

`serve_stdio` runs the server over stdio against any `KernelClient`, and
`HttpKernel` is the client that reaches a running daemon over its HTTP
API:

```rust
use qroom_mcp::HttpKernel;

let client = HttpKernel::new("http://127.0.0.1:8787", "the-bearer-token").unwrap();
assert_eq!(client.endpoint(), "http://127.0.0.1:8787");
```

Std only (plus `qroom-core` and `qroom-net`),
`#![forbid(unsafe_code)]`.

MIT licensed.
