# QRoom

**The resident room kernel for Arduino UNO Q and VENTUNO Q.**

Linux stays on the MPU. Zephyr stays on the MCU. `qroomd` is a user-space
kernel that owns the *contract* between them and everyone who shows up:
what the board can do, who may do what, how an app gets onto the MCU and
proves itself on real pins, and the one record of everything that happened.
The LAN page is a view. An agent is a client with the same contract as the
page and the CLI — nothing more.

> A board is not a cloud endpoint. It is a *room* that happens to have hardware
> in it: a resident kernel, a door (the page), and guests (people, agents)
> who introduce themselves, are told the rules, and are asked before they
> touch anything dangerous.

This is 0.1: the kernel, its contract and the LAN surface are built and
measured on a simulated board. The real `arduino-router` bridge is the first
task of the hardware phase; see [Status](#status) for exactly what is and is
not measured.

![The LAN page, paired as owner, with an agent's call waiting for approval](docs/page.png)


## The contract

1. **Linux stays.** Nothing here is an OS. `qroomd` is one process with one
   state directory and one log, stoppable with a signal.
2. **The log is the state.** Every mutation is an event appended first and
   applied second, hash-chained, synced before the call returns. The same
   fold replays it at start, so two kernels fed the same log are the same
   room. A torn tail is cut off and *reported*; a tampered line stops replay
   there, and nothing after it is trusted.
3. **The page is a view.** Pages, the CLI, an agent and an MCP server all call
   the same actions and all read the same log; none of them owns state.
4. **An app cannot claim what the board lacks.** Caps (what the board has) and
   perms (what a session may do) are separate. A manifest is fitted to the
   board and its sketch is compiled against it *before* anything reaches the
   MCU, and refused by name (`does_not_fit`, `needs_missing`, `sketch_invalid`).
5. **Nothing is promoted without a passing trial of that exact build.**
   `app.install` writes the stage slot and never runs it. `app.trial` boots the
   candidate and runs *the operator's* tests on real I/O. `app.promote` needs a
   passing report whose digest equals the staged build. A watchdog rolls back
   to the previous app when the sketch faults or goes silent, so a bad app can
   inconvenience a board but never brick it.
6. **Dangerous actions wait for the owner.** `app.trial`, `app.promote`,
   `app.rollback` and `shell.exec` are refused for non-owners until the owner
   grants them — one grant covers exactly one call with exactly those arguments.
   The forge (the unattended loop) refuses to run while approvals are required.

## What was measured

All of this was run in this repository on 2027-01-01, on x86_64 Linux. Nothing
in this table is projected from a design.

| Measure | Result |
| --- | --- |
| Tests | **122 passed, 0 failed** in 14 suites (`cargo test --workspace`) |
| Lint | `cargo clippy --workspace --all-targets` is silent; `cargo fmt --check` clean |
| Dependencies | **0 external crates** — `std` only (`cargo tree` lists the six `qroom-*` crates and nothing else) |
| `unsafe` | **0 blocks**; every crate and the binary carry `#![forbid(unsafe_code)]` |
| Size | ~17,600 lines of crate code, ~2,900 lines of integration tests, a 286-line page |
| Release binary | 1,285,344 bytes, x86_64, stripped, dynamically linked to glibc and `libgcc_s` only (`ldd`) |
| LAN page | rendered in headless Chrome at 1280×900 and 390×844: paired, staged, trialled, promoted, granted an approval, **0 console errors, 0 px horizontal overflow** |
| Cross target | every crate **compiles** for `aarch64-unknown-linux-gnu`; linking is not verified (no aarch64 toolchain here) |
| Thor aarch64 | Native clean rebuild on Jetson AGX Thor: **123 passed, 0 failed** in 14 suites; clippy `-D warnings` silent; `cargo fmt --check` clean. Release `qroomd` is an aarch64 binary. See [docs/THOR.md](docs/THOR.md). |
| Hardware zoo (L1, Thor) | **163 passed, 0 failed** in 18 result blocks on stable 1.101.0 **and** on MSRV 1.75.0 (`--locked`); clippy `-D warnings` silent, fmt clean. Five sim profiles with pinned digests, `pipeline.stage`, danger gates, and the observation tape: docs/ZOO.md |
| Live UNO Q probe | `qroomd probe` on serial `577674802` reported `model=uno-q`, Debian 13, RAM 3669 MB, storage 29820 MB. MCU plane remains the simulator. |
| End to end | `qroomd serve` → page → stage → trial → promote; `qroomd … mcp` over stdio against the running daemon; `qroomd … forge` through a canned OpenAI-compatible model server |

What the tests pin down, each by a test that fails if it breaks:

- a page and a CLI see the same room and the same event stream;
- sessions get exactly the permissions they asked for, never above their role;
- an over-claim is refused before the MCU is touched;
- a promotion needs a passing trial *of that digest* (`trial_stale`,
  `no_trial`, `trial_failed` each have a case);
- a build that passes its trial and then halts the MCU is rolled back to the
  previous app, and the bad build is evicted (`watchdog: …`);
- state survives a restart: same room, same chain, same app, same sessions;
- a torn log is repaired and reported, a tampered one is not trusted;
- the forge spends zero model calls on refused work, feeds diagnostics back
  to the model, and stamps the operator's tests into the manifest, never the
  model's;
- HTTP edge cases by the book: `413`, `501`, `400`, keep-alive, `HEAD`;
  WebSocket masking, fragmentation, UTF-8, size limits, close codes;
- mDNS wire format round-trips, compression pointers are followed and loops
  refused;
- hostile input: a parser that refuses a million nested brackets on a 64 KiB
  stack; a daemon sent 2 MB bodies and quarter-million-deep documents answers
  `413`/`400` and keeps serving (`/health` and a verified `log.head` after).


## What was *not* measured

- **The real boards.** The MCU plane is a simulator in 0.1: `serve --sim uno-q`
  fits apps to the simulated board and runs them on a simulated MCU (mode
  conflicts halt it, the watchdog rolls back). `serve` without `--sim` probes
  the board for its *profile* but the MCU is still simulated, and the daemon
  says so on stderr. Thor has since read one live UNO Q device tree
  (`Arduino SA,Imola` / `qcom,qrb2210`). That is a Linux identity fact, not an
  MCU trial. See [docs/THOR.md](docs/THOR.md) and [docs/INTEGRATION.md](docs/INTEGRATION.md).
- **A real model.** The forge was exercised against a canned
  OpenAI-compatible server. `HttpModel` speaks to `llama.cpp`/vLLM-shaped
  endpoints over plain HTTP; no live model was run.
- **mDNS on a real LAN.** The codec is tested; announcements and discovery
  were not observed across machines (the sandbox does not route multicast).
- **The aarch64 link** (see the table). `apt install gcc-aarch64-linux-gnu` on
  a Debian host should be enough: the Rust code already builds for the target.
- **Timings on hardware** for trials, the watchdog and `shell.exec` deadlines.

## Quick start (simulated board)

```console
$ cargo run --release -p qroomd -- serve --sim uno-q --approval off --no-mdns
{"room":"1317050fd836","listen":"http://127.0.0.1:8787","board":"uno-q","board_source":"sim",
 "mcu_plane":"simulator","approval":"off","shell":false,"pairing_code":"284573","mdns":"off",
 "state":"state","page":"http://127.0.0.1:8787/"}
```

The daemon binds to `127.0.0.1` by default: a room on a board is for its
LAN, but only when you say so — pass `--listen 0.0.0.0:8787` (or a LAN
address) to serve the page to other machines.

Open the page, pair with the code (shown once, where the daemon starts), press
**stage**, **trial**, **promote**. Or from the shell:

```console
$ QROOM_STATE=state qroomd pair                       # the current code
$ qroomd --room http://127.0.0.1:8787 --token "$T" install examples/blink.json
$ qroomd --room http://127.0.0.1:8787 --token "$T" trial
$ qroomd --room http://127.0.0.1:8787 --token "$T" promote
$ qroomd logs --state state                           # the log, chain verified
```

### The hardware zoo — five simulated pieces, one per room

`serve --sim-profile NAME` makes the room one of five simulated hardware
pieces: `uno-q` (the bench above), `arm-6dof` (six joints, pick-place
pipeline), `rover-2wd`, `forge-line`, `gantry-estop` (estop → latched stop →
keyed reset). Every piece is SIMULATION — its own daemon, state directory,
danger gate on actuator operate, pipeline stages that land as room events,
and an observation tape (`observations.jsonl`) that lets a page draw motion
from records, never from guesses. The profiles are committed data with
pinned digests; the whole contract is in [docs/ZOO.md](docs/ZOO.md).

```console
$ cargo run --release -p qroomd -- --state arm serve --sim-profile arm-6dof --no-mdns
$ qroomd --room http://127.0.0.1:8787 --token "$T" install examples/arm-pick-place.json
$ qroomd --room http://127.0.0.1:8787 --token "$T" rpc pipeline.stage \
    '{"stage":"home","ops":[{"pin":"J1","duty":128}]}'   # gated: waits for the owner
$ qroomd --state arm logs --observations                  # the sim tape, chain verified
```


For a model that lives elsewhere, give the daemon a model and let it forge:

```console
$ qroomd serve --sim uno-q --approval off --model tiny=http://127.0.0.1:8080/v1/chat/completions
$ qroomd --room http://127.0.0.1:8787 --token "$T" forge examples/forge-task.json
```

And for an agent that lives elsewhere (Claude Desktop, an IDE, anything that
speaks MCP), point it at the running daemon:

```console
$ qroomd --room http://192.168.1.50:8787 --token "$T" mcp    # MCP on stdio
```

## Layout

| Crate | What it is | Tests |
| --- | --- | --- |
| `qroom-core` | the strict JSON reader, SHA-256/SHA-1/base64, the hash-chained log, board profiles, manifests, perms, vitality | 43 + 13 |
| `qroom-hal` | the `Bridge` to the real-time plane, the sketch compiler, the simulator, the zoo sim profiles | 16 + 6 |
| `qroom-forge` | **the kernel**: actions, sessions and pairing, approvals, the app supervisor and watchdog, the forge loop, experience, the pipeline and the observation tape | 14 + 25 + 10 |
| `qroom-net` | HTTP/1.1, WebSocket (RFC 6455), mDNS, the OpenAI-shaped model client — all from scratch on std | 8 + 13 |
| `qroom-mcp` | the room's actions as MCP tools (JSON-RPC over stdio) | 4 |
| `qroomd` | the daemon, the CLI and the single-file LAN page | 3 + 6 |

Documents: [docs/CHARTER.md](docs/CHARTER.md) is the decision record — planes,
verified hardware with every claim tagged, the security model, what is
simulated, the phases and the traps. [docs/PROTOCOL.md](docs/PROTOCOL.md) is
the wire: HTTP, WebSocket, manifests and sketches, MCP tools, mDNS records, log
lines. [docs/THOR.md](docs/THOR.md) is the Thor and UNO Q measurement note.
[docs/INTEGRATION.md](docs/INTEGRATION.md) is how a Q room sits under the
vessel converters and the Quilt sheet. [docs/qroomd.service](docs/qroomd.service)
is a strict systemd unit.

## The chain walker (replay tier)

`web/qroom-chain.js` is a zero-dependency JS port of the log verifier: the
same line format, the same preimage
(`sha256(prev ‖ 0x00 ‖ "qroom-event-v1" ‖ 0x00 ‖ body ‖ 0x00)`, PROTOCOL §8),
the same strict parser and the same canonical serialization a body must
round-trip — so a browser can fold and verify a room's `events.log` (file
lines *or* wire events with their `hash`, §8.1) with byte-parity to the
kernel. Verdicts are kernel-aligned: `VERIFIED` (records, head), `BROKEN`
(first break: seq, line, byte offset, reason, recorded-vs-expected hashes,
kept/dropped exactly as `log.repaired` reports them), `REJECT` (io/parse).

It ships KAT-locked, per the house rule that a walker without a KAT does not
ship: `tools/l2-goldens/` holds golden fixtures cut from real rooms (live
ticks, frozen-clock rollback, a denied approval arc, unicode/CRLF payloads,
and the adversarial battery classes), the harness (`kat.mjs` — walker vs
manifest expectations vs the `qroomd logs` oracle, on node 22 and 24), a
browser-stub smoke for the page-context path, and the authority side
(`crates/qroom-core/tests/l2_golden_agreement.rs` replays every fixture
through `EventLog::open` under `cargo test`). The gate is 0 disagreements.

Honest limits: the walker proves chain integrity, not length — a clean
line-boundary shortening is indistinguishable without an external head anchor
(`log.head` or any wire event's `hash`); pin state is not in the room log, so
a replay page must pair the log with the observation tape; and `qroomd logs`
is a chain-only oracle — it passes bodies whose own `seq` lies or that are not
canonical, which the kernel and the walker cut (see §8 and the fixture
manifests).

## The simulation page (replay tier, L3)

`web/sim/` is the page Casey asked for: a robot drawn from the observation
tape, with the pipeline spreadsheet beside it. It is static, dependency-free
(no npm, no CDN, no framework) and **replay only** — the public tier never
holds a writable kernel, and the page has no code path that could create one.

What it shows, and where every number comes from:

| On the page | Comes from |
| --- | --- |
| one row per stage (`stage`, `index`, `of`, `note`, `ops`, `gated`, `latched`, `latched_after`, chain hash) | a `pipeline.stage` event of the room log |
| the robot, its joints, its gauges, its input lamps | an `obs.frame` of the observation tape (`frame.data.mcu.pins`) |
| a joint angle | `duty / 255 * the profile's declared span_deg` — a **drawing of duty, never an encoder reading** |
| the refusal codes (`approval_required`, `approval_denied`, `latched`, `key_required`, `out_of_range`, `no_pin`, `unknown_stage`, `no_profile`) | the recorded receipts (a refusal leaves no event, so its code exists nowhere else) |
| the gaps | the tape's own sequence numbers and `ms` |

The law it keeps: the chain is walked **before** anything is drawn. A broken
room log, a broken tape or a byte that does not match the bundle manifest's
digest makes the page refuse — it renders no SVG and no rows and says which
walker verdict stopped it. Between two frames the page says that nothing is
proven: it prints the gap in milliseconds and in kernel ticks, and it does not
draw motion it cannot point at a frame for.

`web/sim/fixtures/` holds three replay bundles recorded from a real `qroomd` by
`tools/l3-page/gen/capture.mjs` (the room log, the observation tape and the
kernel's own receipts, verbatim, with their sha256s in each manifest). The
tests are `tools/l3-page/kat.mjs` (546 checks: stage rows, pins, angles inside
their declared spans, refusal codes, byte-stable golden summaries, and the
three refusal paths — broken chain, broken tape, digest mismatch) and
`tools/l3-page/browser-stub.mjs` (the page's own code path in a bare vm page
context, with and without DOM stubs: the verdicts must be identical).

Honest limits: **nobody has seen this page rendered** — the in-app browser is
dead on this box, so the pixel pass is Casey-gated. The manifest pins the
bytes and the chain proves the log, but neither proves the manifest: there is
no root of trust. And a profile that declares no `span_deg` gets **no angle at
all** on the page — only the duty the tape recorded.

## Status

| Phase | State |
| --- | --- |
| **P0 — the kernel and its contract, measured on a simulator** | **done, 0.1** (this) |
| P1 — the hardware phase: the `arduino-router` bridge (MessagePack-RPC over the Linux↔MCU link), probes on a real UNO Q, timings, a cross build that runs on the board | next |
| P2 — the model phase: a live local model, a curriculum of forge runs, what the trace memory is worth | after |
| P3 — the ecosystem: roles for PLATO, FLUX, quilt, exocortex, git-agent, engine-ensign | after |

## Lineage

Inspired by [OpenRoom](https://github.com/SuperInstance/OpenRoom) (MiniMax's
project, MIT-licensed), whose idea
this keeps — a room as a resident thing with a thin "door" — and whose setting
it leaves: OpenRoom is browser-local, QRoom is a board's own kernel. Every line
here is written from scratch for this project.

## License

MIT. Copyright (c) 2027 SuperInstance.
