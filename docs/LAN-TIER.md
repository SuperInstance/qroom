# The LAN tier on Thor

Checked 2027-01-01 on host `thor` (Jetson AGX Thor, aarch64, Ubuntu 24.04). This note
records what the LAN tier actually did on this box: the daemon built, installed, and
served on loopback under systemd; what the receipts said; and what the public-build
scan said about the tier boundary. It does not replace [CHARTER.md](CHARTER.md). When
they disagree, the code and the measurement win.

Every claim below is a command and its output. The raw responses are in this file.

## What was installed

```
cargo build --release -p qroomd --locked
  Finished `release` profile [optimized] target(s) in 16.05s
sudo install -m 0755 -o root -g root target/release/qroomd /usr/local/bin/qroomd
```

The installed binary was checked against the artifact, not against the build log:

```
b1ba6c5210f9b373e77e79fca823fa2c  target/release/qroomd
b1ba6c5210f9b373e77e79fca823fa2c  /usr/local/bin/qroomd
```

Toolchain: cargo 1.101.0 / rustc 1.101.0, aarch64-unknown-linux-gnu. No toolchain
was installed; the workspace has zero external crates.

## The command line, and the bind

```
/usr/local/bin/qroomd --state /var/lib/qroom serve --sim uno-q --approval required --no-mdns --listen 127.0.0.1:8787
```

That is the `ExecStart` of the installed unit, `/etc/systemd/system/qroomd.service`,
copied from [qroomd.service](qroomd.service).

The banner the daemon prints on start:

```
{"room":"a5ee695b3527","listen":"http://127.0.0.1:8787","board":"uno-q","board_source":"sim","profile":null,"sim":"SIMULATION: sim board, not real pins","observation":"observations.jsonl","mcu_plane":"simulator","sim_clock":"live","approval":"required","shell":false,"pairing_code":"<redacted>","mdns":"off","state":"/var/lib/qroom","page":"http://127.0.0.1:8787/"}
```

**The bind is loopback and the LAN address was refused.** `ss -ltnp` shows
`LISTEN 127.0.0.1:8787` and nothing else on that port; every other address on the
box answered `connection refused`:

```
curl http://192.168.0.78:8787/health   -> curl: (7) Couldn't connect to server
curl http://192.168.55.1:8787/health   -> curl: (7) Couldn't connect to server
curl http://172.17.0.1:8787/health     -> curl: (7) Couldn't connect to server
curl http://127.0.0.1:8787/health     -> 200
```

