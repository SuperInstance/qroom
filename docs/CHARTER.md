# QRoom — the charter

This is the decision record for QRoom: why a kernel and not an operating
system, what lives where, what the hardware is (and how sure we are), the
security model, what is simulated, the phases, and the traps met on the way.
It is written to be read next to the code; when they disagree, the code and
its tests are right and this file is wrong.

## 1. The decision

**The UNO Q and the VENTUNO Q are already two-computer machines**: Linux on
the Qualcomm MPU, Zephyr on the STM32. The wrong product for them is another
OS. The right one is the thing neither of those two is: a *resident* that
owns the contract between the hardware and everyone who arrives — people on
the LAN, agents in an IDE, a model somewhere on the network.

So QRoom is a **room kernel**: one user-space process, one state directory,
one append-only log. It never replaces Linux and never talks to a pin itself.

### The three planes

| Plane | Who | What it is in QRoom |
| --- | --- | --- |
| **Linux plane** | Qualcomm MPU | stays exactly as Arduino ships it. `qroomd` is a guest. |
| **Kernel plane** | `qroomd` (this repository) | the contract: capability registry, action bus, app lifecycle, event log, auth, approvals, A/B deploy, watchdog, forge. |
| **Real-time plane** | STM32 on Zephyr | stays as shipped. Apps arrive as compiled rule tables through a coarse, batched `Bridge`; on hardware the bridge is a shim over `arduino-router`. |

The LAN page, the CLI, the MCP server and agents are **clients** of the
kernel plane — all of them, equally. There is no "page backend" with state of
its own.

### Why the kernel owns the log

Every mutation is an event: appended to the log first (`fsync` before the
call returns), then folded into state. The same fold replays the log at
start. Consequences, all tested:

- state *is* the log — a page can prove it is current by comparing its head;
- a power cut mid-write leaves a torn tail, which is cut off and *reported*
  (`log.repaired {kept, dropped, reason}`);
- a tampered line stops replay at that line: nothing after it is trusted and
  a new room opens, with the break named.

### Why the kernel owns promotion

"Compiles fine, crashes on the board" is the whole reason a board needs a
kernel. So nothing reaches the running MCU without a passing trial of that
exact build:

```
app.install  validate → fit to the board → compile against the board
             → write the stage slot            (never runs it)
app.trial    boot the stage slot → run the operator's tests on real I/O
             → put the board back the way the log says it is
app.promote  only with a passing report whose digest equals the staged build
             → write and boot the inactive boot slot → arm the watchdog
watchdog     sketch halts, or its heartbeat goes silent → roll back to the
             previous app; the bad build is evicted and never becomes a fallback
```

The simulator has the fault model this needs: a sketch that reconfigures a pin
already in use (`pwm` on a pin driving `digital`) compiles and then halts the
MCU. That is what the tests use to stand in for a real crash.

## 2. The hardware, and how sure we are

Every claim below carries a tag:

- **[docs]** read on Arduino's product and documentation pages on
  2027-01-01. Not measured by this project.
- **[design]** chosen here, for this project.
- **[measured]** observed by a test or a run in this repository.
- **[unverified]** asserted somewhere, not confirmed here.

