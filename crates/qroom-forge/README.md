# qroom-forge

The kernel itself.

One thread owns every piece of state and every side effect; the LAN page,
the MCP tools and the CLI all talk to it through `KernelHandle`. State is
a fold of the event log: every mutation is an event appended first and
applied second, and replaying the log rebuilds it — so two kernels fed the
same log are the same room, and a page is a view, never the owner of state.

* `kernel` — the kernel, its actions, the app supervisor and watchdog.
* `session` — pairing and bearer tokens.
* `forge` — the agent loop: read the machine, build, try it on the MCU,
  promote or roll back, remember.
* `experience` — traces, skills and failure memory.
* `workspace`, `shell` — the agent's file access and its one
  approval-gated shell.

The action list is the contract the page, the CLI and the MCP tools all
share. Each action names the permission it needs and whether a non-owner
must first obtain the owner's approval:

```rust
use qroom_forge::kernel::{action_spec, ACTIONS};

for a in ACTIONS {
    println!("{:<18} {:?} {}", a.name, a.perm, a.doc);
}

// app.trial, app.promote, app.rollback and shell.exec are the dangerous ones.
assert!(action_spec("app.promote").unwrap().dangerous);
assert!(!action_spec("board.profile").unwrap().dangerous);
```

Nothing is promoted without a passing trial of that exact build:
`app.install` writes the stage slot and never runs it, `app.trial` boots
the candidate and runs *the operator's* tests on real I/O, and
`app.promote` needs a passing report whose digest equals the staged
build. A watchdog rolls back to the previous app when the sketch faults or
goes silent, so a bad app can inconvenience a board but never brick it.

Std only (plus `qroom-core` and `qroom-hal`),
`#![forbid(unsafe_code)]`.

MIT licensed.
