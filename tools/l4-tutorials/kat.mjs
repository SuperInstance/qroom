#!/usr/bin/env node
/* tools/l4-tutorials/kat.mjs — the L4 tutorials' own KAT.
 *
 * The tutorials are NARRATION, and narration that nobody checks is decoration.
 * This harness drives the page's OWN code path (web/sim/qroom-tutorials.js,
 * the same file the browser loads) over the seven recorded tutorial bundles
 * and asserts:
 *
 *   - every fixture carries the QB9 §2.5 per-fixture contract: kernel
 *     version, date, log sha256, observation sha256, profile id, and the
 *     sentence SIMULATION — and the digests match the bytes on disk
 *   - every claim a lesson makes is TRUE against the walked chain and the
 *     walked observation tape (the KAT fails loudly when narration and data
 *     disagree)
 *   - a step that carries no claim says so in its own text
 *   - T5 tampers a SANDBOX COPY: the recorded file on disk is byte-identical
 *     after the tutorial has run, the chain breaks AT the tampered byte, and
 *     nothing past the break is exposed
 *   - a claim that a pin moved is only ever made when TWO tape frames say so
 *   - the public build cannot write (tools/l4-tutorials/public-build.mjs)
 *   - the canonical summaries are byte-stable against committed goldens
 *
 * The L1/L2/L3 fixtures are READ, never written. Nothing here mutates data.
 *
 * Usage: node tools/l4-tutorials/kat.mjs [--bless]
 */
import { readFileSync, writeFileSync, existsSync, mkdirSync, statSync, readdirSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import { createServer } from "node:http";
import { createHash } from "node:crypto";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, "..", "..");
const require = createRequire(import.meta.url);
const QroomTutorials = require(join(REPO, "web", "sim", "qroom-tutorials.js"));
const QroomChain = require(join(REPO, "web", "qroom-chain.js"));

const BLESS = process.argv.includes("--bless");
const GOLDEN_DIR = join(HERE, "golden");
const TUTORIALS = join(REPO, "web", "sim", "tutorials");

let checks = 0;
let failures = 0;

function ok(cond, what) {
  checks += 1;
  if (!cond) {
    failures += 1;
    console.log("  FAIL " + what);
  }
  return !!cond;
}

function eq(got, want, what) {
  const same = got === want;
  checks += 1;
  if (!same) {
    failures += 1;
    console.log("  FAIL " + what + "\n    got:  " + JSON.stringify(got) + "\n    want: " + JSON.stringify(want));
  }
  return same;
}

function readBytes(p) {
  return new Uint8Array(readFileSync(p));
}

const sha256 = (b) => createHash("sha256").update(b).digest("hex");

async function loadBundle(dir) {
  const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
  const bytes = {};
  for (const n of ["events.log", "observations.jsonl", "calls.jsonl", "profile.json", "mcp-tools.json"]) {
    const p = join(dir, n);
    if (existsSync(p)) bytes[n] = readBytes(p);
  }
  return { manifest, bytes };
}

/* --------------------------------------------------------------- the run */

console.log("qroom L4 tutorials KAT — the page's own code path, node");

const index = JSON.parse(readFileSync(join(TUTORIALS, "index.json"), "utf8"));
const list = index.tutorials || [];
eq(QroomTutorials.LESSONS.length, 7, "there are seven lessons");
eq(list.length, 7, "the tutorial index lists seven bundles");
eq(QroomTutorials.LESSONS.map((l) => l.id).join(","), "T1,T2,T3,T4,T5,T6,T7",
   "the lessons are T1..T7 in order");

/* the index and the lessons agree on the bundles */
for (const lesson of QroomTutorials.LESSONS) {
  const entry = list.filter((b) => b.id === lesson.bundle)[0];
  ok(entry !== undefined, lesson.id + ": the index lists the bundle " + lesson.bundle);
  if (entry) eq(entry.lesson, lesson.id, lesson.id + ": the index names the lesson");
}

let totalSteps = 0;
let totalClaims = 0;
let totalFailed = 0;
let totalUnchecked = 0;
const summaries = {};

