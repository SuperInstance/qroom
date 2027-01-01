#!/usr/bin/env node
/* tools/l2-goldens/kat.mjs — known-answer harness for web/qroom-chain.js.
 *
 * Three-way agreement, the L2 gate:
 *   1. the walker (Web Crypto path — and the whole page-context code path)
 *   2. the recorded expectations in each fixture's manifest.json (gen/mutate.mjs,
 *      an independent node:crypto implementation of the same kernel rules)
 *   3. the real kernel: `qroomd logs` exit/stderr oracle here, and
 *      crates/qroom-core/tests/l2_golden_agreement.rs under cargo test
 *      (EventLog::open kept/dropped/reason) — the authority.
 * Plus: the float-format parity table (shared with the Rust test) and a
 * re-hashed adversarial edge table (kernel error strings verbatim).
 *
 * Usage: node kat.mjs [--repo DIR] [--qroomd BIN] [--bless] [--only NAME]
 * Run under BOTH installed nodes (thor: v22.23.4 and v24.22.2).
 * Exit 0 = 0 disagreements. The QB9 kill criterion is a walker shipped
 * without this harness — never let that happen.
 */
import { readFileSync, writeFileSync, readdirSync, existsSync, mkdirSync, rmSync, cpSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";

const HERE = dirname(fileURLToPath(import.meta.url));
const argv = process.argv.slice(2);
const arg = (n, d) => { const i = argv.indexOf("--" + n); return i >= 0 ? argv[i + 1] : d; };
const REPO = arg("repo", join(HERE, "..", ".."));
const FIXDIR = join(HERE, "fixtures");
const QROOMD = arg("qroomd", null);
const BLESS = argv.includes("--bless");
const ONLY = arg("only", null);

const GEN64 = "0".repeat(64);
const require = createRequire(import.meta.url);
const Q = require(join(REPO, "web", "qroom-chain.js"));

const enc = new TextEncoder();
let fails = 0, checks = 0;
function check(label, got, want) {
  checks += 1;
  const g = JSON.stringify(got), w = JSON.stringify(want);
  if (g !== w) {
    fails += 1;
    console.log("  FAIL " + label + "\n    got  " + g + "\n    want " + w);
    return false;
  }
  return true;
}

/* ------------------------------------------------------ fixtures (files) */
console.log("qroom-chain KAT  walker=" + Q.VERSION + "  node=" + process.version +
            (QROOMD ? "  qroomd=" + QROOMD : "  qroomd=skipped") + (BLESS ? "  [bless]" : ""));
const names = readdirSync(FIXDIR).filter((n) => existsSync(join(FIXDIR, n, "manifest.json")) && (!ONLY || n === ONLY));
for (const name of names) {
  const dir = join(FIXDIR, name);
  const man = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
  const row = [];
  let fileRes = null;
  /* file walk */
  if (man.expected && existsSync(join(dir, "events.log"))) {
    const res = fileRes = await Q.walkFile(new Uint8Array(readFileSync(join(dir, "events.log"))));
    const e = man.expected;
    check(name + " verdict", res.verdict, e.verdict);
    check(name + " records", res.records, e.records);
    check(name + " head", res.headHex, e.headHex);
    if (e.verdict === "BROKEN") {
      check(name + " kept", res.kept, e.kept);
      check(name + " dropped", res.dropped, e.dropped);
      check(name + " break", {
        seq: res.firstBreak.seq, line: res.firstBreak.line, byteOffset: res.firstBreak.byteOffset,
        reason: res.firstBreak.reason, recorded: res.firstBreak.recorded, expected: res.firstBreak.expected,
        bodySeq: res.firstBreak.bodySeq
      }, {
        seq: e.firstBreak.seq, line: e.firstBreak.line, byteOffset: e.firstBreak.byteOffset,
        reason: e.firstBreak.reason, recorded: e.firstBreak.recorded, expected: e.firstBreak.expected,
        bodySeq: e.firstBreak.bodySeq
      });
      row.push("BROKEN@" + e.firstBreak.seq);
    } else row.push("VERIFIED(" + e.records + ")");
    /* golden verdict text: stable output string */
    const txt = Q.formatVerdict(res);
    const gf = join(dir, "verdict.txt");
    if (BLESS) writeFileSync(gf, txt + "\n");
    else if (!existsSync(gf)) {
      checks += 1; fails += 1;
      console.log("  FAIL " + name + " golden-text: verdict.txt missing (run --bless intentionally)");
    } else check(name + " golden-text", txt, readFileSync(gf, "utf8").replace(/\n$/, ""));
  }
  /* wire walk */
  if (man.wire) {
    const wf = join(dir, man.wire.file);
    if (existsSync(wf)) {
      const wres = await Q.walkWire(readFileSync(wf, "utf8"));
      check(name + " wire verdict", wres.verdict, man.wire.verdict);
      if (man.wire.verdict === "VERIFIED") {
        check(name + " wire records", wres.records, man.wire.records ?? wres.records);
        check(name + " wire head", wres.headHex, man.wire.headHex ?? wres.headHex);
        /* anchored window: skip the first event, chain from its hash —
           the live-WS case the L3 page needs */
        if (fileRes && fileRes.events && fileRes.events.length > 1) {
          const ares = await Q.walkWire(readFileSync(wf, "utf8"),
            { head: fileRes.events[0].hash, fromSeq: 2 });
          check(name + " anchored wire", [ares.verdict, ares.records, ares.headHex],
                ["VERIFIED", wres.records - 1, wres.headHex]);
          const bad = await Q.walkWire(readFileSync(wf, "utf8"),
            { head: GEN64, fromSeq: 2 });
          check(name + " anchored-wrong-head", [bad.verdict, bad.firstBreak && bad.firstBreak.seq],
                ["BROKEN", 2]);
        }
      } else {
        check(name + " wire break seq", wres.firstBreak.seq, man.wire.seq ?? wres.firstBreak.seq);
        check(name + " wire break reason", wres.firstBreak.reason,
              man.wire.reason ?? wres.firstBreak.reason);
      }
      row.push("wire:" + man.wire.verdict);
    }
  }
  /* qroomd logs oracle (chain-only verifier; read-only over the file) */
  if (QROOMD && man.oracle && man.oracle.logsExit !== undefined && man.oracle.logsExit !== null && existsSync(join(dir, "events.log"))) {
    const st = join(tmpdir(), "l2-kat-" + process.pid, name);
    mkdirSync(st, { recursive: true });
    cpSync(join(dir, "events.log"), join(st, "events.log"));
    const p = spawnSync(QROOMD, ["--state", st, "logs", "--since", "1"], { encoding: "utf8" });
    check(name + " logs-exit", p.status, man.oracle.logsExit);
    if (man.oracle.logsStderr) check(name + " logs-stderr", (p.stderr || "").trim().includes(man.oracle.logsStderr), true);
    row.push("logs:" + p.status);
    rmSync(st, { recursive: true, force: true });
  }
  console.log("  " + (fails ? "·" : "✓") + " " + name.padEnd(26) + " " + row.join(" | "));
}

/* --------------------------------------------------- float parity table */
const floats = JSON.parse(readFileSync(join(HERE, "float-parity.json"), "utf8"));
for (const f of floats) check("float " + JSON.stringify(f.v), Q.rustFloat(f.v), f.s);
check("float NaN", Q.rustFloat(NaN), "null");
check("float +Inf", Q.rustFloat(Infinity), "null");
check("float -Inf", Q.rustFloat(-Infinity), "null");
console.log("  " + (fails ? "·" : "✓") + " float-parity  " + (floats.length + 3) + " vectors (shared table with the Rust test)");

/* ---------------------------------------- re-hashed adversarial edges */
/* Bodies crafted in the harness; chain hash computed correctly, so the
   kernel (and the walker) must reach the deep checks — each with its
   verbatim decode_line reason string. Genesis prev, seq 1. */
const { createHash } = await import("node:crypto");
const TAGB = enc.encode("qroom-event-v1");
function hl(prev, body) {
  const b = new Uint8Array(32 + 1 + TAGB.length + 1 + body.length + 1);
  b.set(prev, 0); b[32] = 0; b.set(TAGB, 33); b[33 + TAGB.length] = 0;
  b.set(body, 34 + TAGB.length); b[b.length - 1] = 0;
  return new Uint8Array(createHash("sha256").update(b).digest());
}
const hx = (b) => Buffer.from(b).toString("hex");
function line(bodyText, hexOverride) {
  const h = hexOverride ?? hx(hl(new Uint8Array(32), enc.encode(bodyText)));
  return enc.encode(bodyText + " " + h + "\n");
}
const F = { seq: 1, ms: 5, t: "2027-01-01T00:00:00.005Z", kind: "note", actor: "system", data: {} };
const okBody = '{"seq":1,"ms":5,"t":"2027-01-01T00:00:00.005Z","kind":"note","actor":"system","data":{}}';
const edges = [
  ["no-hash", enc.encode(okBody + "\n"), "line has no hash"],
  ["odd-hex", line(okBody, "abc"), "hash is not hex"],
  ["non-hex", line(okBody, "zz".repeat(32)), "hash is not hex"],
  ["short-hex", line(okBody, "ab".repeat(31)), "hash has the wrong length"],
  ["dup-key", line('{"seq":1,"seq":1,"ms":5,"t":"x","kind":"k","actor":"a","data":{}}'), "seq"],
  ["raw-cr-in-string", line('{"seq":1,"ms":5,"t":"x","kind":"a\rb","actor":"a","data":{}}'), "json:"],
  ["bad-number-01", line('{"seq":01,"ms":5,"t":"x","kind":"k","actor":"a","data":{}}'), "json:"],
  ["missing-data", line('{"seq":1,"ms":5,"t":"x","kind":"k","actor":"a"}'), "data"],
  ["seq-is-string", line('{"seq":"1","ms":5,"t":"x","kind":"k","actor":"a","data":{}}'), "seq"],
  ["depth-65", line('{"seq":1,"ms":5,"t":"x","kind":"k","actor":"a","data":' + "[".repeat(65) + "]".repeat(65) + "}"), "json:"],
  ["trailing-bytes", line(okBody + "x"), "json:"],
  ["seq-lie", line('{"seq":2,"ms":5,"t":"2027-01-01T00:00:00.005Z","kind":"note","actor":"system","data":{}}'), "seq 2 out of order, expected 1"],
  ["noncanonical-space", line('{"seq": 1,"ms":5,"t":"2027-01-01T00:00:00.005Z","kind":"note","actor":"system","data":{}}'), "body is not canonical (it did not round-trip)"],
  ["noncanonical-1.50", line('{"seq":1,"ms":5,"t":"2027-01-01T00:00:00.005Z","kind":"note","actor":"system","data":{"n":1.50}}'), "body is not canonical (it did not round-trip)"],
];
for (const [nm, bytes, why] of edges) {
  const res = await Q.walkFile(bytes);
  checks += 1;
  if (!(res.verdict === "BROKEN" && res.firstBreak && res.firstBreak.reason.includes(why))) {
    fails += 1;
    console.log("  FAIL edge " + nm + "\n    got  " + Q.formatVerdict(res) + "\n    want a break whose reason includes: " + why);
  } else {
    /* deep edges must all keep zero records on genesis-prev (seq 1) */
    check("edge " + nm + " kept", res.kept, 0);
  }
}
console.log("  " + (fails ? "·" : "✓") + " adversarial-edges  " + edges.length + " re-hashed forgeries");

/* walkFile io REJECT */
const rej = await Q.walkFile(null);
check("reject-io", rej.verdict, "REJECT");

console.log(fails ? "KAT FAIL: " + fails + " disagreement(s) of " + checks : "KAT PASS: 0 disagreements of " + checks + " checks");
process.exit(fails ? 1 : 0);
