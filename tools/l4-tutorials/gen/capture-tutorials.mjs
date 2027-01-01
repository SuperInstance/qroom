#!/usr/bin/env node
/* tools/l4-tutorials/gen/capture-tutorials.mjs — record the L4 tutorial bundles from a REAL daemon.
 *
 * The L4 tutorials are replay-first: the public tier (Pages) holds no writable
 * kernel, so every tutorial is a RECORDED artifact. This script is the
 * recorder. It boots qroomd on 127.0.0.1 (never 0.0.0.0), drives it with
 * real kernel calls over the real HTTP API (and, for T7, with the real MCP
 * server over stdio), and writes down:
 *
 *   events.log         the room log, verbatim      (hash-chained, qroom-event-v1)
 *   observations.jsonl the side tape, verbatim      (same line discipline)
 *   calls.jsonl        the recorded RECEIPTS        (not chained: a refusal
 *                      leaves no event, so its code exists only in the
 *                      kernel's own answer)
 *   profile.json       the committed sim profile    (copied byte-for-byte)
 *   mcp-tools.json     the recorded MCP tools/list  (T7 only)
 *   manifest.json      provenance + sha256 of every file + the QB9 contract
 *
 * Nothing here is hand-authored: every byte comes out of a running kernel.
 * The bundle names are NEW; the L1/L2/L3 fixtures are READ, never written.
 *
 * Usage: node tools/l4-tutorials/gen/capture-tutorials.mjs [outDir]
 */
import { spawn, execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync, existsSync, rmSync, copyFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { createHash } from "node:crypto";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, "..", "..", "..");
const OUT = process.argv[2] ? process.argv[2] : join(REPO, "web", "sim", "tutorials");
const BINARY = process.env.QROOMD || join(REPO, "target", "debug", "qroomd");

const sha256 = (b) => createHash("sha256").update(b).digest("hex");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/* ------------------------------------------------------------------ rooms */
/* Each room is a scripted session of the real kernel. The scripts are the
   QB9 §2.5 lessons, one room each. "owner" bypasses the danger gate;
   "client" and "agent" walk into it on purpose, so the page has real
   approval_required / approval_denied / forbidden receipts to show instead
   of invented ones. */