for (const lesson of QroomTutorials.LESSONS) {
  const dir = join(TUTORIALS, lesson.bundle);
  const bundle = await loadBundle(dir);
  const model = await QroomTutorials.buildTutorialModel(bundle);
  const verdict = await QroomTutorials.evaluateLesson(lesson, model);

  console.log("- " + lesson.id + " " + lesson.title + " (" + lesson.bundle + ")");

  /* the model is allowed to draw at all */
  eq(model.ok, true, lesson.id + ": the model is allowed to draw");
  eq(model.log.verdict, "VERIFIED", lesson.id + ": the room log verified");
  eq(model.tape.verdict, "VERIFIED", lesson.id + ": the observation tape verified");
  ok(model.log.records > 0, lesson.id + ": the log has events");
  ok(model.tape.records > 0, lesson.id + ": the tape has frames");

  /* ---- the QB9 §2.5 per-fixture contract ---- */
  const contract = model.manifest.contract;
  ok(contract !== undefined, lesson.id + ": the manifest carries a contract block");
  for (const field of ["kernel_version", "date", "log_sha256", "observation_sha256", "profile_id", "simulation"]) {
    ok(contract && contract[field] !== undefined && contract[field] !== null && contract[field] !== "",
       lesson.id + ": the contract carries " + field);
  }
  eq(contract.simulation, "SIMULATION", lesson.id + ": the contract carries the sentence SIMULATION");
  eq(contract.log_sha256, sha256(bundle.bytes["events.log"]),
     lesson.id + ": the contract log_sha256 is the log on disk");
  eq(contract.observation_sha256, sha256(bundle.bytes["observations.jsonl"]),
     lesson.id + ": the contract observation_sha256 is the tape on disk");
  eq(contract.profile_id, model.profileId, lesson.id + ": the contract profile_id is the profile file's id");

  /* the manifest's digests match the bytes */
  for (const [name, entry] of Object.entries(model.manifest.files || {})) {
    eq(model.digests[name], entry.sha256, lesson.id + ": " + name + " matches the manifest digest");
  }

  /* ---- the narration is checked against the data ---- */
  totalSteps += verdict.steps.length;
  for (const step of verdict.steps) {
    ok(typeof step.text === "string" && step.text.length > 20,
       lesson.id + ": " + step.id + " carries its narration");
    if (step.claims.length === 0) {
      /* a step that cannot be checked must say so IN ITS OWN TEXT */
      totalUnchecked += 1;
      ok(/NOT MACHINE-CHECKED/i.test(step.text),
         lesson.id + ": " + step.id + " has no claim, so its own text must say it is not machine-checked");
    } else {
      totalClaims += step.claims.length;
      for (const c of step.claims) {
        checks += 1;
        if (c.status !== "pass") {
          failures += 1;
          totalFailed += 1;
          console.log("  FAIL " + lesson.id + " " + step.id + " claim " + c.id + " (" + c.type + "): " + c.evidence);
        }
      }
    }
  }
  eq(verdict.failed, 0, lesson.id + ": every machine-checked claim holds");
  eq(verdict.steps.filter((s) => s.status === "fail").length, 0,
     lesson.id + ": no step failed");

  /* ---- the KILL CRITERIA, checked ---- */
  /* 1. a tutorial whose narration claims a pin moved and whose observation
        tape does not: the pin_moved claim only passes on TWO frames */
  for (const step of verdict.steps) {
    for (const c of step.claims) {
      if (c.type !== "pin_moved") continue;
      ok(c.detail !== null && c.detail.from !== undefined && c.detail.to !== undefined,
         lesson.id + ": " + c.id + " a pin_moved claim must name the two frames it moved between");
      ok(c.detail && c.detail.from.seq < c.detail.to.seq,
         lesson.id + ": " + c.id + " a pin_moved claim must name two frames in order");
    }
  }

  /* 2. T5 tampers a SANDBOX COPY only */
  if (lesson.id === "T5") {
    const before = sha256(readBytes(join(dir, "events.log")));
    /* run the tamper again, on the same model the page uses */
    const walk = await QroomTutorials.walkTampered(model.tamper);
    ok(walk !== null, "T5: the tampered copy walked");
    eq(walk.verdict, "BROKEN", "T5: the tampered copy does not verify");
    eq(walk.firstBreak.seq, 17, "T5: the chain stops at record 17");
    eq(model.tamper.target.byte_offset, 4291, "T5: the flipped byte is at offset 4291");
    ok(walk.byte_in_broken_line, "T5: the flipped byte is inside the broken line");
    eq(walk.kept, 16, "T5: 16 records are kept");
    eq(model.tamper.copy === model.tamper.original, false, "T5: the tamper worked on a COPY, not the recorded bytes");
    let diffs = 0;
    for (let i = 0; i < model.tamper.copy.length; i++) {
      if (model.tamper.copy[i] !== model.tamper.original[i]) diffs += 1;
    }
    eq(diffs, 1, "T5: the copy differs in exactly one byte");
    /* nothing past the break is exposed */
    const brk = walk.firstBreak.seq;
    ok((model.keptRows || []).every((r) => r.seq < brk),
       "T5: no stage row at or past the break is exposed");
    ok(walk.events.every((e) => e.seq < brk),
       "T5: no record at or past the break is exposed");
    /* the recorded file on disk is untouched after the tutorial ran */
    const after = sha256(readBytes(join(dir, "events.log")));
    eq(after, before, "T5: the recorded events.log on disk is byte-identical after the tamper");
    eq(after, model.manifest.files["events.log"].sha256,
       "T5: the recorded events.log still matches its manifest digest");
    /* the trust boundary is drawn at the flipped byte */
    ok(model.tamper.target.byte_offset >= walk.firstBreak.byteOffset &&
       model.tamper.target.byte_offset < walk.firstBreak.byteOffset + walk.line_length,
       "T5: the trust boundary sits inside the broken line");
  }

  /* the canonical summary is byte-stable */
  const summary = QroomTutorials.canonicalTutorialSummary(model, verdict);
  summaries[lesson.id] = summary;
  const goldenPath = join(GOLDEN_DIR, lesson.id + ".summary.txt");
  if (BLESS) {
    mkdirSync(GOLDEN_DIR, { recursive: true });
    writeFileSync(goldenPath, summary);
    console.log("  blessed " + goldenPath);
  } else if (existsSync(goldenPath)) {
    eq(summary, readFileSync(goldenPath, "utf8"), lesson.id + ": the canonical summary is byte-stable");
  } else {
    failures += 1;
    checks += 1;
    console.log("  FAIL " + lesson.id + ": no golden at " + goldenPath + " (run with --bless)");
  }
}

