# QRoom — the protocol

The wire, as implemented in 0.1. This file is checked against the code, not
the other way round: when they disagree, the code and its tests win and this
file gets fixed. Everything here was exercised by a test or by the browser in
this repository.

## 0. Ground rules

- **Everything is an action.** The page, the CLI, the WebSocket, the MCP
  server and the forge all call the same 23 actions through one gate
  (`Kernel::call`). Nothing has a private path to the board.
- **Every answer is a receipt**: `{ok, seq, result, error, approval_required}`
  and, on failure, `code` and `message` at the top as well. A refusal is data,
  not a stack trace.
- **The page is a view.** It keeps no state; after every event it reads the
  room again.
- **No TLS, no CORS.** A daemon is for a link-local network; terminate TLS in
  front of it before it leaves one.

## 1. Transport

Plain HTTP/1.1 on one TCP listener (`--listen`, default `127.0.0.1:8787`;
the room serves the LAN only when started with an explicit bind, e.g.
`--listen 0.0.0.0:8787`),
written from scratch on `std::net`:

| | |
| --- | --- |
| Versions | `HTTP/1.1` and `HTTP/1.0` (anything else is `400`); `HTTP/1.0` closes unless it asks to keep alive |
| Methods | `GET`, `POST`, `DELETE`, `OPTIONS`; `HEAD` on `/` and `/health`; others → `501` |
| Bodies | `Content-Length` only; `Transfer-Encoding` → `501`; bodies over 512 KiB → `413`; request head over 16 KiB → `413` |
| Keep-alive | on by default; `Connection: close` honoured; an idle connection is closed after 20 s |
| Concurrency | at most 32 connections; the 33rd gets `503 busy` |
| Malformed | `400 bad_request` with the reason and byte offset (`body is not valid JSON: nesting deeper than 64 at byte 96`); the connection closes |
| `Server` | `qroomd/<version>` on every response |
| `OPTIONS` | any path → `204` with `Allow` |

An unknown path is `404 not_found` ("GET / lists them"); a known path with the
wrong method is `405` with the `Allow` header.

## 2. Authentication

### Pairing — `POST /session`

```json
{ "code": "123456", "role": "agent", "name": "forge", "want": ["read", "stage"] }
```

| Field | | |
| --- | --- | --- |
| `code` | required | the six-digit pairing code |
| `role` | optional, default `client` | `owner` \| `client` \| `agent` |
| `name` | optional, default `client` | 1..=32 printable ASCII characters |
| `want` | optional | permission names; narrows the role, can never widen it |

`201` with `{session: {id, name, role, perms, opened_ms, last_seen_ms}, token}`.
The token — 32 random bytes, base64url, no padding — is shown **this once**;
only its SHA-256 is kept, so it survives a restart and never appears in a
listing.

Refusals:

| Status | Code | Meaning |
| --- | --- | --- |
| `401` | `bad_code` | wrong code (counted) |
| `429` | `locked` | five wrong codes in a row: wait 10 s (`Retry-After: 10`) |
| `400` | `bad_name` / `perms_too_wide` | name not printable; `want` above the role's ceiling (the list is in the message) |
| `503` | `too_many` | 32 sessions are open |
| `400` | `bad_request` | no `code` in the body |

**After every successful pairing the code rotates.** The new one is written to
`state/pairing.code` (mode `0600`) and its hash to the log (`pairing.rotate`).
`QROOM_STATE=<state> qroomd pair` prints it. So the trust root of a room is
*the pairing code*: whoever can read that file can pair as owner.

### Sending the token

`Authorization: Bearer <token>` on every request but the public ones, or
`?token=<token>` — which exists for one reason: a browser cannot set headers on
a WebSocket. A missing or dead token is `401 unauthenticated`.

### Closing — `DELETE /session`

Closes the calling session; `session.close` receipt `{ok, result: {closed: id}}`.

### Roles and permissions

A permission is a bit; a role fixes the ceiling a session may hold.

| Permission | What it opens |
| --- | --- |
| `read` | board profile, app list, vitality, MCU and pin/sensor state, whoami, pending approvals |
| `operate` | `hal.write`, `hal.pwm` |
| `stage` | `app.install` (writes the stage slot; never runs it) |
| `promote` | `app.trial`, `app.promote` |
| `rollback` | `app.rollback` |
| `logs` | `log.read` |
| `workspace` | `fs.list`, `fs.read`, `fs.write` |
| `mcu_deploy` | reserved for direct image pushes in the hardware phase (no action uses it in 0.1) |
| `model_infer` | `model.infer` |
| `shell_exec` | `shell.exec` (and the daemon must be started with `--shell`) |
| `manage` | `approval.decide` — owner only |