| | UNO Q | VENTUNO Q | tag |
| --- | --- | --- | --- |
| MPU | Qualcomm QRB2210, 4× Cortex-A53 @ 2.0 GHz | Qualcomm IQ8 (QCS8275), octa-core | [docs] |
| GPU | Adreno (model not listed on the page we read) | Adreno-class; model not listed | [unverified] |
| NPU | none listed | Hexagon NPU, "40 dense TOPS" (the vendor's figure) | [docs] |
| MCU | STM32U585: Cortex-M33 @ 160 MHz, 2 MB flash, 786 kB SRAM, Zephyr | STM32H5F5: Cortex-M33 @ 250 MHz, 4 MB flash, 1.5 MB RAM, Zephyr | [docs] |
| Linux OS | Debian | Ubuntu (Debian "coming soon" on the page we read) | [docs] |
| Memory / storage | LPDDR4X 2 GB or 4 GB; eMMC 16 GB or 32 GB, by variant (datasheet) | **not stated** on the pages we read | [docs] / [unverified] |
| Network | Wi-Fi 5, Bluetooth 5.1; Qwiic connector | 2.5 GbE, Wi-Fi 6, Bluetooth 5.3; M.2 NVMe Gen4 | [docs] |
| "Local LLM & VLM" | not claimed | claimed by the vendor; **not measured here** | [unverified] |
| Linux↔MCU link | `arduino-router` (MessagePack-RPC, star topology) — `$/register`, `$/unregister`, `$/reset`, `$/serial/open`, `$/serial/close`, `$/setMaxMsgSize`; **GPL-3.0** | same mechanism | [docs] |

**What this project measured about the boards:** the original 0.1 drop measured
a simulator and a Linux probe. Later, on Thor, one UNO Q answered ADB as
hostname `uno-q`, device tree `Arduino SA,Imola` with compatible `qcom,qrb2210`,
Debian 13, MemTotal 3758016 kB. That identity is recorded in [THOR.md](THOR.md).
The MCU plane in 0.1 is still the simulator.

### Corrections to the design notes this project started from

The design document from the other agent was strong and wrong in four places;
this is the record, because a charter that only repeats its sources is not
worth reading.

1. **VENTUNO Q "16 GB LPDDR5 / 64 GB eMMC", UNO Q "4 GB / 32 GB only".** The
   UNO Q is *2 or 4 GB and 16 or 32 GB by variant*; the VENTUNO Q figures are
   not on the pages we read. Both were removed from the simulator's
   declarations and are tagged [unverified] above.
2. **`QOS` as a name.** It collides with *quality of service* inside this very
   kernel (vitality, deadlines) and overclaims replacing the OS. QRoom.
3. **"`lau-shell-kernel` is free to build on."** It is not free: the name is
   already an *agent* shell kernel (tiles, ports, allowances) in the
   SuperInstance org, and a *room* kernel is a different thing. No link is
   claimed between them.
4. **The LAN protocol list (`/health /capabilities /session /room /apps
   /deploy /logs`).** Kept in spirit, changed in fact: `/deploy` became three
   explicit calls (`/apps/trial`, `/apps/promote`, `/apps/rollback`), because a
   promotion without a named trial is exactly what the kernel exists to
   refuse. See [PROTOCOL.md](PROTOCOL.md).

One more, not an error but a boundary worth writing down: `arduino-router`
is GPL-3.0 and QRoom is MIT. The bridge in P1 must talk to it **over its RPC
link** (a separate process or the serial/MessagePack transport it exposes),
never link it. That keeps QRoom's licence what it says.

## 3. The security model

Stated plainly, including what it is not.

**Pairing.** A six-digit code, stored `0600` in `state/pairing.code`, its
SHA-256 in the log. It rotates with every successful pairing; five wrong codes
lock pairing for ten seconds. A restart never resets pairing: the code on
record wins while the file still carries it; a configured or fresh code is
only used when nothing valid is on disk. *(This one was a bug first: a
configured code overrode the on-disk one on every restart, and the test
`state_survives_a_restart` caught it.)*

**Sessions.** A bearer token (32 random bytes, base64url) returned **once**;
only its hash is kept. A role fixes the ceiling of what a session may do and
`want` can only narrow it: **owner** (everything), **client** (read, operate,
logs), **agent** (read, stage, promote, rollback, logs, workspace, mcu_deploy,
model_infer, shell_exec). The owner is whoever paired as owner; the role is
what was asked, the ceiling is what it allows.

**Approvals.** Four actions are *dangerous* — `app.trial`, `app.promote`,
`app.rollback`, `shell.exec`. For a non-owner under `--approval required` they
do not run: they *wait*, as `202 approval_required` with an id. The owner
grants or declines on the page; a grant is `sha256(action ‖ args)` for one
caller — it covers exactly one call with exactly those arguments, is consumed
when used, and expires (60 s by default). There is **no tool to grant an
approval** in the MCP surface, by design: the owner decides, not the agent.

**What this is not.** `shell.exec` is a boundary *by convention*, not a
sandbox: scrubbed environment, its own process group, the workspace as cwd, a
deadline (10 s max), output capped at 64 KiB. It is **off** unless the daemon
is started with `--shell`, and even then it waits for the owner. On a board
that needs more, the systemd unit in [qroomd.service](qroomd.service) is the
honest next step (`DynamicUser`, `ProtectSystem=strict`, `PrivateTmp`).

**No TLS.** A bench daemon is for a link-local network. Terminate TLS in
front of it the day it leaves one. No CORS headers are sent: the page is
same-origin, and agents are not browsers.

**The log holds hashes, never secrets.** Codes and tokens never appear in
it (a test reads the file and checks). Approvals are ephemeral: they die with
the daemon.

## 4. What is simulated, and how

`serve --sim uno-q` (or `ventuno-q`) declares the board profile and runs the
MCU in `qroom_hal::sim`:

- **Pins and buses** exist as the profile says; a manifest is fitted against
  them and refused if it names what the board lacks.
- **The sketch** is compiled to a rule table (a fixed-size, pre-allocated
  structure in the simulator's model of the MCU) and ticks at its `tick_ms`.
- **I²C sensor**: one device at bus 1, address `0x48`, in 0.25 °C quanta.
- **Faults**: a rule that reconfigures a pin in use halts the MCU; only a reset
  recovers. Outputs hold their last state. This is the "compiles fine, crashes
  on the board" stand-in.
- **The simulated clock is live.** On a running daemon the kernel thread
  advances the simulated plane by real elapsed time (`SimClock::Live`), so a
  promoted sketch ticks on its own, `mcu.tick` moves without a trial, and the
  *wall* watchdog judges the heartbeat exactly as it judges hardware. The 0.1
  artifact — simulated time moving only during trials, which starved the
  watchdog into rolling back healthy apps about `watchdog_ms` after every
  promotion — stays honest behind `serve --sim-clock frozen`; the
  spawned-clock tests pin both legs (live survives, frozen rolls back with
  `heartbeat silent`).

Without `--sim`, the board is probed for its profile and the MCU is *still*
simulated — the daemon says so, in its banner (`"mcu_plane":"simulator"`) and
on stderr. There is no pretending.

## 5. Phases

| Phase | What | State |
| --- | --- | --- |
| **P0** | the kernel and its contract, HTTP/WebSocket/MCP/mDNS from scratch, measured on the simulator | **done — 0.1** |
| **P1 — hardware** | the `arduino-router` bridge as a separate process speaking its RPC; probes on a real UNO Q; trial/watchdog timings; a cross build that runs on the board; the shell behind a real sandbox | next |
| **P2 — model** | a live local model (llama.cpp on the MPU); a curriculum of forge runs; what the trace memory is worth across apps | after P1 |
| **P3 — ecosystem** | roles for PLATO, FLUX, quilt, exocortex, git-agent, engine-ensign; `si-chromium` as the browser | after P2 |

## 6. Traps met on the way

Each of these was a real bug in this code, found by a test, a read, or the
browser. They are recorded because they are the kind that come back.

- **JSON "depth" counted containers, not nesting.** A hand-written parser
  incremented depth on every `[`/`{` and never decremented, so *any* document
  with more than 64 containers failed to parse. Every unit test still passed,
  because none of them nested that deeply; a real snapshot does. Now a
  regression test parses a snapshot-shaped document.
- **A stage slot that never freed.** After a trial the MCU was left running
  the candidate, so the next `app.install` hit "slot stage is running". The
  kernel now restores the board after every trial.
- **Sessions inserted twice.** A pairing pushed the session live and the
  `session.open` event pushed it again; `session.close` then removed only
  one. The fold is idempotent now.
- **`systemd` would have killed the daemon at start.** `serve` stopped on
  stdin EOF, and systemd hands services `/dev/null` as stdin — EOF at once.
  Stopping on stdin is now opt-in (`--until-stdin-close`); otherwise the
  daemon runs until a signal.
- **A page that could not hear half a frame.** A WebSocket frame split across
  two TCP reads left the server waiting forever. Frames are now read whole
  from the stream once any bytes are present, and a frame that does not arrive
  whole closes the socket.
- **The page sent its own shape, not the API's.** The Stage button posted the
  manifest's keys at the top level; the kernel answered `bad_args`. Found by
  clicking it in a real browser. The page now sends `{manifest, sketch}` and
  re-reads the room after every event (it keeps no state of its own).
- **A timeout that killed only the shell.** `kill -KILL <pid>` took the shell
  and orphaned its children holding the pipes; the group must be addressed by
  its negative id.
- **A DNS parser that mis-read its own offsets.** The mDNS codec round-trips
  its own packets, which proves nothing about offsets; the fix was to parse
  hand-built packets too (compression pointers, pointers that loop) in the
  tests.

- **A "tamper" that was not one.** The last full test run before the first
  commit failed once in `qroomd`'s own test: it corrupts a log line by writing
  `0` over one hex digit of the hash — and one time in sixteen that digit
  already *was* `0`, nothing changed, and the chain correctly verified. A test
  that corrupts bytes must flip them, not set them. It does now, and it was
  rerun 60 times to prove it.

- **A core dump in the tree.** The final review found a 5 MB core file in
  `crates/qroom-core/`, staged for commit: this crate's own test binary had
  died with `SIGABRT` on its main thread at 09:26 that morning, two hours
  before the last build. The cause was never established — the binary that
  crashed was rebuilt away — so nothing is claimed. What was done: the tree
  was cleaned, core files are ignored, and the one property such a crash would
  most plausibly have broken is now pinned by a test (a million nested
  brackets on a 64 KiB stack are refused at depth 65), and by a run against
  the daemon itself.

## 7. Lineage

The idea comes from OpenRoom (MiniMax's browser-local project, MIT): a room as
a resident thing, with a thin door. What is different here is the setting —
QRoom is a board's own kernel, with Linux under it and an RTOS beside it —
and the rule that the door never owns the state. The SuperInstance fork of
OpenRoom is where the idea was found; nothing of its code is here.