/* ---- every step of every lesson is machine-checked, or says so ---- */
ok(totalUnchecked <= 2, "at most two steps in the whole course are unchecked (" + totalUnchecked + ")");
ok(totalClaims >= 100, "the course makes at least a hundred machine-checked claims (" + totalClaims + ")");

/* ---- the public build structurally cannot write ---- */
console.log("- the public build (tools/l4-tutorials/public-build.mjs)");
const pub = await import("./public-build.mjs");
const built = await pub.buildPublicBuild(join(REPO, "web"));
eq(built.writes.length, 0, "the public build holds no write-capable file");
eq(built.forbidden.length, 0, "the public build holds no write-capable construct: " + built.forbidden.join(", "));
ok(built.totalBytes < 2 * 1024 * 1024,
   "the public shell is under the 2 MB house budget (" + built.totalBytes + " bytes)");
ok(built.files.every((f) => !/^live\//.test(f.path)),
   "the public build holds no LAN tier file");

/* the write path is ONE file, and it is outside the published tree */
const writeFiles = [];
for (const root of ["web", "live"]) {
  const base = join(REPO, root);
  if (!existsSync(base)) continue;
  const stack = [base];
  while (stack.length) {
    const dir = stack.pop();
    for (const name of readdirSync(dir)) {
      const p = join(dir, name);
      if (statSync(p).isDirectory()) { stack.push(p); continue; }
      if (!/\.(js|html|mjs)$/.test(name)) continue;
      const text = readFileSync(p, "utf8");
      if (/XMLHttpRequest|sendBeacon|method\s*:\s*['"`](GET|POST|PUT|PATCH|DELETE)['"`]|['"`](POST|PUT|PATCH|DELETE)['"`]/i.test(text)) {
        writeFiles.push(root + "/" + p.slice(base.length + 1));
      }
    }
  }
}
eq(writeFiles.join(","), "live/qroom-live.js",
   "the ONLY write-capable file in the shipped code is the LAN tier's qroom-live.js");
ok(!writeFiles.some((f) => f.startsWith("web/")),
   "nothing under web/ (the published tree) can write");

/* ---- the page works when it is actually SERVED ---- */
console.log("- the tutorial page, served over HTTP on 127.0.0.1 (the default fetch path)");
const SIM_DIR = join(REPO, "web", "sim");
const server = createServer((req, res) => {
  const rel = decodeURIComponent(String(req.url).split("?")[0]).replace(/^[/]+/, "");
  const p = join(SIM_DIR, rel);
  if (!p.startsWith(SIM_DIR) || !existsSync(p) || !statSync(p).isFile()) {
    res.writeHead(404, { "content-type": "text/plain" });
    res.end("not found");
    return;
  }
  res.writeHead(200, { "content-type": "text/plain; charset=utf-8" });
  res.end(readFileSync(p));
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const port = server.address().port;
eq(server.address().address, "127.0.0.1", "the test server binds 127.0.0.1 only");
const served = await QroomTutorials.boot({
  doc: null,
  basePath: "http://127.0.0.1:" + port + "/tutorials/",
  lessonId: "T5"
});
eq(served.model.ok, true, "the served page builds its model over HTTP");
eq(served.verdict.failed, 0, "the served page's claims all hold");
ok(served.verdict.checked > 0, "the served page machine-checked something");
eq(served.model.tamperedWalk.verdict, "BROKEN", "the served page's tampered copy is BROKEN");
await new Promise((resolve) => server.close(resolve));

/* ----------------------------------------------------------------- done */

console.log("");
console.log("L4 TUTORIALS KAT: " + checks + " checks, " + failures + " failures" +
  " (" + totalSteps + " steps, " + totalClaims + " machine-checked claims, " +
  totalUnchecked + " unchecked, " + totalFailed + " failed)");
process.exit(failures === 0 ? 0 : 1);