| Role | Ceiling |
| --- | --- |
| `owner` | all eleven |
| `client` | `read`, `operate`, `logs` |
| `agent` | everything but `operate` and `manage` |

## 3. The receipt

```json
{ "ok": true,  "seq": 42, "result": { }, "error": null, "approval_required": null }
{ "ok": false, "seq": 41, "result": null,
  "error": { "code": "trial_stale", "message": "the last trial was of build 9f3c… but the staged build is 07aa…; try it again" },
  "approval_required": null, "code": "trial_stale", "message": "…" }
```

`seq` is the log's sequence number *after* the call: a client that keeps the
head can prove it is current. The HTTP status follows the code:

| Status | Codes |
| --- | --- |
| `200` | success |
| `202` | a dangerous call is waiting: `approval_required` is the approval id |
| `401` | `unauthenticated` |
| `403` | `forbidden`, `approval_denied` |
| `404` | `unknown_action`, `not_found` |
| `409` | `busy`, `trial_in_progress` |
| `429` | `locked` |
| `500` | `io`, `hal`, `promote_failed`, `rollback_failed`, `shell_failed`, `kernel_gone` |
| `400` | everything else (`bad_args`, `does_not_fit`, `manifest_invalid`, `sketch_invalid`, …) |

## 4. Endpoints

| Method and path | | Calls |
| --- | --- | --- |
| `GET /health` | public | — |
| `GET /` | public | the page (single HTML file); `GET /` with no page configured → the endpoint list |
| `POST /session` | public | pairing |
| `DELETE /session` | session | `session.close` |
| `GET /room/ws` | session | WebSocket (§10) |
| `GET /capabilities` | `read` | `board.profile` |
| `GET /room` | session | the snapshot (§9) |
| `POST /rpc` | session | body `{action, args?}` → any action |
| `GET /logs?since=1&limit=200` | `logs` | `log.read` |
| `GET /apps` | `read` | `app.list` |
| `POST /apps` | `stage` | `app.install` with body `{manifest, sketch?}` |
| `POST /apps/trial` | `promote` ⚠ | `app.trial` |
| `POST /apps/promote` | `promote` ⚠ | `app.promote` |
| `POST /apps/rollback` | `rollback` ⚠ | `app.rollback` with body `{reason?}` |
| `GET /approvals` | `read` | `approval.list` |
| `POST /approvals/{id}` | `manage` | `approval.decide` with body `{approve: true\|false}` |
| `GET /vitals` | `read` | `vitality.read` |
| `GET /mcu` | `read` | `mcu.info` |
| `GET /actions` | session | the action table from the snapshot |
| `POST /forge` | session | the forge (§11) |

⚠ = dangerous: waits for the owner unless the caller *is* an owner or the
daemon runs `--approval off` (§6).

`/health` is deliberately minimal — `{ok, room, model, version, events, mcu,
active, uptime_ms}` — and names no secret: it is what a LAN browser or a
monitor may read without pairing.

## 5. Actions

| Action | Permission | Dangerous | Arguments → result |
| --- | --- | --- | --- |
| `board.profile` | read | | `null` → the board profile: `{model, arch, source, mpu, gpu, npu, mcu, os, ram_mb, storage_mb, caps, toolchains, model_tiers, unverified, probed_at}` |
| `vitality.read` | read | | `null` → `{band, meaning, severity, directive, changes, sample}` |
| `mcu.info` | read | | `null` → `{state: booting\|running\|halted, active, previous, tick, image, owned_pins, faults, last_fault, pins}` |
| `hal.read` | read | | `{pin}` → `{pin, mode, level, duty?}` |
| `hal.write` | operate | | `{pin, level: low\|high\|float}` → the pin as it reads now |
| `hal.pwm` | operate | | `{pin, duty: 0..=255}` → the pin as it reads now |
| `sensor.read` | read | | `{bus, addr}` → `{bus, addr, raw, unit: "counts"}` |
| `app.list` | read | | `null` → `{apps: […], staged, active, previous, last_trial}` |
| `app.install` | stage | | `{manifest, sketch?}` → `{app, version, digest, fit, next: "app.trial"}` |
| `app.trial` ⚠ | promote | yes | `null` → the trial report (§7.4) |
| `app.promote` ⚠ | promote | yes | `null` → `{active, previous, watchdog_ms}` |
| `app.rollback` ⚠ | rollback | yes | `{reason?}` (default `"operator"`) → `{active, previous, reason}` |
| `log.read` | logs | | `{since?, limit?}` → `{events, from, to, total}`; events with `seq > since`, `limit` default 200, at most 5000. Each event is the record body plus its chain `hash` (§8.1) |
| `log.head` | read | | `null` → `{events, head, verified}` |
| `fs.list` | workspace | | `{prefix?}` → `{files: […]}` (at most 512) |
| `fs.read` | workspace | | `{path}` → `{path, content}` |
| `fs.write` | workspace | | `{path, content}` → `{bytes…}`; at most 256 KiB |
| `model.infer` | model_infer | | `{system, user}` → `{model, text}` |
| `shell.exec` ⚠ | shell_exec | yes | `{cmd, timeout_ms?}` → `{status, stdout, stdout_truncated, stderr, stderr_truncated, …}`; `shell_disabled` unless `--shell` |
| `approval.list` | read | | `null` → `{approvals: [{id, action, requester, created_ms, expires_ms, decided}]}` |
| `approval.decide` | manage | | `{id, approve}` → `{id, approve, action}` |
| `session.whoami` | read | | `null` → the session |
| `session.close` | read | | `null` → `{closed: id}` |
| `pipeline.stage` | operate | profiled | `{stage, note?, ops?}` → `{stage, latched, mcu}` — zoo profiles only: validate the stage against the profile, run its ops, append the `pipeline.stage` event (§8.2, docs/ZOO.md) |