const ROOMS = [
  {
    id: "t1-room-boot",
    lesson: "T1",
    label: "T1 - what is a room: the board boots, the caps come from board.profile, the room id is in the header",
    profile: "uno-q",
    port: 8871,
    pairingCode: "93101",
    steps: [
      { as: "owner", action: "board.profile", args: null },
      { as: "owner", action: "session.whoami", args: null },
      { as: "owner", action: "mcu.info", args: null }
    ]
  },
  {
    id: "t2-knock-introduce",
    lesson: "T2",
    label: "T2 - knock and introduce: owner, client and agent knock; the role ceiling decides what each may do",
    profile: "uno-q",
    port: 8872,
    pairingCode: "93102",
    steps: [
      { as: "owner", action: "board.profile", args: null },
      { as: "client", action: "hal.write", args: { pin: "LED", level: "high" } },
      { as: "client", action: "app.install", args: { manifest: "$BLINK_MANIFEST" }, expect: "forbidden" },
      { as: "agent", action: "hal.write", args: { pin: "LED", level: "low" }, expect: "forbidden" },
      { as: "agent", action: "approval.decide", args: { id: 1, approve: true }, expect: "forbidden" },
      { as: "agent", action: "app.list", args: null }
    ]
  },
  {
    id: "t3-caps-vs-perms",
    lesson: "T3",
    label: "T3 - caps vs perms: the board has the caps, the client has not the perm, and the refusal lands as a row",
    profile: "uno-q",
    port: 8873,
    pairingCode: "93103",
    steps: [
      { as: "owner", action: "board.profile", args: null },
      { as: "owner", action: "app.install", args: { manifest: "$BLINK_MANIFEST", sketch: "$BLINK_SKETCH" } },
      { as: "client", action: "app.install", args: { manifest: "$BLINK_MANIFEST", sketch: "$BLINK_SKETCH" }, expect: "forbidden" },
      { as: "owner", action: "app.install", args: { manifest: "$TOOBIG_MANIFEST" }, expect: "does_not_fit" },
      { as: "owner", action: "app.list", args: null }
    ]
  },
  {
    id: "t4-forge-a-task",
    lesson: "T4",
    label: "T4 - forge a task: blink.json to the stage slot, to a trial, to a receipt",
    profile: "uno-q",
    port: 8874,
    pairingCode: "93104",
    steps: [
      { as: "owner", action: "app.install", args: { manifest: "$BLINK_MANIFEST", sketch: "$BLINK_SKETCH" } },
      { as: "owner", action: "app.list", args: null },
      { as: "owner", action: "app.trial", args: null },
      { as: "owner", action: "pipeline.stage", args: { stage: "task", note: "the task: the LED comes on", ops: [{ pin: "LED", level: "high" }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "stage", note: "the staged build", ops: [] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "trial", note: "the trial that passed", ops: [] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "promote", note: "the promotion", ops: [] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "receipt", note: "the receipt", ops: [] } }
    ]
  },
  {
    id: "t5-log-is-state",
    lesson: "T5",
    label: "T5 - the log is the state: a sandbox copy, one flipped byte, and the chain walk stops",
    profile: "arm-6dof",
    port: 8875,
    pairingCode: "93105",
    tamperStage: 4,
    steps: [
      { as: "owner", action: "pipeline.stage", args: { stage: "home", note: "home pose", ops: [{ pin: "J0", duty: 0 }, { pin: "J1", duty: 128 }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "approach", note: "reach toward the pick spot", ops: [{ pin: "J2", duty: 60 }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "grip", note: "close the gripper", ops: [{ pin: "GRIP", level: "high" }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "lift", note: "lift clear of the table", ops: [{ pin: "J2", duty: 150 }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "move", note: "swing to the place spot", ops: [{ pin: "J0", duty: 200 }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "place", note: "lower onto the spot", ops: [{ pin: "J1", duty: 140 }] } },
      { as: "owner", action: "pipeline.stage", args: { stage: "release", note: "open the gripper", ops: [{ pin: "GRIP", level: "low" }] } }
    ]
  },
  {
    id: "t6-danger-approval",
    lesson: "T6",
    label: "T6 - danger and approval: an agent asks for app.trial, gets a 202, and the owner decides",
    profile: "uno-q",
    port: 8876,
    pairingCode: "93106",
    steps: [
      { as: "agent", action: "app.install", args: { manifest: "$BLINK_MANIFEST", sketch: "$BLINK_SKETCH" } },
      { as: "agent", action: "app.trial", args: null, expect: "approval_required" },
      { as: "owner", action: "approval.list", args: null },
      { as: "owner", action: "approval.decide", args: { id: "$approval", approve: true }, expect: "ok" },
      { as: "agent", action: "app.trial", args: null },
      { as: "owner", action: "app.list", args: null }
    ]
  },
  {
    id: "t7-agent-visits",
    lesson: "T7",
    label: "T7 - an agent visits: the MCP-shaped client does the same things, has no grant tool, and the owner still decides",
    profile: "uno-q",
    port: 8877,
    pairingCode: "93107",
    /* the MCP client is the AGENT, over the real MCP server (stdio) */
    mcpRole: "agent",
    steps: [
      { as: "owner", action: "board.profile", args: null }
    ],
    mcpSteps: [
      { tool: "app_stage", action: "app.install", args: { manifest: "$BLINK_MANIFEST", sketch: "$BLINK_SKETCH" } },
      { tool: "app_trial", action: "app.trial", args: null, expect: "approval_required" },
      { tool: "approvals_pending", action: "approval.list", args: null }
    ],
    ownerStepsAfterMcp: [
      { as: "owner", action: "approval.decide", args: { id: "$approval", approve: true }, expect: "ok" }
    ],
    mcpStepsAfter: [
      { tool: "app_trial", action: "app.trial", args: null }
    ]
  }
];

/* ---------------------------------------------------------------- helpers */
async function http(url, opts) {
  const res = await fetch(url, opts);
  const text = await res.text();
  let body = null;
  try { body = JSON.parse(text); } catch (e) { body = { _raw: text }; }
  return { status: res.status, body };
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

/* The pairing code ROTATES after every successful pairing (PROTOCOL.md §2),
   so it is read from the state dir before EACH pairing, never cached. */
async function pair(port, stateDir, role, name) {
  const code = readFileSync(join(stateDir, "pairing.code"), "utf8").trim();
  const r = await http("http://127.0.0.1:" + port + "/session", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ code: code, role: role, name: name })
  });
  if (!r.body || !r.body.token) throw new Error("pairing failed for " + role + ": " + JSON.stringify(r.body));
  return { token: r.body.token, session: r.body.session, role: r.body.session.role, perms: r.body.session.perms };
}

async function call(port, token, action, args) {
  const r = await http("http://127.0.0.1:" + port + "/rpc", {
    method: "POST",
    headers: { "content-type": "application/json", authorization: "Bearer " + token },
    body: JSON.stringify({ action: action, args: args })
  });
  return { status: r.status, receipt: r.body };
}

/* the recorded scripts name the repo's own example files by marker, so the
   bytes in the bundle are the bytes of examples/blink.json */
function subst(v) {
  if (v === "$BLINK_MANIFEST") return BLINK_MANIFEST;
  if (v === "$BLINK_SKETCH") return BLINK_SKETCH;
  if (v === "$TOOBIG_MANIFEST") return TOOBIG_MANIFEST;
  if (Array.isArray(v)) return v.map(subst);
  if (v && typeof v === "object") {
    const out = {};
    for (const k of Object.keys(v)) out[k] = subst(v[k]);
    return out;
  }
  return v;
}

function receiptCode(receipt) {
  if (!receipt) return null;
  if (receipt.ok === true) return null;
  if (receipt.code) return receipt.code;
  if (receipt.error && receipt.error.code) return receipt.error.code;
  return null;
}

/* ---------------------------------------------------------------- the MCP */
/* The REAL MCP server (crates/qroom-mcp) over stdio, driven by
   "qroomd --room <url> --token <t> mcp". The tool list is recorded
   verbatim: T7's whole point is what is NOT in it. */
function mcpSession(port, token) {
  const child = spawn(BINARY, ["--room", "http://127.0.0.1:" + port, "--token", token, "mcp"],
    { stdio: ["pipe", "pipe", "pipe"] });
  let out = "";
  child.stdout.on("data", (d) => { out += d.toString(); });
  let err = "";
  child.stderr.on("data", (d) => { err += d.toString(); });
  const pending = new Map();
  let nextId = 1;
  child.stdout.on("data", (d) => {
    for (const line of d.toString().split("\n")) {
      if (!line.trim()) continue;
      let msg;
      try { msg = JSON.parse(line); } catch (e) { continue; }
      if (msg.id !== undefined && pending.has(msg.id)) {
        pending.get(msg.id)(msg);
        pending.delete(msg.id);
      }
    }
  });
  function request(method, params) {
    const id = nextId++;
    return new Promise((resolve, reject) => {
      pending.set(id, resolve);
      child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: id, method: method, params: params || {} }) + "\n");
      setTimeout(() => { if (pending.has(id)) { pending.delete(id); reject(new Error("mcp timeout on " + method)); } }, 8000);
    });
  }
  return { child, request, stderr: () => err };
}

/* ------------------------------------------------------------- the tamper */
/* The T5 tamper target is computed HERE, from the recorded bytes, and named
   in the manifest: the record (seq) whose body byte is flipped, the absolute
   byte offset of that byte, and the byte before and after. The page re-computes
   it with the same rule (web/sim/qroom-tutorials.js) and the KAT checks that
   the two agree. The LIVE log is never touched: this is a number in a JSON
   file, and the page flips a byte in an in-memory COPY. */
function computeTamper(logBytes, targetStageIndex) {
  const text = logBytes.toString("utf8");
  let offset = 0;
  let lineNo = 0;
  let stageNo = 0;
  for (const raw of text.split("\n")) {
    if (raw === "") { offset += 1; continue; }
    lineNo += 1;
    const body = raw.slice(0, raw.lastIndexOf(" "));
    let ev = null;
    try { ev = JSON.parse(body); } catch (e) { ev = null; }
    if (ev && ev.kind === "pipeline.stage") {
      stageNo += 1;
      if (stageNo !== targetStageIndex) { offset += Buffer.byteLength(raw, "utf8") + 1; continue; }
      const targetSeq = ev.seq;
      /* flip the first digit of the record's "ms" field: it stays a digit, so
         the reader can SEE the change in the text of the line. */
      const at = body.indexOf('"ms":');
      if (at < 0) throw new Error("no ms field in record " + targetSeq);
      let i = at + 5;
      while (i < body.length && body[i] >= "0" && body[i] <= "9") i += 1;
      const digitAt = at + 5;
      const from = body.charCodeAt(digitAt);
      const to = from === 48 ? 49 : 48; // '0' -> '1', anything else -> '0'
      return {
        record_seq: targetSeq,
        byte_offset: offset + digitAt,
        from_char: String.fromCharCode(from),
        to_char: String.fromCharCode(to),
        rule: "the first digit of the record's ms field, in the body of the line"
      };
    }
    offset += Buffer.byteLength(raw, "utf8") + 1;
  }
  throw new Error("no pipeline.stage event number " + targetStageIndex + " in the recorded log");
}

/* ------------------------------------------------------------------ main */
const kernelSha = execFileSync("git", ["-C", REPO, "rev-parse", "HEAD"], { encoding: "utf8" }).trim();
const recorded = new Date().toISOString();
const index = [];

const blink = JSON.parse(readFileSync(join(REPO, "examples", "blink.json"), "utf8"));
const BLINK_MANIFEST = blink.manifest;
const BLINK_SKETCH = blink.sketch;
const TOOBIG_MANIFEST = Object.assign({}, BLINK_MANIFEST, { flash_kb: 4000 });

for (const room of ROOMS) {
  const stateDir = join("/tmp", "qroom-l4-capture-" + room.id);
  rmSync(stateDir, { recursive: true, force: true });
  mkdirSync(stateDir, { recursive: true });

  const args = [
    "--state", stateDir, "serve",
    "--sim-profile", room.profile,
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
      owner: await pair(room.port, stateDir, "owner", "l4-owner"),
      client: await pair(room.port, stateDir, "client", "l4-client"),
      agent: await pair(room.port, stateDir, "agent", "l4-agent")
    };

    let approvalId = null;
    for (let i = 0; i < room.steps.length; i++) {
      const step = room.steps[i];
      const who = sessions[step.as];
      let callArgs = subst(step.args);
      if (callArgs && typeof callArgs === "object" && callArgs.id === "$approval") {
        callArgs = Object.assign({}, callArgs, { id: approvalId });
      }
      const r = await call(room.port, who.token, step.action, callArgs);
      const receipt = r.receipt || {};
      const code = receiptCode(receipt);
      calls.push({
        n: i + 1,
        actor: step.as + ":" + who.session.name,
        role: step.as,
        transport: "http",
        action: step.action,
        args: callArgs,
        http_status: r.status,
        receipt: receipt
      });
      if (step.expect && step.expect !== "ok" && code !== step.expect) {
        throw new Error(room.id + ": step " + (i + 1) + " expected " + step.expect + " but the kernel said " + code);
      }
      if (step.expect === "ok" && code !== null) {
        throw new Error(room.id + ": step " + (i + 1) + " expected ok but the kernel said " + code);
      }
      if (code === "approval_required" && receipt.approval_required != null) {
        approvalId = receipt.approval_required;
      }
    }

    /* T7: the real MCP server, over stdio, as a second client of the same
       room. The tool list is recorded VERBATIM: the point of the lesson is
       what is NOT in it. */
    let mcpTools = null;
    if (room.mcpSteps || room.mcpStepsAfter) {
      const mcpWho = sessions[room.mcpRole || "agent"];
      const mcp = mcpSession(room.port, mcpWho.token);
      await mcp.request("initialize", {
        protocolVersion: "2024-11-05",
        capabilities: {},
        clientInfo: { name: "qroom-l4-tutorials", version: "0.1.0" }
      });
      const listed = await mcp.request("tools/list", {});
      mcpTools = {
        server: "qroom-mcp",
        protocol: "mcp",
        transport: "stdio",
        session_role: mcpWho.role,
        session_name: mcpWho.session.name,
        tools: (listed.result && listed.result.tools) || [],
        source: "qroomd --room http://127.0.0.1:" + room.port + " --token <" + mcpWho.role + "> mcp (JSON-RPC 2.0 over stdio)"
      };

      async function mcpCall(tool, action, args) {
        const callArgs = subst(args);
        const r = await mcp.request("tools/call", { name: tool, arguments: callArgs === null ? {} : callArgs });
        if (r.error) {
          throw new Error(room.id + ": mcp tool " + tool + " failed: " + JSON.stringify(r.error));
        }
        const res = (r.result) || {};
        let receipt = null;
        const text = res.content && res.content[0] && res.content[0].text;
        try { receipt = JSON.parse(text); } catch (e) { receipt = { _raw: text || null }; }
        calls.push({
          n: calls.length + 1,
          actor: (room.mcpRole || "agent") + ":" + mcpWho.session.name,
          role: room.mcpRole || "agent",
          transport: "mcp",
          tool: tool,
          action: action,
          args: callArgs,
          http_status: null,
          mcp_is_error: res.isError === true,
          receipt: receipt
        });
        const code = receiptCode(receipt);
        if (code === "approval_required" && receipt.approval_required != null) {
          approvalId = receipt.approval_required;
        }
        return { receipt: receipt, code: code };
      }

      for (const ms of (room.mcpSteps || [])) {
        const got = await mcpCall(ms.tool, ms.action, ms.args);
        if (ms.expect && ms.expect !== "ok" && got.code !== ms.expect) {
          throw new Error(room.id + ": mcp tool " + ms.tool + " expected " + ms.expect + " but the kernel said " + got.code);
        }
        if (ms.expect === "ok" && got.code !== null) {
          throw new Error(room.id + ": mcp tool " + ms.tool + " expected ok but the kernel said " + got.code);
        }
      }
      for (const os of (room.ownerStepsAfterMcp || [])) {
        const who = sessions[os.as];
        let callArgs = subst(os.args);
        if (callArgs && typeof callArgs === "object" && callArgs.id === "$approval") {
          callArgs = Object.assign({}, callArgs, { id: approvalId });
        }
        const r = await call(room.port, who.token, os.action, callArgs);
        const receipt = r.receipt || {};
        const code = receiptCode(receipt);
        calls.push({
          n: calls.length + 1,
          actor: os.as + ":" + who.session.name,
          role: os.as,
          transport: "http",
          action: os.action,
          args: callArgs,
          http_status: r.status,
          receipt: receipt
        });
        if (os.expect && os.expect !== "ok" && code !== os.expect) {
          throw new Error(room.id + ": owner step expected " + os.expect + " but the kernel said " + code);
        }
        if (code === "approval_required" && receipt.approval_required != null) {
          approvalId = receipt.approval_required;
        }
      }
      for (const ms of (room.mcpStepsAfter || [])) {
        const got = await mcpCall(ms.tool, ms.action, ms.args);
        if (ms.expect && ms.expect !== "ok" && got.code !== ms.expect) {
          throw new Error(room.id + ": mcp tool " + ms.tool + " expected " + ms.expect + " but the kernel said " + got.code);
        }
      }
      mcp.child.stdin.end();
      await new Promise((res) => mcp.child.on("exit", res));
    }

    const bannerJson = (function () {
      const lines = banner.trim().split("\n").filter(Boolean);
      const line = lines.length ? lines[lines.length - 1] : "";
      try { return JSON.parse(line); } catch (e) { return { _raw: banner.trim() }; }
    })();
    /* the pairing code is a live secret of a live room; these rooms are dead
       by the time the bundle is published, but there is no reason to ship it */
    if (bannerJson && typeof bannerJson === "object" && bannerJson.pairing_code) {
      bannerJson.pairing_code = "<redacted: the recording's pairing code is not published>";
    }

    await sleep(500);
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
    if (existsSync(obsPath)) copyFileSync(join(stateDir, "observations.jsonl"), join(outDir, "observations.jsonl"));
    else writeFileSync(join(outDir, "observations.jsonl"), "");
    copyFileSync(join(REPO, "profiles", room.profile + ".json"), join(outDir, "profile.json"));
    if (mcpTools) writeFileSync(join(outDir, "mcp-tools.json"), JSON.stringify(mcpTools, null, 2) + "\n");

    const callsText = calls.map((c) => JSON.stringify(c)).join("\n") + (calls.length ? "\n" : "");
    writeFileSync(join(outDir, "calls.jsonl"), callsText);

    const files = {};
    const names = ["events.log", "observations.jsonl", "calls.jsonl", "profile.json", "mcp-tools.json"];
    for (const f of names) {
      const p = join(outDir, f);
      if (!existsSync(p)) continue;
      const b = readFileSync(p);
      files[f] = { sha256: sha256(b), bytes: b.length };
    }

    /* T5's tamper target: computed from the recorded bytes, named in the
       manifest. The page flips a byte in an in-memory COPY of the log. */
    let tamper = null;
    if (room.tamperStage) {
      tamper = computeTamper(readFileSync(join(outDir, "events.log")), room.tamperStage);
    }

    const manifest = {
      schema: "qroom-l4-tutorial/v1",
      id: room.id,
      lesson: room.lesson,
      label: room.label,
      tier: "replay",
      profile: room.profile,
      sim: room.profile,
      room: health.room,
      recorded: recorded,
      kernel: { version: health.version, sha: kernelSha },
      /* the QB9 §2.5 per-fixture contract, in one place */
      contract: {
        kernel_version: health.version,
        date: recorded,
        log_sha256: files["events.log"].sha256,
        observation_sha256: files["observations.jsonl"].sha256,
        profile_id: room.profile,
        simulation: "SIMULATION"
      },
      banner: bannerJson,
      tamper: tamper,
      provenance: {
        recorded_by: "tools/l4-tutorials/gen/capture-tutorials.mjs",
        daemon: "qroomd serve --sim-profile " + room.profile,
        listen: "127.0.0.1:" + room.port,
        commands: "HTTP /session + /rpc against the real daemon" +
          (room.mcp ? "; the MCP tools/list came from the real qroom-mcp server over stdio" : ""),
        note: "recorded from a running kernel; the L1/L2/L3 fixtures were not touched"
      },
      files: files
    };
    writeFileSync(join(outDir, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
    index.push({ id: room.id, lesson: room.lesson, label: room.label, profile: room.profile, recorded: recorded });
    console.log("captured " + room.id + ": " + calls.length + " calls, " +
      files["events.log"].bytes + " log bytes, " + files["observations.jsonl"].bytes + " tape bytes" +
      (tamper ? ", tamper at byte " + tamper.byte_offset : ""));
  } catch (e) {
    try { child.stdin.end(); } catch (e2) { /* already gone */ }
    try { child.kill("SIGTERM"); } catch (e2) { /* already gone */ }
    console.error("capture failed for " + room.id + ": " + e.message);
    if (stderr) console.error(stderr);
    process.exit(1);
  }
}

writeFileSync(join(OUT, "index.json"), JSON.stringify({
  schema: "qroom-l4-tutorial-index/v1",
  recorded: recorded,
  tiers: {
    public: "replay only - static files, no writable endpoint, no code path that could create one",
    lan: "live - the same script run as kernel actions against a qroomd on 127.0.0.1 (opt-in)"
  },
  tutorials: index
}, null, 2) + "\n");
console.log("wrote " + join(OUT, "index.json"));