The pairing code is not printed here. It is a trust root: it is on disk only as
`/var/lib/private/qroom/pairing.code` (mode 0600, owned by the unit's DynamicUser),
and `qroomd --state /var/lib/qroom pair` prints it to an operator who can read that
file. Note what the kernel does with it: the code rotates on every successful pairing
(`kernel.rs`: "the token is returned once; the code rotates"), so a code printed in a
receipt is spent by the receipt that printed it.

## The receipts

`/health` is public and minimal. `/vitals` needs a session, so it was read with a
bearer token from `POST /session`. Both probes sent a User-Agent, because a probe
without one can be refused or misread.

Before the stop (the running service):

```
GET /health
{"ok":true,"room":"a5ee695b3527","model":"uno-q","version":"0.1.0","events":4,"mcu":"running","active":null,"uptime_ms":7437,"profile":null}

GET /vitals
{"ok":true,"seq":7,"result":{"band":"nominal","meaning":"the room is comfortable","severity":0,"directive":"continue","changes":0,"sample":{"temp_c":45.539817810058594,"load":0.16987474262714386,"mem":0.30000001192092896}},"error":null,"approval_required":null}
```

After `systemctl stop` and `systemctl start`:

```
stop:    Active: inactive, port 8787 closed
start:   Active: active, MainPID 2439595, NRestarts 0
         {"room":"a5ee695b3527","listen":"http://127.0.0.1:8787",...,"pairing_code":"<redacted>","state":"/var/lib/qroom"}

GET /health
{"ok":true,"room":"a5ee695b3527","model":"uno-q","version":"0.1.0","events":9,"mcu":"running","active":null,"uptime_ms":2208,"profile":null}

GET /vitals
{"ok":true,"seq":12,"result":{"band":"nominal","meaning":"the room is comfortable","severity":0,"directive":"continue","changes":0,"sample":{"temp_c":49.889129638671875,"load":0.1482321172952652,"mem":0.30000001192092896}},"error":null,"approval_required":null}
```

Same room, same band, same receipts: the room id is a property of the state directory,
and the log folds clean across the stop (`qroomd logs --state /var/lib/qroom --limit 3`
replays from `seq 1`; `grep -c log.repaired events.log` is 0).

## The unit, and what was wrong with it

[systemd.qroomd.service](qroomd.service) as it stood on 2027-01-01 did not start. Its
`ExecStart` had no `--state`, and the daemon's default state directory is the
*relative* path `state`; under systemd the working directory is `/`, and
`ProtectSystem=strict` makes `/` read-only:

```
qroomd: cannot open the room in state: Read-only file system (os error 30)
qroomd.service: Main process exited, code=exited, status=1/FAILURE
qroomd.service: Start request repeated too quickly.
```

The unit already declares `StateDirectory=qroom` (`/var/lib/qroom`); the fix is to
point the daemon at it, and to write the loopback bind out instead of leaving it to
the default, so that a LAN room stays a visible edit of this file rather than a
silent change of posture:

```
ExecStart=/usr/local/bin/qroomd --state /var/lib/qroom serve --sim uno-q --approval required --no-mdns --listen 127.0.0.1:8787
```

With that, the unit starts, serves, and stops. The bind address was not changed to a
LAN address: the trust root is a six-digit pairing code, so the bind address is part
of the security model, and making the room a LAN room is a decision this change does
not make.

## The tier boundary, checked with teeth

The published tree is `web/`; the LAN write path is `live/`, outside it. The scan
that keeps that honest is `tools/l4-tutorials/public-build.mjs` — the same one the
`tutorials` CI job runs. On the current tree:

```
node tools/l4-tutorials/public-build.mjs
public build staged at .../dist/public
  files          61
  shell bytes    176829 (budget 2 MB)
  total bytes    412348 (shell + the recorded fixtures)
  no write-capable construct: this build cannot write.
```

The scan has teeth, which was shown on a copy of the tree in `/tmp` (never in the
repository), not asserted:

```
a copy of live/index.html placed under web/live/     -> exit 1
    live/index.html: a LAN tier file is inside the published tree

fetch(..., { method: "POST" }) injected into web/sim/qroom-sim.js -> exit 1
    sim/qroom-sim.js: a fetch with a method ("method: \"POST\"")
    sim/qroom-sim.js: a quoted write verb ("\"POST\"")
```

The only code in the repository that can issue an `approval.decide` lives in
`live/qroom-live.js` (the `method: 'POST'` calls and the `approval.decide` rpc at
line 88), and that file is structurally absent from the published tree.

## The LAN write path, exercised

The public tier is replay-only, so the page cannot show a real grant. The repo's own
smoke drives the *same* code the LAN page's buttons drive (`live/qroom-live.js`, one
code path and not a copy) against a real `qroomd` on loopback:

```
QROOMD=/usr/local/bin/qroomd node tools/l4-tutorials/live-smoke.mjs
```

It pairs an owner and an agent, installs an app, asks for a trial, gets
`202 approval_required approval #3`, has the agent try to grant itself
(`403 forbidden` — the agent does not hold `manage`), has the owner grant it, and
runs the trial: `app.trial -> 200 pass true`. The room log then holds
`approval.request`, `approval.decide` (approve=true) and `deploy.trial.end`, and the
log on disk and the log over the wire agree on 15 lines.

One check failed, and it is an artefact of this box rather than a leak: the smoke's
last assertion is "no qroomd process is left running", matched by `pgrep` on the
binary path — and the LAN tier's own service is a `/usr/local/bin/qroomd` process on
this box. The smoke's own daemon was gone (`port 8879 is free`); the only surviving
process was the LAN tier service. The assertion is written for a machine where
nothing else runs qroomd; on CI runners it passes.

## Not measured here

- **Not a LAN room.** The bind stayed on loopback. Nothing here says a LAN room works:
  that needs a deliberate bind decision and a second machine on the wire.
- **Not a real board.** The MCU plane is the simulator (`"mcu_plane":"simulator"`).
  Thor is the workshop host, not a Q room.
- **Not a bridge.** No `arduino-router` process ran here; no serial device was opened
  and no pin was driven.
- **Not an mDNS discovery.** The unit passes `--no-mdns`, and the banner says
  `"mdns":"off"`.
- **Not a durable install.** The unit is installed on this box, and the binary is in
  `/usr/local/bin`, but neither survives a reimage of the workshop host.
