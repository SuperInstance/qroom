#!/usr/bin/env node
/* tools/l3-page/gen/capture.mjs — record qroom L3 replay bundles from a REAL daemon.
 *
 * The L3 page is replay-first: the public tier never holds a writable kernel.
 * A replay bundle is therefore a RECORDED artifact, and this script is the
 * recorder. It boots qroomd on 127.0.0.1 (never 0.0.0.0), drives it with real
 * kernel calls over the real HTTP API, and writes down:
 *
 *   events.log         the room log, verbatim      (hash-chained, qroom-event-v1)
 *   observations.jsonl the side tape, verbatim      (same line discipline)
 *   calls.jsonl        the recorded RECEIPTS        (not chained: a refusal
 *                      leaves no event, so its code exists only in the
 *                      kernel's own answer)
 *   profile.json       the committed sim profile    (copied byte-for-byte)
 *   manifest.json      provenance + sha256 of each file
 *
 * Nothing here is hand-authored: every byte comes out of a running kernel.
 * The bundle names are new; the L2 golden fixtures are NOT touched.
 *
 * Usage: node tools/l3-page/gen/capture.mjs [outDir]
 */
import { spawn, execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync, existsSync, rmSync, copyFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { createHash } from "node:crypto";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, "..", "..", "..");
const OUT = process.argv[2] ? process.argv[2] : join(REPO, "web", "sim", "fixtures");
const BINARY = process.env.QROOMD || join(REPO, "target", "debug", "qroomd");

const sha256 = (b) => createHash("sha256").update(b).digest("hex");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/* ------------------------------------------------------------------ rooms */
/* Each room is a scripted session. "owner" bypasses the danger gate;
   "client" walks into it on purpose, so the page has real approval_required
   and approval_denied receipts to show instead of invented ones. */