On a `--sim-profile` board, `hal.write`/`hal.pwm` on a **gated pin** and a
`pipeline.stage` that touches one (or is a gated stage) wait for the owner
through the same gate as a dangerous action — `202 approval_required`, one
grant, one call — even though the action itself is not listed dangerous.
A stage the profile names ungated (a `gantry-estop` estop: safety law)
never waits. Out-of-range duty is `out_of_range`; unknown pins on a profile
board are `no_pin`, named. While the room is latched, every gated act is
`latched`, and only the keyed reset clears it.

Pin modes are `unconfigured`, `input`, `output`, `pwm`. Slots are `a`, `b`,
`stage`. `hal.write` and `hal.pwm` are refused (`busy`) while a running sketch
owns the pin; `hal.*` never reaches a pin an app has claimed — that is what
the sketch's own rules are for.

Workspace paths are relative, `/`-separated, at most 4 deep; an empty segment,
`.`, `..` or a backslash is `denied` before the filesystem is touched.

`shell.exec`: a scrubbed environment (`env_clear`), its own process group, the
workspace as cwd, `cmd` at most 4096 bytes, a deadline clamped to 100 ms..=10 s
(the whole group is killed), output capped at 64 KiB. It is a boundary by
convention, not a sandbox (see CHARTER §3).

## 6. Approvals

Four actions are dangerous: `app.trial`, `app.promote`, `app.rollback`,
`shell.exec`. The gate, in order:

1. The daemon runs `--approval off`, **or** the caller's role is `owner` →
   allowed.
2. There is an approval from *this session* with *this digest*
   (`sha256(action ‖ args)`) that the owner has **granted** and that has not
   expired → allowed, and the approval is consumed: **one grant, one call**.
3. Same, but the owner **declined** → `approval_denied`, and consumed.
4. A matching request is pending → `202 approval_required` with its id.
5. Otherwise a request is appended (`approval.request {id, action, digest,
   requester, ttl_ms}`) and answered `202`.

- TTL 60 s. An undecided request that expires is removed (`approval.expire`).
- Deciding: `approval.decide` needs `manage`, i.e. an owner. `not_found` for an
  unknown id, `already_decided`, `expired`.
- While a grant is unused the page shows it as "granted — waiting for the
  call"; it is spent on exactly that call and no other.
- The caller must ask again *with the same arguments* to use a grant.

## 7. Apps

### 7.1 Manifest

```json
{ "app": "blink", "version": "0.1.0", "title": "Blink",
  "components": ["mcu"], "needs": ["rtos_sketch", "gpio_read", "gpio_write"],
  "flash_kb": 4, "ram_mb": 0, "storage_mb": 1,
  "health": { "settle_ms": 100, "heartbeat_ms": 500, "watchdog_ms": 5000, "tests": [ … ] } }
```

Validated on its own first (rule codes in the message: `app_id`, `version`,
`title`, `components`, `needs_rtos`, `flash_claim`, `health`, `health_window`,
`health_tests`, `test_name`, `test_steps`, `test_pin`, `test_wait`, `widgets`,
`widget_label`, `widget_action`, `widget_args`, `needs_gpio_write`, …):

- `app`: 1..=16 of `[a-z0-9-_]`; `version`: 1..=32 of `[A-Za-z0-9.-_+]`;
  `title` ≤ 64 characters; at least one component.
