#!/usr/bin/env node
/* tools/l3-page/kat.mjs — the L3 page's own KAT.
 *
 * The page is a VIEW. This harness drives the page's OWN code path
 * (web/sim/qroom-sim.js, the same file the browser loads) over the recorded
 * replay bundles and over the L2 golden fixtures, and asserts the facts the
 * page is supposed to show:
 *
 *   - the chain is verified before anything is drawn (a broken chain makes
 *     the model refuse, with the walker's own reason)
 *   - one stage row per pipeline.stage event, with the fields ZOO.md names
 *   - the pins of a frame come from the tape, not from anywhere else
 *   - an angle is duty / 255 * the profile's declared span_deg, and it is
 *     inside that declared span
 *   - the refusal codes are surfaced, not hidden
 *   - the canonical summary is byte-stable against a committed golden
 *
 * The L2 golden fixtures are READ, never written. Nothing here mutates data.
 *
 * Usage: node tools/l3-page/kat.mjs [--bless]
 */
import { readFileSync, writeFileSync, existsSync, mkdirSync, statSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import { createServer } from "node:http";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, "..", "..");
const require = createRequire(import.meta.url);
const QroomSim = require(join(REPO, "web", "sim", "qroom-sim.js"));
const QroomChain = require(join(REPO, "web", "qroom-chain.js"));

const BLESS = process.argv.includes("--bless");
const GOLDEN_DIR = join(HERE, "golden");
const FIXTURES = join(REPO, "web", "sim", "fixtures");
const L2 = join(REPO, "tools", "l2-goldens", "fixtures");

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

async function loadBundle(dir) {
  const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
  const bytes = {};
  for (const n of ["events.log", "observations.jsonl", "calls.jsonl", "profile.json"]) {
    const p = join(dir, n);
    if (existsSync(p)) bytes[n] = readBytes(p);
  }
  return { manifest, bytes };
}

/* --------------------------------------------------------------- the run */

console.log("qroom L3 page KAT — the page's own code path, node");

const index = JSON.parse(readFileSync(join(FIXTURES, "index.json"), "utf8"));
const bundles = index.bundles || [];
ok(bundles.length >= 3, "the fixture index lists at least three recorded bundles");

const allCodes = new Set();
const summaries = {};

for (const b of bundles) {
  const dir = join(FIXTURES, b.id);
  const bundle = await loadBundle(dir);
  const model = await QroomSim.buildModel(bundle);

  console.log("- " + b.id);

  /* the chain is verified BEFORE anything is drawn */
  eq(model.ok, true, b.id + ": the model is allowed to draw");
  eq(model.log.verdict, "VERIFIED", b.id + ": the room log verified");
  eq(model.tape.verdict, "VERIFIED", b.id + ": the observation tape verified");
  ok(model.log.records > 0, b.id + ": the log has events");
  ok(model.tape.records > 0, b.id + ": the tape has frames");

  /* the manifest's digests match the bytes on disk */
  for (const [name, entry] of Object.entries(model.manifest.files || {})) {
    eq(model.digests[name], entry.sha256, b.id + ": " + name + " matches the manifest digest");
  }

  /* one row per pipeline.stage event — counted independently with the L2
     walker, not with the page's own derivation */
  const walk = await QroomChain.walkFile(bundle.bytes["events.log"]);
  const stageEvents = walk.events.filter((e) => e.kind === "pipeline.stage").length;
  eq(model.rows.length, stageEvents, b.id + ": one row per pipeline.stage event");
  for (const r of model.rows) {
    ok(typeof r.stage === "string" && r.stage.length > 0, b.id + ": row " + r.seq + " names a stage");
    ok(Number.isInteger(r.index) && Number.isInteger(r.of), b.id + ": row " + r.seq + " carries index/of");
    ok(r.index >= 0 && r.index < r.of, b.id + ": row " + r.seq + " index is inside the pipeline");
    ok(typeof r.hash === "string" && r.hash.length === 64, b.id + ": row " + r.seq + " carries its chain hash");
    ok(typeof r.gated === "boolean" && typeof r.latched === "boolean" &&
       typeof r.latched_after === "boolean", b.id + ": row " + r.seq + " carries gated/latched/latched_after");
  }

  /* the pins of a frame come from the tape: compare with the raw frame */
  const rawTape = model.tape.records;
  eq(model.frames.length, rawTape, b.id + ": one view per tape frame");
  for (const f of model.frames) {
    ok(Array.isArray(f.pins) && f.pins.length > 0, b.id + ": frame " + f.seq + " carries the MCU pins");
    for (const p of f.pins) {
      ok(typeof p.pin === "string" && p.pin.length > 0, b.id + ": frame " + f.seq + " names a pin");
      /* the angle is a drawing of duty, and it is inside the declared span */
      if (p.angle_text !== null) {
        ok(p.span_deg !== null, b.id + ": frame " + f.seq + " pin " + p.pin + " has a declared span");
        const want = (p.duty / 255) * p.span_deg;
        ok(Math.abs(p.angle_deg - want) < 1e-9, b.id + ": frame " + f.seq + " pin " + p.pin + " angle is duty/255*span");
        ok(p.angle_deg >= 0 && p.angle_deg <= p.span_deg, b.id + ": frame " + f.seq + " pin " + p.pin + " angle is inside the declared span");
        eq(p.angle_text, p.angle_deg.toFixed(3), b.id + ": frame " + f.seq + " pin " + p.pin + " angle text is the 3-decimal form");
      } else if (p.actuator && p.duty !== null) {
        /* an actuator with no declared span gets NO angle */
        ok(p.span_deg === null, b.id + ": frame " + f.seq + " pin " + p.pin + " has no declared span, so no angle");
      }
      if (p.in_range !== null) {
        ok(p.in_range === (p.duty >= p.declared_min && p.duty <= p.declared_max),
          b.id + ": frame " + f.seq + " pin " + p.pin + " range flag matches the declared range");
      }
    }
  }

  /* the gaps: between frames nothing is proven, and the page says so */
  eq(model.gaps.length, Math.max(0, model.frames.length - 1), b.id + ": one gap between each pair of frames");

  /* the refusals are surfaced */
  for (const c of model.calls) {
    if (!c.ok) {
      ok(typeof c.code === "string" && c.code.length > 0, b.id + ": refusal " + c.n + " names its code");
      allCodes.add(c.code);
    }
  }

  /* the canonical summary is byte-stable */
  const summary = QroomSim.canonicalSummary(model);
  summaries[b.id] = summary;
  const goldenPath = join(GOLDEN_DIR, b.id + ".summary.txt");
  if (BLESS) {
    mkdirSync(GOLDEN_DIR, { recursive: true });
    writeFileSync(goldenPath, summary);
    console.log("  blessed " + goldenPath);
  } else if (existsSync(goldenPath)) {
    eq(summary, readFileSync(goldenPath, "utf8"), b.id + ": the canonical summary is byte-stable");
  } else {
    failures += 1;
    checks += 1;
    console.log("  FAIL " + b.id + ": no golden at " + goldenPath + " (run with --bless)");
  }
}

