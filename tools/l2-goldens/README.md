# tools/l2-goldens — KAT harness for `web/qroom-chain.js`

The L2 gate (QB9 kill criterion: **never ship the walker without the KAT**).
The walker is the replay tier's trust core: a browser folds and verifies a
room's `events.log` (or a live WS/`log.read` window) with byte-parity
to the Rust kernel. This directory proves that parity against the real thing.

## Three-way agreement

| Side | What it is | Runs |
| --- | --- | --- |
| `web/qroom-chain.js` | the walker: Web Crypto (`crypto.subtle`) or `node:crypto`, one code path | browsers + node 22/24 |
| `gen/mutate.mjs` expectations | an INDEPENDENT node:crypto re-implementation of `decode_line`'s rules, recorded in each fixture's `manifest.json` | node |
| the kernel | `crates/qroom-core/tests/l2_golden_agreement.rs` (`EventLog::open` kept/dropped/reason/head on a temp copy of every fixture) + the `qroomd logs --since 1` exit-code oracle | cargo / qroomd |

0 disagreements across every fixture x node 22 x node 24 x kernel-agreement =
the gate. The kernels' canonical dialect (preimage, separators, number
spelling, round-trip rule) is ported from `log.rs` / `codec.rs` / `json.rs` —
see "canon dialect" below; the shared `float-parity.json` table pins the
trickiest part (Rust `f64` Display written positionally from JS) on both sides.

## Running

    cargo build -p qroomd                                  # the oracle
    node tools/l2-goldens/kat.mjs --qroomd target/debug/qroomd   # walk + manifest + logs oracle
    ~/.nvm/versions/node/v22.23.4/bin/node tools/l2-goldens/kat.mjs --qroomd target/debug/qroomd
    cargo test -p qroom-core --test l2_golden_agreement      # kernel authority
    node tools/l2-goldens/browser-stub.mjs                   # page-context path, no browser

`kat.mjs --bless` (re)writes each fixture's `verdict.txt` golden; the harness
then pins the walker's VERDICT TEXT for stability (L3 renders from the same
strings). Machine expectations always come from `manifest.json`, never from
the walker itself.

## Regenerating fixtures

    bash tools/l2-goldens/gen/capture.sh [PORT_BASE]   # runs 4 real rooms on 127.0.0.1, then kills every daemon
    node tools/l2-goldens/gen/mutate.mjs               # cuts fixtures/ from ~/qroom-scratch-l2/raw

`capture.sh` needs the built `target/debug/qroomd`. It binds 127.0.0.1 only,
stops every daemon by stdin-EOF (graceful `kernel.stop`), and writes
`pgrep-after.txt` / `ss-after.txt` receipts. The derived (broken) fixtures are
deterministic surgical mutations of the intact room A arc — each manifest
records the exact mutation and the expected kernel cut point.

## Fixture classes

intact (real kernel output): `intact-live-ticks` (live sim clock, promoted
blink, idle past watchdog; carries the wire sample + observation receipts),
`intact-rollback-arc` (frozen-clock watchdog rollback), `deny-approval-arc`
(pairing.failed, approval.request, owner DENIAL, perm-refused client rollback),
`unicode-crlf-intact` (CRLF + é/😀 + `<img src=x onerror=alert(1)>` as log
DATA — must VERIFY, no false positives).

broken / adversarial: `byte-flip-hashdigit`, `hash-mismatch-valid-json`
(wrong preimage formula), `body-seq-offbyone-rehashed` (P1 hole #1 — the
chain-only `qroomd logs oracle passes it, kernel+walker cut it),
`noncanonical-body-rehashed` (P1 hole #2), `stale-suffix-replay`,
`truncated-midline` (partial tail cut-and-report), `truncated-lineboundary`
(VERIFIED — honest limitation below), `empty-file`, `wire-flip` (wire-mode
class).

## REPLAY-banner fields (QB9)

Every `manifest.json` carries the fields the sim page's REPLAY banner must
show: `provenance.recorded` (ISO-8601 of the capture), `kernelVersion` +
`kernelSha` (the `int/p1-base` integration head), `logSha256`, and
`observationSha256` where an observation sample exists (L2 ships the two
`/mcu` tick samples of room A as `observation.jsonl`; L1 still owes the real
observation tape).

## Honest limits (the walker proves chain integrity, not length or pins)

- **Pin state is NOT in the room log.** `hal.write`/`hal.pwm`/sim ticks are
  MCU-plane truth; replay of `events.log` alone cannot reconstruct motion.
  A truthful replay page pairs the log with the observation tape (QB9/P1 §6).
- **A clean line-boundary shortening is indistinguishable** from a room that
  simply ended there — the chain proves integrity, not length. Anchor to an
  external head (`log.head` from `/room`, or any later wire event's `hash`);
  `walkWire(…, {head, fromSeq})` exists for exactly that.
- **`qroomd logs` is a chain-only oracle:** it never checks the body's own
  `seq`, the schema, or canonical round-trip. Fixtures
  `body-seq-offbyone-rehashed` and `noncanonical-body-rehashed` PASS it
  (exit 0) while the kernel and the walker cut them. The recorded
  `oracle.logsExit` per manifest encodes this — walker-vs-kernel agreement,
  not walker-vs-logs agreement, is the gate.
- **A full-history re-hash with canonical bodies is out of reach** for any
  hash chain without a root of trust (attacker who can rewrite the whole
  file AND knows the room id): same era note as the audit's L-3; a length
  commitment is a design-lane call.
- **JS↔Rust shortest-digit ties:** both sides select shortest-round-trip
  digits; an equidistant two-digit case could in principle disagree. The
  shared table (generated from the kernel's own `Json::n(v).to_string()`)
  covers the practical bands; data payloads reaching the log come from the
  kernel writer anyway, so the walker only ever re-emits what it parsed.
- Web Crypto needs a secure context in browsers (https/localhost) — the
  replay page must be served that way; node >=19 has it as a global.

## Captured kernel quirk (report-only, not fixed here)

`log.read`'s `since` is a SKIP COUNT, not an inclusive floor: `since=1`
returns from seq 2 (drops the first event). `qroomd logs --since N` is
inclusive. Wire captures here use `since=0`. Flagged for the author lane.
