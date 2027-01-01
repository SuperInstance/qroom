#!/usr/bin/env node
/* tools/l2-goldens/gen/mutate.mjs — cut the golden fixture set from the raw
 * room captures of gen/capture.sh.
 *
 * Chain maths here are an INDEPENDENT second implementation (node:crypto,
 * not the walker) — the three-way KAT is walker vs this table vs the real
 * kernel (crates/qroom-core/tests/l2_golden_agreement.rs + `qroomd logs`).
 * If a manifest expectation is wrong, the cargo test fails; fix the
 * expectation against the kernel, never the kernel against this file.
 *
 * Usage: node tools/l2-goldens/gen/mutate.mjs   (RAW and FIXDIR overridable)
 */
import { readFileSync, writeFileSync, mkdirSync, rmSync, existsSync, statSync } from "node:fs";
import { createHash } from "node:crypto";
import { homedir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const GOLD = join(HERE, "..");
const REPO = join(GOLD, "..", "..");
const RAW = process.env.RAW || join(homedir(), "qroom-scratch-l2", "raw");
const FIX = process.env.FIXDIR || join(GOLD, "fixtures");

const enc = new TextEncoder();
const TAGB = enc.encode("qroom-event-v1");
const GENESIS = new Uint8Array(32);
const sha = (b) => new Uint8Array(createHash("sha256").update(b).digest());
const hex = (b) => Buffer.from(b).toString("hex");
function hashLine(prev, body) {
  const buf = new Uint8Array(32 + 1 + TAGB.length + 1 + body.length + 1);
  let o = 0;
  buf.set(prev, o); o += 32; buf[o++] = 0;
  buf.set(TAGB, o); o += TAGB.length; buf[o++] = 0;
  buf.set(body, o); o += body.length; buf[o] = 0;
  return sha(buf);
}
function concatBytes(parts) {
  const total = parts.reduce((n, x) => n + x.length, 0);
  const out = new Uint8Array(total);
  let o = 0;
  for (const p of parts) { out.set(p, o); o += p.length; }
  return out;
}

function lines(bytes) {
  const out = [];
  let start = 0;
  for (let i = 0; i < bytes.length; i++) {
    if (bytes[i] === 0x0a) { out.push({ start, end: i, partial: false }); start = i + 1; }
  }
  if (start < bytes.length) out.push({ start, end: bytes.length, partial: true });
  return out;
}
function lineText(bytes, ln) { return Buffer.from(bytes.subarray(ln.start, ln.end)).toString("utf8"); }

/* Kernel decode_line semantics, second implementation (order matters). */
function simWalk(bytes) {
  const ls = lines(bytes);
  let prev = GENESIS, kept = 0, headHex = hex(GENESIS);
  let broke = null, cutAt = null;
  for (let i = 0; i < ls.length; i++) {
    const ln = ls[i];
    const expect = kept + 1;
    if (ln.partial) {
      broke = { seq: expect, line: i + 1, byteOffset: ln.start, reason: "partial trailing line",
                recorded: null, expected: null, bodySeq: null };
      cutAt = ln.start;
      break;
    }
    const line = bytes.subarray(ln.start, ln.end);
    let sp = -1;
    for (let k = line.length - 1; k >= 0; k--) if (line[k] === 0x20) { sp = k; break; }
    if (sp < 0) { broke = { seq: expect, line: i + 1, byteOffset: ln.start, reason: "line has no hash", recorded: null, expected: null, bodySeq: null }; cutAt = ln.start; break; }
    const body = line.subarray(0, sp);
    const hashText = Buffer.from(line.subarray(sp + 1)).toString("utf8");
    if (!/^(?:[0-9a-fA-F]{2})+$/.test(hashText)) { broke = { seq: expect, line: i + 1, byteOffset: ln.start, reason: "hash is not hex", recorded: null, expected: null, bodySeq: null }; cutAt = ln.start; break; }
    const stored = new Uint8Array(hashText.length / 2);
    for (let k = 0; k < stored.length; k++) stored[k] = parseInt(hashText.substr(k * 2, 2), 16);
    if (stored.length !== 32) { broke = { seq: expect, line: i + 1, byteOffset: ln.start, reason: "hash has the wrong length", recorded: null, expected: null, bodySeq: null }; cutAt = ln.start; break; }
    const computed = hashLine(prev, body);
    const cHex = hex(computed), rHex = hashText.toLowerCase();
    if (cHex !== rHex) { broke = { seq: expect, line: i + 1, byteOffset: ln.start, reason: "hash mismatch: the line or an earlier one was changed", recorded: rHex, expected: cHex, bodySeq: null }; cutAt = ln.start; break; }
    let v;
    try { v = JSON.parse(Buffer.from(body).toString("utf8")); }
    catch { broke = { seq: expect, line: i + 1, byteOffset: ln.start, reason: "body is not valid JSON", recorded: rHex, expected: cHex, bodySeq: null }; cutAt = ln.start; break; }
    const bs = v.seq;
    if (typeof bs !== "number" || !Number.isInteger(bs) || bs < 0 || bs > 4294967295)
      { broke = { seq: expect, line: i + 1, byteOffset: ln.start, reason: "seq", recorded: rHex, expected: cHex, bodySeq: null }; cutAt = ln.start; break; }
    if (bs !== expect) { broke = { seq: expect, line: i + 1, byteOffset: ln.start, reason: "seq " + bs + " out of order, expected " + expect, recorded: rHex, expected: cHex, bodySeq: bs }; cutAt = ln.start; break; }
    const canon = JSON.stringify({ seq: v.seq, ms: v.ms, t: v.t, kind: v.kind, actor: v.actor, data: v.data });
    if (canon !== Buffer.from(body).toString("utf8")) { broke = { seq: expect, line: i + 1, byteOffset: ln.start, reason: "body is not canonical (it did not round-trip)", recorded: rHex, expected: cHex, bodySeq: bs }; cutAt = ln.start; break; }
    prev = computed; headHex = cHex; kept += 1;
  }
  if (!broke) return { verdict: "VERIFIED", records: kept, headHex, kept, dropped: 0, recovered: false, reason: null, firstBreak: null };
  const rest = bytes.subarray(cutAt);
  let dropped = 0;
  for (const b of rest) if (b === 0x0a) dropped += 1;
  if (rest.length > 0 && rest[rest.length - 1] !== 0x0a) dropped += 1;
  return { verdict: "BROKEN", records: kept, headHex, kept, dropped, recovered: true,
           reason: broke.reason, firstBreak: broke };
}

const meta = readFileSync(join(RAW, "capture.meta"), "utf8").trim().split(/\s+/);
const KERNEL_SHA = meta[0], KERNEL_VER = meta[1], CAPTURED = meta[2];
const readRaw = (p) => readFileSync(join(RAW, p));
const has = (p) => existsSync(join(RAW, p));
const roomIds = {};
for (const L of ["A", "B", "C", "D"])
  { try { roomIds[L] = JSON.parse(Buffer.from(readRaw("banner-" + L + ".json")).toString("utf8")).room; } catch { /* noop */ } }

const A = new Uint8Array(readRaw("A-events.log"));
const A_SIM = simWalk(A);

/* ---------------------------- intact classes (real kernel output) ------- */
function intactFixture(name, letter, after) {
  const bytes = new Uint8Array(readRaw(letter + "-events.log"));
  const sim = simWalk(bytes);
  const notes = after ? after(name, bytes, sim) : {};
  return { name, letter, bytes, sim, notes };
}

const fixtures = [];

fixtures.push(intactFixture("intact-live-ticks", "A", () => {
  const obs = enc.encode(
    Buffer.from(readRaw("A-mcu-1.json")).toString("utf8").trim() + "\n" +
    Buffer.from(readRaw("A-mcu-2.json")).toString("utf8").trim() + "\n");
  /* the wire receipt was fetched before the graceful stop, so it carries
     the first n events — expectation derives from the receipt's own length
     plus the file chain's head at that point (independent of the walker) */
  const doc = JSON.parse(Buffer.from(readRaw("A-wire.json")).toString("utf8"));
  const evs = doc.result.events;
  const nWire = evs.length;
  if (evs[0].seq !== 1) throw new Error("wire window does not start at seq 1 (since=0 gives skip(0))");
  let prev = GENESIS, i = 0;
  for (const ln of lines(A)) {
    if (i >= nWire) break;
    const t = lineText(A, ln);
    const sp = t.lastIndexOf(" ");
    prev = hashLine(prev, enc.encode(t.slice(0, sp)));
    i += 1;
  }
  return { files: [["observation.jsonl", obs], ["wire-live.json", readRaw("A-wire.json")],
                   ["logs-oracle.out", readRaw("A-logs-oracle.out")]],
           observationSha256: hex(sha(obs)),
           wire: { file: "wire-live.json", verdict: "VERIFIED", records: nWire, headHex: hex(prev) },
           mutation: "intact real-kernel room: live sim clock, promoted blink, idle past watchdog, graceful stop; mcu.tick grew 2 -> 205 between the two observation samples without any trial"
         };
}));
fixtures.push(intactFixture("intact-rollback-arc", "B", () => ({
  files: [["logs-oracle.out", readRaw("B-logs-oracle.out")]],
  mutation: "intact real-kernel arc: promote on the live clock, stop, restart --sim-clock frozen, the wall watchdog appends deploy.rollback, stop"
})));
fixtures.push(intactFixture("deny-approval-arc", "C", () => ({
  files: [["logs-oracle.out", readRaw("C-logs-oracle.out")]],
  mutation: "intact real-kernel arc: bad pairing code (pairing.failed), owner+agent+client sessions, dangerous app.trial from the agent queues approval.request, owner DENIES it (approval.decide approve:false), client's app.rollback refused for lack of permission (receipt, no state)"
})));
fixtures.push(intactFixture("unicode-crlf-intact", "D", () => ({
  files: [["manifest-source.json", readFileSync(join(REPO, "tools/l2-goldens/gen/blink-unicode.json"))]],
  mutation: "intact real-kernel room whose app.install carries CRLF, é/😀, and <img src=x onerror=alert(1)> as data: must VERIFY, no false positive"
})));

/* ---------------------------- broken classes (mutations of A) ----------- */
const lsA = lines(A);
const nA = lsA.length; // all complete
function pickLine(want) { return Math.max(2, Math.min(want, nA - 1)) - 1; }

function bytesOfTexts(texts) {
  const out = [];
  for (const t of texts) { out.push(enc.encode(t), Uint8Array.from([0x0a])); }
  return concatBytes(out);
}

function rehashFrom(texts, fromIdx) {
  let prev = GENESIS;
  for (let i = 0; i < texts.length; i++) {
    const sp = texts[i].lastIndexOf(" ");
    const body = texts[i].slice(0, sp);
    const h = hashLine(prev, enc.encode(body));
    texts[i] = body + " " + hex(h);
    prev = h;
    if (i >= fromIdx) { /* keep walking: prev feeds the next line */ void fromIdx; }
  }
  return bytesOfTexts(texts);
}

function mutant(name, build) {
  const { bytes, notes } = build();
  fixtures.push({ name, letter: "A", bytes, sim: simWalk(bytes), notes });
}

mutant("byte-flip-hashdigit", () => {
  const idx = pickLine(5);
  const texts = lsA.map((ln) => lineText(A, ln));
  const sp = texts[idx].lastIndexOf(" ");
  const hp = sp + 1 + 10;
  const ch = texts[idx][hp];
  texts[idx] = texts[idx].slice(0, hp) + (ch === "0" ? "1" : "0") + texts[idx].slice(hp + 1);
  return { bytes: bytesOfTexts(texts),
    notes: { mutation: "one hex digit of line " + (idx + 1) + "'s stored hash flipped mid-file (0<->1 trap so the digit always changes); every later line is downstream" } };
});

mutant("hash-mismatch-valid-json", () => {
  const idx = pickLine(6);
  const ln = lsA[idx];
  const line = A.subarray(ln.start, ln.end);
  const sp = line.lastIndexOf(0x20);
  const body = Uint8Array.from(line.subarray(0, sp));
  let at = -1;
  for (let k = 6; k < body.length - 6; k++) {
    const c = body[k];
    if ((c >= 0x61 && c <= 0x7a) || (c >= 0x41 && c <= 0x5a)) { at = k; break; }
  }
  if (at < 0) throw new Error("no ascii letter byte to case-flip");
  const nb = Uint8Array.from(body);
  nb[at] = nb[at] ^ 0x20; // case flip stays ASCII -> body stays valid JSON
  const newLine = concatBytes([nb, enc.encode(" " + hex(sha(nb)))]); // sha256(body): WRONG preimage (no prev, no tag, no separators)
  const out = [];
  for (let i = 0; i < lsA.length; i++) {
    out.push(i === idx ? newLine : A.subarray(lsA[i].start, lsA[i].end), Uint8Array.from([0x0a]));
  }
  return { bytes: concatBytes(out),
    notes: { mutation: "body case-flipped mid-line (still valid, canonical JSON) and the recorded hash replaced by plain sha256(body) — a right-looking hash from the wrong preimage formula" } };
});

mutant("body-seq-offbyone-rehashed", () => {
  const idx = pickLine(8);
  const texts = lsA.map((ln) => lineText(A, ln));
  const sp = texts[idx].lastIndexOf(" ");
  let body = texts[idx].slice(0, sp);
  const m = /"seq":(\d+)/.exec(body);
  if (!m) throw new Error("no seq field");
  body = body.replace('"seq":' + m[1], '"seq":' + String(Number(m[1]) + 1));
  texts[idx] = body + " deadbeef";
  return { bytes: rehashFrom(texts, idx),
    notes: { mutation: "body seq +1, chain hashes recomputed correctly — P1 hole #1: `qroomd logs` (chain-only) passes this file (exit 0); EventLog::open cuts at the line; the walker must side with the kernel" } };
});

mutant("noncanonical-body-rehashed", () => {
  const idx = pickLine(4);
  const texts = lsA.map((ln) => lineText(A, ln));
  const sp = texts[idx].lastIndexOf(" ");
  let body = texts[idx].slice(0, sp);
  const at = body.indexOf(":") + 1;
  body = body.slice(0, at) + " " + body.slice(at); // "seq":1 -> "seq": 1
  texts[idx] = body + " deadbeef";
  return { bytes: rehashFrom(texts, idx),
    notes: { mutation: "a space inserted after the first colon, chain re-hashed — P1 hole #2: valid JSON, right hash, non-canonical body; the kernel cuts with the round-trip reason, `qroomd logs` passes (exit 0)" } };
});

mutant("stale-suffix-replay", () => {
  const src = lsA[2];
  const append = concatBytes([A.subarray(src.start, src.end), Uint8Array.from([0x0a])]);
  return { bytes: concatBytes([A, append]),
    notes: { mutation: "a previously-valid line from position 3 re-appended after the head (old-suffix replay, P1 battery class)" } };
});

mutant("truncated-midline", () => {
  const last = lsA[lsA.length - 1];
  return { bytes: Uint8Array.from(A.subarray(0, last.end - 6)),
    notes: { mutation: "the last line cut 6 bytes short of its newline (power-loss mid-append): prefix verifies, partial trailing line reported" } };
});

mutant("truncated-lineboundary", () => {
  const cut = lsA[lsA.length - 2];
  return { bytes: Uint8Array.from(A.subarray(0, cut.end + 1)),
    notes: { mutation: "the last complete line removed — chain-consistent shortening; VERIFIED by design. Honest limitation (QB9/P1): integrity proves no length — distinguishing this needs an external head anchor (log.head or a wire hash)" } };
});

mutant("empty-file", () => ({
  bytes: new Uint8Array(0),
  notes: { mutation: "zero bytes — the kernel opens clean and the walker VERIFIES records=0 at the genesis head; `qroomd logs` exits 1 (\"no events\"), a documented oracle divergence, not a chain disagreement" }
}));

mutant("wire-flip", () => {
  const wire = Buffer.from(readRaw("A-wire.json")).toString("utf8");
  const at = wire.indexOf('"hash":"');
  if (at < 0) throw new Error("wire sample has no per-event hash");
  const hp = at + 8;
  const ch = wire[hp];
  const flipped = wire.slice(0, hp) + (ch === "0" ? "1" : "0") + wire.slice(hp + 1);
  const bytes = new Uint8Array(0);
  return { bytes, wireOnly: enc.encode(flipped),
    notes: { mutation: "first wire event's hash digit flipped in the captured GET /logs receipt; the intact payload walks VERIFIED (see intact-live-ticks), this must cut at seq 1" } };
});

/* ------------------------------- write out ------------------------------ */
rmSync(FIX, { recursive: true, force: true });
mkdirSync(FIX, { recursive: true });

const summary = [];
for (const fx of fixtures) {
  const dir = join(FIX, fx.name);
  mkdirSync(dir, { recursive: true });
  const sim = simWalk(fx.bytes);
  const extraFiles = (fx.notes && fx.notes.files) || [];
  for (const [fn, data] of extraFiles) writeFileSync(join(dir, fn), data);
  const wireOnly = fx.name === "wire-flip";
  if (!wireOnly) writeFileSync(join(dir, "events.log"), fx.bytes);
  if (fx.notes && fx.notes.wireOnly) writeFileSync(join(dir, "wire-live.json"), fx.notes.wireOnly);
  const manifest = {
    name: fx.name,
    schema: "qroom-l2-fixture/v1",
    source: fx.name === "empty-file" ? "synthetic (zero bytes)" : fx.name === "wire-flip" ? "A-wire.json (GET /logs capture)" : fx.letter + "-events.log (real qroomd)",
    room: roomIds[fx.letter] || (fx.name === "wire-flip" ? roomIds.A : null),
    provenance: {
      kernelVersion: KERNEL_VER,
      kernelSha: KERNEL_SHA,
      recorded: (() => { try { return new Date(statSync(join(RAW, (fx.name === "wire-flip" ? "A" : fx.letter) + "-events.log")).mtime).toISOString().replace(/\.\d+Z$/, "Z"); } catch { return CAPTURED; } })(),
      commands: "tools/l2-goldens/gen/capture.sh (rooms A-D) + gen/mutate.mjs for derived classes",
      logSha256: wireOnly ? null : hex(sha(fx.bytes)),
      observationSha256: (fx.notes && fx.notes.observationSha256) || null
    },
    expected: wireOnly ? null : {
      verdict: sim.verdict,
      records: sim.records,
      headHex: sim.headHex,
      kept: sim.kept,
      dropped: sim.dropped,
      recovered: sim.recovered,
      reason: sim.reason,
      firstBreak: sim.firstBreak
    },
    wire: (fx.notes && fx.notes.wire) || (fx.name === "wire-flip"
      ? { file: "wire-live.json", verdict: "BROKEN", seq: 1,
          reason: "hash mismatch: the line or an earlier one was changed" }
      : undefined),
    oracle: {},
    notes: (fx.notes && fx.notes.mutation) || "intact real-kernel capture"
  };
  const o = manifest.oracle;
  if (fx.name === "empty-file") o.logsExit = null, o.logs = "n/a: `qroomd logs` reports \"no events\" and exits 1 on an empty log while both the kernel and the walker VERIFY records=0 — documented oracle divergence, not a disagreement";
  else if (["body-seq-offbyone-rehashed", "noncanonical-body-rehashed"].includes(fx.name)) o.logsExit = 0, o.logs = "the logs oracle is chain-only and PASSES this file; kernel + walker cut it (P1 holes #1/#2) — the walker must never trust the chain oracle alone";
  else if (sim.verdict === "BROKEN") o.logsExit = 1, o.logs = "breaks at event " + sim.firstBreak.seq + " (line " + sim.firstBreak.line + ")";
  else o.logsExit = 0, o.logs = "exit 0, bodies printed";
  writeFileSync(join(dir, "manifest.json"), JSON.stringify(manifest, null, 1) + "\n");
  summary.push({ name: fx.name, verdict: sim.verdict, records: sim.records,
                 brk: sim.firstBreak ? (sim.firstBreak.seq + ":" + sim.firstBreak.reason) : "",
                 sha: (manifest.provenance.logSha256 || "—").slice(0, 12) });
}
console.table(summary);
console.log("A: " + A_SIM.records + " records, head " + A_SIM.headHex);