- Components: `"mcu"`, `"ui"`, `{"model": {"name", "mb"}}`, each at most once.
- An MCU component needs `rtos_sketch` in `needs`, `flash_kb ≥ 1`, and a
  `health` block: `heartbeat_ms ≥ 1`, `watchdog_ms ≥ heartbeat_ms`,
  `settle_ms ≤ 60000`, `watchdog_ms ≤ 86400000`, 1..=64 tests of 1..=64 steps.
- A model component needs `local_model` and a bundle no larger than
  `storage_mb`.
- A `ui` component needs 1..=32 widgets whose `action` is a kernel primitive
  (`hal.write`, `hal.toggle`, `hal.read`, `sensor.read`, `vitality.read`).
  *(Widgets are validated and listed in `app.list`; the 0.1 page does not yet
  render app panels — a known gap, not a promise.)*

### 7.2 Sketch — the RTOS rule table

```json
{ "name": "button-led", "tick_ms": 20,
  "inputs": [ { "name": "btn",  "digital": { "pin": "D2" } },
              { "name": "temp", "i2c": { "bus": 1, "addr": 72, "scale": 0.25, "offset": 0 } } ],
  "rules": [ { "id": "on",  "when": { "input": "btn", "op": "rise" },
               "then": [ { "set": { "pin": "LED", "level": "high" } } ] },
             { "id": "hot", "when": { "input": "temp", "op": ">", "value": 30 },
               "then": [ { "pwm": { "pin": "D9", "duty": 200 } } ] } ] }
```

| | |
| --- | --- |
| `name` | 1..=32 characters |
| `tick_ms` | 5..=1000 |
| `inputs` | at most 16; `digital {pin}` reads 1.0 high / 0.0 low; `i2c {bus, addr, scale, offset}` reads `raw * scale + offset` |
| `rules` | at most 128, evaluated in order every tick; later rules override earlier ones |
| `when` | `{input, op, value?}`; ops `>`, `>=`, `<`, `<=`, `==`, `!=`, `rise`, `fall` (`rise`/`fall` take no `value`) |
| `then` / `else` | up to 8 acts each: `{set: {pin, level}}` or `{pwm: {pin, duty}}` |

Every pin is checked against the board it will run on — the label must exist
*and* carry the needed function — so an invented pin or a PWM on a
non-PWM pin is a compile diagnostic, never a crash on the board. The output is
an `Image`: a fixed-size table plus its `claims` (input pins, output pins, PWM
pins, capabilities, buses). Its digest is `sha256` of the table's wire form;
`flash_kb` is that size rounded up to whole kB.

### 7.3 Staging — `app.install`

In order, each a named refusal:

1. `manifest_invalid` — parse and validate (above).
2. `does_not_fit` — against the board: `cap_missing`, `ram_over`,
   `storage_over`, `flash_over`, `pin_unknown` (the report is in the message).
3. `sketch_invalid` — compile; or `bad_args` when an MCU component has no sketch.
4. `flash_understated` — the image is larger than `flash_kb`; state the real size.
5. `needs_missing` — the sketch uses a capability the manifest does not declare.

Then the image goes to `state/images/<digest>.json`, the **stage slot** is
written (never booted), and `app.install {manifest, digest, fit}` is appended.
Result `{app, version, digest, fit, next: "app.trial"}`.

### 7.4 Trial — `app.trial`

Boots the stage slot and runs **the manifest's** tests on real I/O, then
puts the board back the way the log says it is (the active app is rebooted,
or the MCU is idled) — a candidate never keeps running because nobody
promoted it. `nothing_staged` when nothing is in the slot; `trial_in_progress`
when one is running (it is synchronous in 0.1, so this is defensive).

Test steps (exactly one operation per step):

| Step | Does |
| --- | --- |
| `{set: {pin, level}}` | drive an input pin — a button press |
| `{wait: {ms}}` | wait (≤ 60000) |
| `{expect: {pin, level, within_ms}}` | fail unless `pin` reads `level` within the deadline |
| `{expect_pwm: {pin, duty, within}}` | fail unless the duty is within `±within` of `duty` |
| `{sensor: {bus, addr, c}}` | make the simulated I²C sensor read `c` °C |

Report: `{app, version, digest, pass, cases: [{name, ok, detail}],
heartbeat_ok, ticks, duration_ms, fault}`. `pass` is true only if every case
passed **and** the sketch advanced its tick. Events: `deploy.trial.begin`,
`deploy.trial.end {report}` (and `mcu.restore_failed {error}` if the board
could not be restored).

### 7.5 Promote — `app.promote`