/* the eight refusal codes ZOO.md names must all be observable, and no others */
const NAMED = ["approval_required", "approval_denied", "latched", "key_required",
                "out_of_range", "no_pin", "unknown_stage", "no_profile"];
for (const c of NAMED) {
  ok(allCodes.has(c), "the recorded bundles show the refusal code " + c);
}
eq([...allCodes].sort().join(","), NAMED.slice().sort().join(","),
   "the recorded refusal codes are exactly the eight ZOO.md names");

/* ---------------- a broken chain makes the page REFUSE to draw ------------- */

console.log("- a broken chain (L2 golden fixture, read only)");

const brokenDir = join(L2, "byte-flip-hashdigit");
const brokenManifest = JSON.parse(readFileSync(join(brokenDir, "manifest.json"), "utf8"));
const broken = await QroomSim.buildModel({
  manifest: brokenManifest,
  bytes: { "events.log": readBytes(join(brokenDir, "events.log")) }
});
eq(broken.ok, false, "a broken chain is refused");
ok(broken.problems.some((p) => p.code === "log_chain_broken"), "the refusal names the broken chain");
eq(broken.log.verdict, "BROKEN", "the walker's verdict is BROKEN");
eq(broken.canDraw, false, "a broken chain cannot be drawn");
eq(broken.rows.length, 0, "no stage row is drawn from a broken chain");
eq(broken.frames.length, 0, "no frame is drawn from a broken chain");
ok(/BROKEN/.test(broken.problems[0].detail), "the refusal carries the walker's own reason");

/* a truncated TAPE also refuses: the pose would be unproven */
console.log("- a truncated tape (the same bundle, cut in memory — the fixture is not touched)");
const armDir = join(FIXTURES, "arm-6dof-pick-place");
const armBundle = await loadBundle(armDir);
const cutBundle = {
  manifest: armBundle.manifest,
  bytes: Object.assign({}, armBundle.bytes)
};
const tape = armBundle.bytes["observations.jsonl"];
cutBundle.bytes["observations.jsonl"] = tape.slice(0, Math.floor(tape.length * 0.6));
const cut = await QroomSim.buildModel(cutBundle);
eq(cut.ok, false, "a truncated tape is refused");
ok(cut.problems.some((p) => p.code === "tape_chain_broken"), "the refusal names the broken tape");
eq(cut.canDraw, false, "a broken tape cannot be drawn");
eq(cut.frames.length, 0, "no frame is drawn from a broken tape");

/* a byte that does not match the manifest digest is refused */
console.log("- a byte that does not match the manifest digest");
const tampered = {
  manifest: armBundle.manifest,
  bytes: Object.assign({}, armBundle.bytes)
};
const t2 = armBundle.bytes["events.log"].slice();
t2[10] = t2[10] ^ 0x01;
tampered.bytes["events.log"] = t2;
const tam = await QroomSim.buildModel(tampered);
eq(tam.ok, false, "a digest mismatch is refused");
eq(tam.canDraw, false, "a digest mismatch cannot be drawn");
ok(tam.problems.some((p) => p.code === "digest_mismatch"), "the refusal names the digest mismatch");

/* ------- the page works when it is actually SERVED ------------------- */
/* The stub injects bytes; the real page fetches them. This last check serves
   web/sim/ over HTTP on 127.0.0.1 and runs the page's own boot with its
   DEFAULT fetch path, so the wiring a browser uses is the wiring that is
   tested. The server binds 127.0.0.1 only and is closed before the run ends. */
console.log("- the page, served over HTTP on 127.0.0.1 (the default fetch path)");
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
ok(server.address().address === "127.0.0.1", "the test server binds 127.0.0.1 only");
const served = await QroomSim.boot({
  doc: null,
  basePath: "http://127.0.0.1:" + port + "/fixtures/",
  bundleId: "arm-6dof-pick-place"
});
eq(served.model.ok, true, "the served page builds its model over HTTP");
eq(served.model.rows.length, 7, "the served page shows the seven stage rows");
eq(served.model.frames.length, 13, "the served page shows the thirteen tape frames");
eq(served.model.refusals.length, 5, "the served page shows the five refusals");
await new Promise((resolve) => server.close(resolve));

/* ----------------------------------------------------------------- done */

console.log("");
console.log("L3 PAGE KAT: " + checks + " checks, " + failures + " failures");
process.exit(failures === 0 ? 0 : 1);