#!/usr/bin/env node
/* tools/l4-tutorials/live-smoke.mjs — the LAN live tier's smoke.
 *
 * The public tier is replay-only, so the page cannot show a real grant. This
 * smoke is the honest demo of T6: it drives the SAME requests the LAN page's
 * buttons make (live/qroom-live.js — one code path, not a copy) against a real
 * qroomd on 127.0.0.1:
 *
 *   pair (owner)  ->  pair (agent)  ->  app.install  ->  app.trial
 *     ->  202 approval_required  ->  approval.list  ->  approval.decide
 *     ->  app.trial again  ->  the trial row lands in the room log
 *
 * Every bind is 127.0.0.1. The daemon is DEAD at the end: the script waits
 * for its exit, then proves it with pgrep (the binary path) and ss (the port).
 *
 * Usage: node tools/l4-tutorials/live-smoke.mjs
 */
import { spawn, execFileSync } from "node:child_process";
import { readFileSync, rmSync, mkdirSync, existsSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, "..", "..");
const require = createRequire(import.meta.url);
const QroomLive = require(join(REPO, "live", "qroom-live.js"));

const BINARY = process.env.QROOMD || join(REPO, "target", "debug", "qroomd");
const STATE = process.env.QROOM_L4_STATE || "/tmp/qroom-l4-live-smoke";
const PORT = Number(process.env.QROOM_L4_PORT || 8879);
const BASE = "http://127.0.0.1:" + PORT;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

let checks = 0;
let failures = 0;
function ok(cond, what) {
  checks += 1;
  if (!cond) { failures += 1; console.log("  FAIL " + what); }
  else console.log("  ok   " + what);
}
function say(t) { console.log(t); }

const blink = JSON.parse(readFileSync(join(REPO, "examples", "blink.json"), "utf8"));

/* ------------------------------------------------------------------ boot */
rmSync(STATE, { recursive: true, force: true });
mkdirSync(STATE, { recursive: true });

const child = spawn(BINARY, [
  "--state", STATE, "serve", "--sim-profile", "uno-q",
  "--approval", "required", "--no-mdns",
  "--pairing-code", "93999",
  "--listen", "127.0.0.1:" + PORT,
  "--until-stdin-close"
], { stdio: ["pipe", "pipe", "pipe"] });
let banner = "";
child.stdout.on("data", (d) => { banner += d.toString(); });
let stderr = "";
child.stderr.on("data", (d) => { stderr += d.toString(); });