Refused by name: `nothing_staged`; `no_trial`; `trial_stale` (the last trial
was of another digest — the staged build must be the *tried* build);
`trial_failed` (the failing cases are in the message). Otherwise:
`deploy.promote.intent` → write and boot the **inactive** boot slot (`b` when
`a` is active, `a` otherwise) → `deploy.promote.commit {slot}` → watchdog
armed at the manifest's `watchdog_ms`. The old active becomes `previous`.
If the write or boot fails: `deploy.promote.abandon {reason}`, the running app
is put back, `promote_failed`.

### 7.6 Rollback and the watchdog

`app.rollback {reason?}` boots `previous` (`deploy.rollback {reason, from,
to, fault}`) and re-arms its watchdog; with no fallback it **stops** the
sketch (`to: null`) so that pins really stop moving. `nothing_running` when
nothing is active; `rollback_failed` if the fallback image is gone or will
not boot.

The watchdog watches the running sketch's tick. It rolls back when the MCU
is `halted` (reason `watchdog: <fault>`) or the tick has not advanced for
`watchdog_ms` (reason `watchdog: heartbeat silent for N ms`). After a
rollback there is nothing to fall back to, so a bad build is never the
fallback: **a bad app can inconvenience a board, never brick it.**

## 8. The event log

One line per event in `state/events.log`:

```
<json body> <hex sha-256>\n
```

with `body = {"seq":n,"ms":<monotonic>,"t":"<ISO-8601>","kind":"…","actor":"…","data":{…}}`
and

```
hash_n = sha256(hash_{n-1} ‖ 0x00 ‖ "qroom-event-v1" ‖ 0x00 ‖ body_n ‖ 0x00)   hash_0 = 32 zero bytes
```

(`sha256_parts` writes a single `0x00` after every part, so no two different
part lists can hash alike — see `crates/qroom-core/src/codec.rs`. An
independent verifier must include those separators; a 2026-12-31 audit
recomputed a live chain byte-for-byte with this formula.)

So a changed, removed or reordered line breaks every later line. Each event is
`fsync`ed before its call returns. On open the log is verified line by line
and **replay stops at the first break — nothing after it is kept or trusted**;
the repair is **reported**: `log.repaired {kept, dropped, reason}`. A torn tail
(power cut mid-write) reports `partial trailing line`; a changed line reports
`hash mismatch: the line or an earlier one was changed`. If the surviving
prefix lost its `room.open`, the next open mints a new room id — an edited
past cannot inherit a room (this matches CHARTER; the code, CHARTER and the
tests say the same thing). Bodies are canonical: a hand-written line whose
body is valid JSON and hashes correctly but is not the event's own
serialization (spacing, number form, a `seq` that disagrees with its position)
is refused at that line like any other break, so the fold and the verifier can
never disagree about a line. One kernel thread owns the log; concurrent
appenders are out of scope by design. `QROOM_STATE=<state> qroomd logs
--since N` prints events while verifying the chain (exit 1 on a break).

### 8.1 Event hashes on the wire

Every event object the daemon ships — in `log.read` results, in the
WebSocket event frames, and therefore in the MCP `app_logs` passthrough —
carries the fields of the body **plus `hash`**: the hex chain hash of its
line, exactly the number the `qroomd logs` verifier recomputes.

A live record from the Thor P1 run (2026-12-31), room `7bd331ce6a29`. The
line in `state/events.log`:

```
{"seq":12,"ms":2207,"t":"2027-01-01T05:05:58.967Z","kind":"deploy.promote.commit","actor":"owner#1","data":{"slot":"a"}} 4c29cce6a6d964c8e13b57563dae1dca0b3132f6b82793a3ca76a7e500622032
```

The same record on the wire — `log.read` result event, `GET /logs`, or a
WebSocket event frame (field order: the body fields, then `hash`):

```json
{"seq":12,"ms":2207,"t":"2027-01-01T05:05:58.967Z","kind":"deploy.promote.commit","actor":"owner#1","data":{"slot":"a"},"hash":"4c29cce6a6d964c8e13b57563dae1dca0b3132f6b82793a3ca76a7e500622032"}
```

`hash` is the hex chain hash of the line — `sha256(prev ‖ 0x00 ‖
"qroom-event-v1" ‖ 0x00 ‖ body ‖ 0x00)` over seq 11's hash, §8. The example
above was recomputed byte-for-byte by an independent Python walker; the
same chain made `qroomd logs` exit 0 on that file.

