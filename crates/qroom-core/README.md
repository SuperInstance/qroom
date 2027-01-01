# qroom-core

The room kernel's contract, with **zero dependencies**.

QRoom is a resident *room kernel* for Arduino UNO Q and VENTUNO Q: a
user-space service that owns the OS contract that apps, agents and the LAN
page all speak to, while Linux keeps the MPU and Zephyr keeps the MCU.
This crate holds the pure parts of that contract so they can run anywhere.

* `json` — strict JSON value, parser and deterministic writer.
* `codec` — SHA-256, SHA-1, Base64, hex, and random bytes.
* `time` — clocks and ISO-8601 stamps.
* `cap` — what the *board* has (hardware capabilities).
* `perm` — what a *principal* may do (session permissions).
* `board` — the hardware manifest (`/capabilities`) and its priors.
* `manifest` — what an app claims, and the rule "an app cannot claim
  hardware the board does not have".
* `log` — the append-only, hash-chained event log; the source of truth.
* `vitality` — ShellVitality: the machine's own "room temperature".

Caps and perms are deliberately kept apart: an agent can hold the
permission to flash without the board having the hardware an app claims —
and vice versa.

```rust
use qroom_core::codec::{hex_encode, sha256};
use qroom_core::json::Json;

let doc = Json::parse(r#"{"room":"1317050fd836","ok":true}"#).unwrap();
assert_eq!(doc.str("room"), Some("1317050fd836"));
assert_eq!(doc.bool("ok"), Some(true));

// The log's chain hash: sha256 over the previous hash and the line body.
let digest = hex_encode(&sha256(b"qroom-event-v1"));
assert_eq!(digest.len(), 64);
```

The event log is the state. Every mutation is an event appended first and
applied second, hash-chained and synced before the call returns, so two
kernels fed the same log are the same room. A torn tail is cut off and
*reported*; a tampered line stops replay there, and nothing after it is
trusted.

```rust
use qroom_core::json::Json;
use qroom_core::log::EventLog;
use qroom_core::time::{Stamp, SystemClock};

let path = std::env::temp_dir().join("qroom-readme-events.log");
let clock = SystemClock::start();
let mut log = EventLog::open(&path, true).unwrap();
log.append("note", "owner", Json::obj(vec![("i", Json::i(1))]), Stamp::now(&clock)).unwrap();
assert!(log.verify());
```

Std only, `#![forbid(unsafe_code)]`, no external crates.

MIT licensed.