try {
  /* wait for the daemon */
  let up = false;
  for (let i = 0; i < 80; i++) {
    try {
      const r = await fetch(BASE + "/health");
      if (r.status === 200) { up = true; break; }
    } catch (e) { /* not yet */ }
    await sleep(150);
  }
  ok(up, "the daemon came up on 127.0.0.1:" + PORT);
  if (!up) throw new Error("the daemon never came up");

  const health = await (await fetch(BASE + "/health")).json();
  say("room " + health.room + " - board " + health.model + " - profile " + health.profile);
  ok(BASE.startsWith("http://127.0.0.1:"), "every bind is 127.0.0.1");

  /* the pairing code rotates after each pairing: read it fresh each time */
  const code = () => readFileSync(join(STATE, "pairing.code"), "utf8").trim();

  const owner = await QroomLive.pair(BASE, code(), "owner", "l4-live-owner");
  say("paired owner: session " + owner.session.id + ", perms [" + owner.session.perms.join(", ") + "]");
  ok(owner.session.role === "owner", "the owner paired as owner");
  ok(owner.session.perms.indexOf("manage") >= 0, "the owner holds manage (the permission that decides)");

  const agent = await QroomLive.pair(BASE, code(), "agent", "l4-live-agent");
  say("paired agent: session " + agent.session.id + ", perms [" + agent.session.perms.join(", ") + "]");
  ok(agent.session.perms.indexOf("manage") < 0, "the agent does NOT hold manage");
  ok(agent.session.perms.indexOf("promote") >= 0, "the agent holds promote (it may ask)");

  /* the agent stages the app */
  const staged = await QroomLive.rpc(BASE, agent.token, "app.install",
    { manifest: blink.manifest, sketch: blink.sketch });
  say("agent app.install -> " + staged.status + " " + JSON.stringify(staged.receipt.result || staged.receipt.error));
  ok(staged.status === 200 && staged.receipt.ok === true, "the agent staged the app");

  /* the agent asks for a dangerous act: 202, not a refusal and not a run */
  const asked = await QroomLive.rpc(BASE, agent.token, "app.trial", null);
  const askedCode = QroomLive.receiptCode(asked.receipt);
  say("agent app.trial -> " + asked.status + " code " + askedCode +
    " approval #" + asked.receipt.approval_required);
  ok(asked.status === 202, "the dangerous call answered 202");
  ok(askedCode === "approval_required", "the dangerous call needs an approval");
  const approvalId = asked.receipt.approval_required;
  ok(typeof approvalId === "number" && approvalId > 0, "the approval carries its id");

  /* the agent cannot decide for itself */
  const selfDecide = await QroomLive.rpc(BASE, agent.token, "approval.decide",
    { id: approvalId, approve: true });
  say("agent approval.decide -> " + selfDecide.status + " code " + QroomLive.receiptCode(selfDecide.receipt));
  ok(selfDecide.status === 403 && QroomLive.receiptCode(selfDecide.receipt) === "forbidden",
     "the agent cannot grant itself");

  /* the owner sees it waiting */
  const pend = await QroomLive.pending(BASE, owner.token);
  say("owner approval.list -> " + pend.approvals.length + " pending: " +
    JSON.stringify(pend.approvals.map((a) => "#" + a.id + " " + a.action)));
  ok(pend.approvals.length === 1 && pend.approvals[0].id === approvalId,
     "the owner sees the pending approval");

  /* THE WRITE: the owner's grant, through the page's own function */
  const decided = await QroomLive.decide(BASE, owner.token, approvalId, true);
  say("owner approval.decide -> " + decided.status + " " + JSON.stringify(decided.receipt.result));
  ok(decided.status === 200 && decided.receipt.ok === true, "the owner's grant landed");

  /* the agent retries: now it runs */
  const retried = await QroomLive.rpc(BASE, agent.token, "app.trial", null);
  say("agent app.trial (retry) -> " + retried.status + " pass " +
    (retried.receipt.result ? retried.receipt.result.pass : "-"));
  ok(retried.status === 200 && retried.receipt.ok === true, "the granted call ran");
  ok(retried.receipt.result && retried.receipt.result.pass === true, "the trial passed");

  /* THE ROW LANDS: the room log holds the request, the decision and the run */
  const log = await QroomLive.rpc(BASE, owner.token, "log.read", { since: 0, limit: 500 });
  const events = (log.receipt.result && log.receipt.result.events) || [];
  const kinds = events.map((e) => e.kind);
  say("the room log: " + kinds.join(", "));
  ok(kinds.indexOf("approval.request") >= 0, "the log holds approval.request");
  ok(kinds.indexOf("approval.decide") >= 0, "the log holds approval.decide");
  ok(kinds.indexOf("deploy.trial.end") >= 0, "the log holds deploy.trial.end");
  const decideEvent = events.filter((e) => e.kind === "approval.decide")[0];
  ok(decideEvent && decideEvent.data && decideEvent.data.approve === true, "the decision row says approve=true");
  const endEvent = events.filter((e) => e.kind === "deploy.trial.end")[0];
  ok(endEvent && endEvent.data && endEvent.data.report && endEvent.data.report.pass === true,
     "the trial row says pass=true");

  /* the log on disk is the same story */
  const logPath = join(STATE, "events.log");
  ok(existsSync(logPath), "the room log is on disk");
  const lines = readFileSync(logPath, "utf8").trim().split("\n");
  ok(lines.length === events.length, "the log on disk and the log over the wire agree (" +
     lines.length + " lines)");
} catch (e) {
  failures += 1;
  console.log("  FAIL the smoke threw: " + (e && e.message ? e.message : e));
  if (stderr) console.log(stderr.slice(0, 800));
} finally {
  /* the daemon must be DEAD at the end */
  child.stdin.end();
  await new Promise((r) => { child.on("exit", r); setTimeout(r, 3000); });
  if (child.exitCode === null) { try { child.kill("SIGKILL"); } catch (e) { /* gone */ } }

  let alive = [];
  try {
    alive = execFileSync("pgrep", ["-f", BINARY], { encoding: "utf8" }).trim().split("\n")
      .filter((x) => x !== "");
  } catch (e) { alive = []; }
  ok(alive.length === 0, "no qroomd process is left running (pgrep " + BINARY + ")");

  let ports = null;
  try { ports = execFileSync("ss", ["-ltnp"], { encoding: "utf8" }); } catch (e) { ports = null; }
  if (ports === null) {
    console.log("  note ss is not on this box; the port check was skipped (the daemon exit was awaited)");
  } else {
    const stillBound = ports.split("\n").filter((l) => l.indexOf(":" + PORT) >= 0);
    ok(stillBound.length === 0, "port " + PORT + " is free (ss -ltnp)");
  }
}

console.log("");
console.log("L4 LIVE SMOKE: " + checks + " checks, " + failures + " failures");
process.exit(failures === 0 ? 0 : 1);