The addition is purely additive: old clients ignore `hash`; the body fields
and the file format did not change. A page or spreadsheet can now verify
liveness by walking `hash`es (each event's `hash` = `sha256(prev ‖ 0x00 ‖
"qroom-event-v1" ‖ 0x00 ‖ body ‖ 0x00)` — §8) instead of polling
`log.head`, and the JS chain walker can be KAT'd against `qroomd logs`
using the same values. Receipts (call responses) keep `seq` only.

| Kind | Data | When |
| --- | --- | --- |
| `room.open` | `{room, board, version}` | the first open of this log; fixes the room id |
| `pairing.rotate` | `{hash}` | the code changed (never the code) |
| `pairing.failed` | `{failures, lock_until_ms, why}` | a wrong code |
| `session.open` | `{id, name, role, perms, token_hash}` | a pairing |
| `session.close` | `{id}` | |
| `presence.join` / `presence.leave` | `{session, sessions}` | page and CLI presence |
| `app.install` | `{manifest, digest, fit}` | |
| `deploy.trial.begin` / `.end` | the deployed app / `{report}` | |
| `deploy.promote.intent` / `.commit` / `.abandon` | the deployed app / `{slot}` / `{reason}` | |
| `deploy.rollback` | `{reason, from, to, fault}` | by an operator or `watchdog` |
| `approval.request` / `.decide` / `.expire` | `{id, action, digest, requester, ttl_ms}` / `{id, approve, by}` / `{id}` | |
| `vitality.band` | `{band, name, temp_c, load, mem}` | once per band change |
| `mcu.reconcile` | `{flashed, missing, booted, error, active, previous, staged}` | at every start: images back in slots, the active app booted |
| `mcu.restore_failed` | `{error}` | the board could not be put back after a trial |
| `forge.begin` / `forge.trace` | the task / the trace (§11) | |
| `kernel.start` / `kernel.stop` | `{approval, shell}` / `{reason: shutdown\|exit}` | |
| `log.repaired` | `{kept, dropped, reason}` | |
| `experience.unavailable` | `{message}` | the trace memory could not be read |

`actor` is `system`, `watchdog`, or `<role>#<session id>`. `seq` is 1-based.

### 8.2 The observation tape (`observations.jsonl`)

Pin state is not in the room log — writes and sim ticks are MCU-plane truth
(CHARTER). The observation tape is the side record that closes that gap on
simulated boards: `qroom_core::log::EventLog` reused as a second chain, its
own genesis, the same `<json> <hash>` line discipline, torn tails cut and
reported (`obs.repaired`). It is a tape, not the room: backups of the room
are still copies of the state directory, and the room log never waits on it.

Each line is an `obs.frame` by `system` with
`data: {trigger, stage?, pin?, mcu}` — `mcu` being the full `mcu.info`
self-description including every pin (`{pin, mode, level, duty?}`).
Triggers: `reconcile` (boot), `operate` (pin writes), `deploy`
(trial/promote/rollback), `stage` (a pipeline stage ran), `tick` (≈ once a
second on the wall clock while the kernel runs). A frame identical to the
last is not written again. Frames ride `/room/ws` with
`"observation": true` (§10); `qroomd logs --observations` prints them with
the same chain walk as `logs`.

**Limits** — replay reconstructs a frame's state, never a motion between
frames; identical consecutive frames prove only that the state held;
analog truth is duty 0..=255 and ternary levels (no encoders, no odometry);
a frame that cannot be written is dropped (the chain stays valid, the gap
shows in `seq`/`ms`); with a sketch running the tape grows ≈ 1 MB per 20
minutes and 0.1 does not rotate it. The rendering law follows: draw only
what a frame proves.

## 9. Snapshot and health

`GET /room` (and the first WebSocket frame) is the whole room in one object:

| Field | |
| --- | --- |
| `room`, `version`, `uptime_ms` | |
| `board` | `{model, source, arch, mcu, caps}` |
| `vitality` | as `vitality.read` |
| `mcu` | as `mcu.info` |
| `apps` | as `app.list` |
| `approvals` | as `approval.list` |
| `sessions`, `subscribers` | open sessions; live event streams |
| `log` | `{events, head, verified}` |
| `policy` | `{approval: required\|off, shell}` |
| `experience` | the trace memory's summary, or `null` |
| `forge_runs` | |
| `profile` | zoo rooms only: `{id, label, sim, pipeline, gate_operate_on, gated_stages, ungated_stages, keyed_stages, key_pin, latched}` — the room's sim profile, slim (§8.2, docs/ZOO.md); `null` otherwise |
| `actions` | the table in §5: `{name, perm, dangerous, doc}` |

Vitality bands: `nominal`, `warm`, `hot`, `critical`, with hysteresis 0.08
and, by default, warn/critical at 65/80 °C, 0.85/0.97 load, 0.85/0.97 memory.
The directive for new forge work is `continue` in nominal and warm, `defer` in
hot, `refuse` in critical. The kernel samples vitality every ~2 s (every 8th
250 ms tick): on a simulated board the values are a synthetic drift, on a
probed one they come from `/proc` and `/sys`.