const ROOMS = [
  {
    id: "arm-6dof-pick-place",
    label: "arm-6dof - pick-place, with the owner refusing a client",
    profile: "arm-6dof",
    sim: null,
    port: 8801,
    pairingCode: "90212",
    steps: [
      { as: "owner", action: "pipeline.stage", args: { stage: "home", note: "home pose", ops: [{ pin: "J0", duty: 0 }, { pin: "J1", duty: 128 }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "approach", note: "reach toward the pick spot", ops: [{ pin: "J0", duty: 0 }, { pin: "J1", duty: 180 }, { pin: "J2", duty: 60 }] } },
      { as: "client", action: "pipeline.stage", args: { stage: "lift", note: "client asks for a gated stage", ops: [{ pin: "J2", duty: 150 }] }, expect: "approval_required" },
      { as: "owner", action: "approval.decide", args: { id: "$approval", approve: false }, expect: "ok" },
      { as: "client", action: "pipeline.stage", args: { stage: "lift", note: "client asks for a gated stage", ops: [{ pin: "J2", duty: 150 }] }, expect: "approval_denied" },
      { as: "owner", action: "pipeline.stage", args: { stage: "grip", note: "close the gripper on the part", ops: [{ pin: "GRIP", level: "high" }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "lift", note: "lift clear of the table", ops: [{ pin: "J2", duty: 150 }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "move", note: "swing to the place spot", ops: [{ pin: "J0", duty: 200 }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "place", note: "lower onto the spot", ops: [{ pin: "J1", duty: 140 }, { pin: "J2", duty: 200 }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "release", note: "open the gripper", ops: [{ pin: "GRIP", level: "low" }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "backflip", ops: [] }, expect: "unknown_stage" },
      { as: "owner", action: "pipeline.stage", args: { stage: "grip", ops: [{ pin: "NOPE", duty: 10 }] }, expect: "no_pin" },
      { as: "owner", action: "pipeline.stage", args: { stage: "grip", ops: [{ pin: "J1", duty: 250 }] }, expect: "out_of_range" }
    ]
  },
  {
    id: "gantry-estop-latch",
    label: "gantry-estop - the estop latches the room, the keyed reset clears it",
    profile: "gantry-estop",
    sim: null,
    port: 8802,
    pairingCode: "90213",
    steps: [
      { as: "owner", action: "pipeline.stage", args: { stage: "home", note: "winch home", ops: [] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "raise", note: "raise the gantry", ops: [{ pin: "W_PWM", duty: 200 }, { pin: "W_DIR", level: "high" }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "estop", note: "operator stop: the winch to duty 0, the room latched", ops: [{ pin: "W_PWM", duty: 0 }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "raise", note: "the room is latched now", ops: [{ pin: "W_PWM", duty: 200 }] }, expect: "latched" },
      { as: "owner", action: "pipeline.stage", args: { stage: "reset", note: "reset without the key", ops: [] }, expect: "key_required" },
      { as: "owner", action: "hal.write", args: { pin: "KEY", level: "high" }, expect: "ok" },
      { as: "owner", action: "pipeline.stage", args: { stage: "reset", note: "keyed reset", ops: [] } }
    ]
  },
  {
    id: "no-profile-uno-q",
    label: "a room with no zoo profile - pipeline.stage is refused by name",
    profile: null,
    sim: "uno-q",
    port: 8803,
    pairingCode: "90214",
    steps: [
      { as: "owner", action: "pipeline.stage", args: { stage: "home", ops: [] }, expect: "no_profile" }
    ]
  }
];

/* ---------------------------------------------------------------- helpers */
async function http(url, opts) {
  const res = await fetch(url, opts);
  const text = await res.text();
  let body = null;
  try { body = JSON.parse(text); } catch (e) { body = { _raw: text }; }
  return { status: res.status, body: body };
}

async function waitHealth(port, tries) {
  for (let i = 0; i < tries; i++) {
    try {
      const r = await http("http://127.0.0.1:" + port + "/health");
      if (r.status === 200) return r.body;
    } catch (e) { /* not up yet */ }
    await sleep(120);
  }
  throw new Error("the daemon never came up on 127.0.0.1:" + port);
}

async function pair(port, stateDir, role, name) {
  const code = readFileSync(join(stateDir, "pairing.code"), "utf8").trim();
  const r = await http("http://127.0.0.1:" + port + "/session", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ code: code, role: role, name: name })
  });
  if (!r.body || !r.body.token) throw new Error("pairing failed for " + role + ": " + JSON.stringify(r.body));
  return { token: r.body.token, session: r.body.session, code: code };
}

async function call(port, token, action, args) {
  const r = await http("http://127.0.0.1:" + port + "/rpc", {
    method: "POST",
    headers: { "content-type": "application/json", authorization: "Bearer " + token },
    body: JSON.stringify({ action: action, args: args })
  });
  return { status: r.status, receipt: r.body };
}

function receiptCode(receipt) {
  if (!receipt) return null;
  if (receipt.ok === true) return null;
  if (receipt.code) return receipt.code;
  if (receipt.error && receipt.error.code) return receipt.error.code;
  return null;
}

/* ------------------------------------------------------------------ main */
const kernelSha = execFileSync("git", ["-C", REPO, "rev-parse", "HEAD"], { encoding: "utf8" }).trim();
const recorded = new Date().toISOString();
const index = [];

for (const room of ROOMS) {
  const stateDir = join("/tmp", "qroom-l3-capture-" + room.id);
  rmSync(stateDir, { recursive: true, force: true });
  mkdirSync(stateDir, { recursive: true });

  const args = [
    "--state", stateDir, "serve",
    room.sim ? "--sim" : "--sim-profile", room.sim || room.profile,
    "--approval", "required", "--no-mdns",
    "--pairing-code", room.pairingCode,
    "--listen", "127.0.0.1:" + room.port,
    "--until-stdin-close"
  ];
  const child = spawn(BINARY, args, { stdio: ["pipe", "pipe", "pipe"] });
  let banner = "";
  child.stdout.on("data", (d) => { banner += d.toString(); });
  let stderr = "";
  child.stderr.on("data", (d) => { stderr += d.toString(); });

  const calls = [];
  try {
    const health = await waitHealth(room.port, 80);
    const sessions = {
      owner: await pair(room.port, stateDir, "owner", "l3-owner"),
      client: await pair(room.port, stateDir, "client", "l3-client")
    };

    let approvalId = null;
    for (let i = 0; i < room.steps.length; i++) {
      const step = room.steps[i];
      const who = sessions[step.as];
      let callArgs = step.args;
      if (callArgs && typeof callArgs.id === "string" && callArgs.id.startsWith("$")) {
        callArgs = Object.assign({}, callArgs, { id: approvalId });
      }
      const r = await call(room.port, who.token, step.action, callArgs);
      const receipt = r.receipt || {};
      const code = receiptCode(receipt);
      calls.push({
        n: i + 1,
        actor: step.as + ":" + (step.as === "owner" ? "l3-owner" : "l3-client"),
        action: step.action,
        args: callArgs,
        http_status: r.status,
        receipt: receipt
      });
      if (step.expect && step.expect !== "ok" && code !== step.expect) {
        throw new Error(room.id + ": step " + (i + 1) + " expected " + step.expect + " but the kernel said " + code);
      }
      if (code === "approval_required" && receipt.approval_required != null) {
        approvalId = receipt.approval_required;
      }
    }

    const bannerJson = (function () {
      const lines = banner.trim().split("\n").filter(Boolean);
      const line = lines.length ? lines[lines.length - 1] : "";
      try { return JSON.parse(line); } catch (e) { return { _raw: banner.trim() }; }
    })();

    await sleep(400);
    child.stdin.end();
    await new Promise((res) => child.on("exit", res));
    if (child.exitCode !== 0 && child.exitCode !== null) {
      throw new Error(room.id + ": the daemon exited " + child.exitCode + ": " + stderr);
    }

    const outDir = join(OUT, room.id);
    rmSync(outDir, { recursive: true, force: true });
    mkdirSync(outDir, { recursive: true });
    copyFileSync(join(stateDir, "events.log"), join(outDir, "events.log"));
    const obsPath = join(stateDir, "observations.jsonl");
    if (existsSync(obsPath)) copyFileSync(obsPath, join(outDir, "observations.jsonl"));
    else writeFileSync(join(outDir, "observations.jsonl"), "");

    if (room.profile) copyFileSync(join(REPO, "profiles", room.profile + ".json"), join(outDir, "profile.json"));

    const callsText = calls.map((c) => JSON.stringify(c)).join("\n") + (calls.length ? "\n" : "");
    writeFileSync(join(outDir, "calls.jsonl"), callsText);

    const files = {};
    const names = ["events.log", "observations.jsonl", "calls.jsonl", "profile.json"];
    for (const f of names) {
      const p = join(outDir, f);
      if (!existsSync(p)) continue;
      const b = readFileSync(p);
      files[f] = { sha256: sha256(b), bytes: b.length };
    }

    const manifest = {
      schema: "qroom-l3-replay/v1",
      id: room.id,
      label: room.label,
      tier: "replay",
      profile: room.profile,
      sim: room.sim,
      room: health.room,
      recorded: recorded,
      kernel: { version: "0.1.0", sha: kernelSha },
      banner: bannerJson,
      provenance: {
        recorded_by: "tools/l3-page/gen/capture.mjs",
        daemon: "qroomd serve --sim-profile " + (room.profile || ("--sim " + room.sim)),
        listen: "127.0.0.1:" + room.port,
        commands: "HTTP /session + /rpc against the real daemon; the receipts are the kernel's own JSON",
        note: "recorded from a running kernel; the L2 golden fixtures were not touched"
      },
      files: files
    };
    writeFileSync(join(outDir, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
    index.push({ id: room.id, label: room.label, profile: room.profile, recorded: recorded });
    console.log("captured " + room.id + ": " + calls.length + " calls, " +
      files["events.log"].bytes + " log bytes, " + files["observations.jsonl"].bytes + " tape bytes");
  } catch (e) {
    try { child.stdin.end(); } catch (e2) { /* already gone */ }
    try { child.kill("SIGTERM"); } catch (e2) { /* already gone */ }
    console.error("capture failed for " + room.id + ": " + e.message);
    console.error(stderr);
    process.exit(1);
  }
}

writeFileSync(join(OUT, "index.json"), JSON.stringify({
  schema: "qroom-l3-replay-index/v1",
  recorded: recorded,
  bundles: index
}, null, 2) + "\n");
console.log("wrote " + join(OUT, "index.json"));