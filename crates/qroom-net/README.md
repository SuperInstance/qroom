# qroom-net

The room's LAN surface, from scratch on std's sockets.

* `http` — HTTP/1.1: bounded heads and bodies, one body framing,
  keep-alive either side may end, and a plain client for tests and models.
* `ws` — WebSocket (RFC 6455): the handshake, the frame codec, a reader
  that enforces masking, size and UTF-8, and a client.
* `service` — the routes and the room's WebSocket, bound to a
  `KernelHandle`. The page is a view; this crate owns no state.
* `mdns` — `_qroom._tcp.local` announced and browsed, with no socket
  options (std has none), so it degrades to announce-only when a
  resolver daemon holds 5353.
* `model` — an OpenAI-compatible model over plain HTTP on the bench.

**No TLS.** A bench daemon is for a link-local network; terminate TLS in
front of it the day it leaves one.

Responses are built from parts, not from a template:

```rust
use qroom_core::json::Json;
use qroom_net::http::Response;

let r = Response::json(200, &Json::obj(vec![("ok", Json::Bool(true))]))
    .with_header("X-Room", "1317050fd836");
assert_eq!(r.status, 200);
assert_eq!(r.headers[0].1, "application/json");
```

A room announces itself on the LAN, and another machine can browse for it:

```rust
use qroom_net::RoomInfo;

let info = RoomInfo {
    instance: "thor".into(),
    room: "1317050fd836".into(),
    model: "uno-q".into(),
    version: "0.1.1".into(),
    port: 8787,
};
assert_eq!(info.service_name(), "thor._qroom._tcp.local.");
assert_eq!(info.host_name(), "thor.local.");
```

Std only (plus `qroom-core` and `qroom-forge`),
`#![forbid(unsafe_code)]`.

MIT licensed.