## 10. WebSocket — `GET /room/ws`

RFC 6455, from scratch. `Sec-WebSocket-Version` must be `13` (else `400
bad_handshake` + `Sec-WebSocket-Version: 13`); a plain GET is `426
upgrade_required`. Offer the subprotocol `qroom-v1`; it is echoed when offered.
Client frames **must** be masked; text frames only, at most 64 KiB each;
fragmented messages are reassembled.

The session, in order:

1. The server sends the **snapshot** (one text frame, as `GET /room`).
2. Then every event as it is appended — the same object as `log.read` returns:
   the record body plus its chain `hash` and `seq` (§8.1), so a page can verify
   liveness from the stream alone, without polling the log file. Observation
   tape frames (§8.2) ride the same stream with `"observation": true` added;
   their `seq` numbers the tape's own chain, not the room log's.
3. A client text frame `{"id": 7, "action": "hal.read", "args": {"pin": "D2"}}`
   gets the receipt with `id` copied in.
4. The server pings every 20 s (`hb`) and answers pings with pongs.

Close codes: `1000` normal ("server stopping" at shutdown, "bye" on the
client's close, "kernel gone" when the kernel thread ends), `1002` protocol
(not JSON, no `action`, a binary frame, or a frame that did not arrive whole),
`1007` invalid UTF-8, `1009` over size.

## 11. The forge — `POST /forge`

The unattended loop: a model writes a sketch against the board profile, the
kernel stages it, trials it, promotes it or feeds the diagnostics back, and
records a trace. It **refuses while approvals are required** (`forge_deferred`
when vitality says defer, `forge_refused` when critical, `no_model` when the
daemon has no `--model`).

```json
{ "app": "nightlight", "version": "0.1.0", "title": "Night light",
  "brief": "The LED comes on while the button (D2) is pressed and is off otherwise. Tick every 20 ms.",
  "ram_mb": 0, "storage_mb": 1, "flash_kb": 4, "max_attempts": 3,
  "health": { … the manifest's health block … } }
```

Required: `app`, `version`, `flash_kb`, `health`, `brief` (1..=4000
characters). `max_attempts` 1..=8, default 3. The `health` block is the
**operator's**; the model is shown it and its tests are stamped into the
manifest unchanged — the model can never write its own acceptance tests.

`200` with the trace, or a receipt:

```json
{ "app", "version", "digest", "caps": ["gpio_read", "gpio_write", "rtos_sketch"],
  "outcome": "promoted" | "trial_failed" | "not_built",
  "attempts", "compile_errors": ["…"], "tests": [["button", true]],
  "duration_ms", "reason", "model", "at" }
```

Traces append to `state/experience.jsonl` and are recalled by capability tags,
so the next task on similar hardware starts from what worked. A refused run
spends **zero** model calls.

The model endpoint is OpenAI-compatible over plain HTTP
(`--model NAME=http://host:port/v1/chat/completions`, optional `--model-token`);
the reply is `choices[0].message.content`.

## 12. MCP — `qroomd --room http://host:port --token $T mcp`

JSON-RPC 2.0, newline-delimited on stdio (lines up to 256 KiB), protocol
`2024-11-05`, server `qroom-mcp`. The process is a *broker*: every tool call is
the daemon's own action over `POST /rpc`, with the token's permissions — an
MCP client can do nothing the token cannot. Methods: `initialize`, `ping`,
`tools/list`, `tools/call`; notifications get no reply. Errors: `-32700`
parse, `-32600` invalid request, `-32601` no method, `-32602` bad params,
`-32000` transport.

| Tool | Action | Arguments |
| --- | --- | --- |
| `board_profile` | `board.profile` | |
| `vitals` | `vitality.read` | |
| `mcu_info` | `mcu.info` | |
| `hal_read` | `hal.read` | `pin` |
| `hal_write` | `hal.write` | `pin`, `level` |
| `hal_pwm` | `hal.pwm` | `pin`, `duty` |
| `app_list` | `app.list` | |
| `app_stage` | `app.install` | `manifest`, `sketch` |
| `app_trial` ⚠ | `app.trial` | |
| `app_promote` ⚠ | `app.promote` | |
| `app_rollback` ⚠ | `app.rollback` | `reason?` |
| `app_logs` | `log.read` | `since?`, `limit?` |
| `fs_list` / `fs_read` / `fs_write` | `fs.*` | |
| `model_infer` | `model.infer` | `system`, `user` |
| `approvals_pending` | `approval.list` | |

A tool result is `{content: [{type: "text", text: <the receipt, as JSON>}],
isError}`. **There is no tool that grants an approval**: `shell.exec` is not
exposed either. When a receipt says `approval_required`, the agent tells its
user and stops; the owner decides on the page.

## 13. mDNS — `_qroom._tcp.local`

With mDNS on (default; `--no-mdns` to disable) the daemon announces on
`224.0.0.251:5353`, at start and every 30 s, one packet of four records, TTL
120:

| Type | Name | Data |
| --- | --- | --- |
| `PTR` | `_qroom._tcp.local.` | `<instance>._qroom._tcp.local.` |
| `SRV` | `<instance>._qroom._tcp.local.` | port, target `<instance>.local.` |
| `TXT` | same | `room=<id>`, `model=<board>`, `version=<x.y.z>` |
| `A` | `<instance>.local.` | the host's IPv4 |

`<instance>` is `--instance NAME`, else the host name, else `qroom`. `qroomd
discover --seconds 2` sends a PTR query for the service with the
unicast-response bit and collects answers.

A limit worth knowing: `std` has no socket options, so this code sets none —
no `SO_REUSEADDR`, no loopback control. The daemon binds 5353 **only if nothing
else holds it** (then it also answers queries: mode `listen+announce`); if an
avahi is there it announces from an ephemeral port and answers nothing (mode
`announce`), and browsers still find it because their question is answered
by the periodic announcement. The banner's `"mdns"` field says which.

## 14. The CLI

```
qroomd <command> [options]      global: --state DIR  --room http://host:port  --token BEARER
                                 env:     QROOM_STATE               QROOM_ROOM              QROOM_TOKEN
```

| Command | | Reads |
| --- | --- | --- |
| `serve` | the daemon | — |
| `probe [--sim MODEL] [--sim-profile NAME]` | the board profile, or a whole zoo profile, as JSON | the machine |
| `pair` | the current pairing code | `state/pairing.code` |
| `logs [--since N] [--limit N] [--observations]` | the log, chain verified; `--observations` prints the observation tape instead | `state/events.log` · `state/observations.jsonl` |
| `rpc <action> [JSON]` | one action | a daemon |
| `apps` · `install <file>` · `trial` · `promote` · `rollback [--reason WHY]` | the lifecycle | a daemon |
| `forge <task.json>` | the forge | a daemon |
| `mcp` | MCP on stdio | a daemon |
| `discover [--seconds 2]` | rooms on the LAN | the LAN |
| `whoami` | the session a token opens | a daemon |
| `version` · `help` | | |

`serve` flags: `--listen ADDR` (default `127.0.0.1:8787`; pass `--listen
0.0.0.0:8787` or a LAN address to opt in to serving the room from other
machines), `--approval
required|off` (default `required`), `--shell`, `--sim uno-q|ventuno-q
[--ram MB --storage MB]`, `--sim-clock live|frozen` (default `live`: the
kernel thread advances the simulated MCU plane by real elapsed time, so a
promoted sketch heartbeats on its own and the wall watchdog sees it; `frozen`
keeps the 0.1 artifact where only trials advance simulated time, which rolls
a healthy app back about `watchdog_ms` after promotion), `--sim-profile NAME`
(`uno-q|arm-6dof|rover-2wd|forge-line|gantry-estop`: the room becomes one
hardware-zoo sim profile — one piece, one daemon, one state directory;
mutually exclusive with `--sim`, docs/ZOO.md), `--model NAME=http://…`, `--model-token`, `--pairing-code 123456`, `--no-mdns`,
`--instance NAME`, `--until-stdin-close`.

A remote command needs `--room` and `--token` (or the environment); an unknown
flag is refused with the nearest known one ("did you mean --approval?").
Every command prints JSON on stdout and diagnostics on stderr; the exit code is
0 on `ok`, 1 on a refusal, 2 on a usage error.

`serve` prints one banner line — `{room, listen, board, board_source,
profile, sim, observation, mcu_plane, sim_clock, approval, shell, pairing_code,
mdns, state, page}` (`profile` is the zoo id or null; `sim` is the standing
simulation label; `observation` names the tape file) — and the pairing
code in it is the only time it is shown there: after the first pairing it has
rotated, and `qroomd pair` is how to read the current one. It runs until a
signal; `--until-stdin-close` is for tests and supervisors only (systemd hands a
service `/dev/null` as stdin, which is EOF at once).

## 15. The state directory

```
state/
  events.log        the log — the only record of what happened
  pairing.code      the current code, mode 0600 (the log holds its hash)
  images/<digest>.json   every compiled image, by digest
  experience.jsonl  forge traces
  workspace/        the agents' workspace (fs.*, shell.exec cwd)
```

Delete the directory and the room is gone; copy it and the room is there,
exactly — same id, same apps, same sessions, same log — on any board with the
same profile.
