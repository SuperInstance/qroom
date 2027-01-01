#!/usr/bin/env node
/* tools/l4-tutorials/browser-stub.mjs — the L4 tutorial page's code path WITHOUT a browser.
 *
 * The in-app browser is dead on this box, so pixel checks are Casey-gated.
 * This harness is the proxy: it loads the page's own three scripts the way a
 * <script> tag loads them (no bundler, no module system — the global
 * QroomChain / QroomSim / QroomTutorials assignments) into a bare vm page
 * context, with only what a browser page provides: WebCrypto, TextEncoder,
 * TextDecoder, timers, and OPTIONAL DOM stubs.
 *
 * It then runs the page's OWN entry point (QroomTutorials.boot) over every
 * tutorial, with and without DOM stubs. The verdict counts must be equal and
 * the verdict contents must be identical — the DOM may change how the page
 * LOOKS, never what it CONCLUDES.
 *
 * It also checks what the page actually drew: the step list, the claim
 * badges, the trust boundary for T5, the kept rows (and NOT the rows past the
 * break), and the disabled approval buttons for T6.
 *
 * Exit 0 = every verdict agrees. Usage: node tools/l4-tutorials/browser-stub.mjs
 */
import { readFileSync, existsSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";
import { webcrypto } from "node:crypto";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, "..", "..");
const FIXTURES = join(REPO, "web", "sim", "tutorials");

const chainSrc = readFileSync(join(REPO, "web", "qroom-chain.js"), "utf8");
const simSrc = readFileSync(join(REPO, "web", "sim", "qroom-sim.js"), "utf8");
const tutSrc = readFileSync(join(REPO, "web", "sim", "qroom-tutorials.js"), "utf8");

/* The house law: the page must never put a log string into innerHTML. */
if (/innerHTML/.test(tutSrc)) {
  console.log("BROWSER STUB FAIL: web/sim/qroom-tutorials.js mentions innerHTML");
  process.exit(1);
}
if (/innerHTML/.test(simSrc)) {
  console.log("BROWSER STUB FAIL: web/sim/qroom-sim.js mentions innerHTML");
  process.exit(1);
}

/* --------------------------------------------------------- a tiny DOM stub */
function makeDoc() {
  const byId = new Map();
  function mk(tag) {
    return {
      tagName: tag,
      children: [],
      attrs: {},
      handlers: {},
      _text: "",
      value: "",
      get textContent() { return this._text; },
      set textContent(v) { this._text = String(v); this.children = []; },
      setAttribute(k, v) { this.attrs[k] = String(v); },
      getAttribute(k) { return this.attrs[k]; },
      appendChild(c) { this.children.push(c); return c; },
      removeChild(c) { const i = this.children.indexOf(c); if (i >= 0) this.children.splice(i, 1); return c; },
      addEventListener(t, fn) { (this.handlers[t] = this.handlers[t] || []).push(fn); },
      dispatch(t) { (this.handlers[t] || []).forEach((fn) => fn({ type: t })); },
      get firstChild() { return this.children[0] || null; }
    };
  }
  return {
    createElement: (t) => mk(t),
    createElementNS: (ns, t) => mk(t),
    getElementById: (id) => {
      if (!byId.has(id)) byId.set(id, mk("div"));
      return byId.get(id);
    },
    _byId: byId
  };
}

/* --------------------------------------------------------------- the modes */
async function runMode(label, withDom) {
  const sandbox = {
    crypto: webcrypto,
    TextEncoder,
    TextDecoder,
    console,
    setInterval,
    clearInterval,
    setTimeout,
    clearTimeout,
    getBytes: async (rel) => {
      const p = join(FIXTURES, rel);
      if (!existsSync(p)) throw new Error("no fixture file " + rel);
      return new Uint8Array(readFileSync(p));
    }
  };
  if (withDom) {
    sandbox.document = makeDoc();
    sandbox.window = {};
    sandbox.navigator = { userAgent: "node-vm-stub" };
  }
  vm.createContext(sandbox);
  vm.runInContext(chainSrc, sandbox);
  vm.runInContext(simSrc, sandbox);
  vm.runInContext(tutSrc, sandbox);

  const assignedChain = typeof sandbox.QroomChain === "object" && sandbox.QroomChain !== null;
  const assignedSim = typeof sandbox.QroomSim === "object" && sandbox.QroomSim !== null;
  const assignedTut = typeof sandbox.QroomTutorials === "object" && sandbox.QroomTutorials !== null;

  const driver = `(async () => {
    const T = globalThis.QroomTutorials;
    /* the stub's text is one level deep in the real DOM; walk it */
    const textOf = (node) => {
      let out = [];
      const walk = (n) => {
        if (!n) return;
        if (n._text) out.push(n._text);
        (n.children || []).forEach(walk);
      };
      walk(node);
      return out.join("|");
    };
    /* the number of ROWS the sheet drew (the tbody's rows, not the columns) */
    const sheetBodyRows = (host) => {
      const table = (host.children || [])[0];
      if (!table || !table.children) return 0;
      const tbody = table.children.filter((c) => c.tagName === "tbody")[0];
      if (!tbody) return 0;
      return tbody.children.length;
    };
    const doc = (typeof document !== "undefined") ? document : null;
    const verdicts = [];
    const domSnaps = [];
    for (const lesson of T.LESSONS) {
      const app = await T.boot({ doc: doc, basePath: "", fetchBytes: getBytes, lessonId: lesson.id });
      const m = app.model;
      const v = app.verdict;
      verdicts.push({
        id: lesson.id,
        ok: m.ok,
        canDraw: m.canDraw,
        log: m.log.verdict,
        logRecords: m.log.records,
        logHead: m.log.headHex,
        tape: m.tape.verdict,
        tapeRecords: m.tape.records,
        rows: m.rows.length,
        frames: m.frames.length,
        refusals: m.refusals.map((r) => r.code).join("|"),
        steps: v.steps.length,
        checked: v.checked,
        failed: v.failed,
        unchecked: v.unchecked,
        claimStatus: v.steps.map((s) => s.id + ":" + s.status + ":" + s.claims.map((c) => c.status).join("+")).join(","),
        tamper: m.tamper ? (m.tamperedWalk ? m.tamperedWalk.verdict + "@" + m.tamperedWalk.firstBreak.seq +
          ":" + m.tamperedWalk.kept + ":" + (m.keptRows || []).length : "no-walk") : "-",
        summary: T.canonicalTutorialSummary(m, v)
      });
      if (doc) {
        const steps = doc._byId.get("lesson-steps");
        const rail = doc._byId.get("lesson-rail");
        const banner = doc._byId.get("tutorial-banner");
        const visual = doc._byId.get("visual");
        const extra = doc._byId.get("lesson-extra");
        let badges = 0, passBadges = 0, failBadges = 0, uncheckedBadges = 0;
        steps.children.forEach((s) => {
          (s.children.find((c) => c.attrs && c.attrs.class === "claims") || { children: [] }).children
            .forEach((c) => {
              const cls = c.attrs && c.attrs.class ? c.attrs.class : "";
              if (cls.indexOf("claim") === 0) {
                badges += 1;
                if (cls.indexOf("pass") >= 0) passBadges += 1;
                if (cls.indexOf("fail") >= 0) failBadges += 1;
                if (cls.indexOf("unchecked") >= 0) uncheckedBadges += 1;
              }
            });
        });
        domSnaps.push({
          id: lesson.id,
          banner: banner.children.map((c) => c._text).join("|"),
          railButtons: rail.children.length,
          steps: steps.children.length,
          badges: badges,
          passBadges: passBadges,
          failBadges: failBadges,
          uncheckedBadges: uncheckedBadges,
          hasSvg: visual.children.some((c) => c.tagName === "svg"),
          visualText: textOf(visual),
          extraText: textOf(extra),
          extraHasSvg: extra.children.some((c) => c.tagName === "svg" ||
            (c.children && c.children.some((x) => x.tagName === "svg"))),
          grantDisabled: extra.children.filter((c) => c.attrs && c.attrs.class === "grant-disabled").length,
          sheetHasTable: doc._byId.get("stage-table").children.length > 0,
          sheetBodyRows: sheetBodyRows(doc._byId.get("stage-table")),
          keptRows: (extra.children.filter((c) => c.attrs && c.attrs.class === "kept-rows")[0] ||
            { children: [] }).children.length
        });
      }
    }
    return { verdicts: verdicts, dom: domSnaps.length ? domSnaps : null };
  })()`;

  const res = await vm.runInContext(driver, sandbox);
  const v = res.verdicts;
  console.log("  " + (assignedChain && assignedSim && assignedTut ? "✓" : "·") + " " + label.padEnd(26) +
    " globals=" + assignedChain + "/" + assignedSim + "/" + assignedTut +
    "  " + v.length + " verdicts" +
    (res.dom ? ("  dom: " + res.dom.map((d) => d.id + "(steps=" + d.steps + ",badges=" + d.badges +
      ",pass=" + d.passBadges + ",svg=" + d.hasSvg + ",sheet=" + d.sheetRows + ")").join(" ")) : "  dom: (none)"));
  return res;
}

console.log("L4 browser stub — the tutorial page's own code path, page context, no bundler");
const a = await runMode("bare page (no DOM)", false);
const b = await runMode("page with DOM stubs", true);

let fails = 0;
function need(cond, what) {
  if (!cond) { fails += 1; console.log("  FAIL " + what); }
}

need(a.verdicts.length === b.verdicts.length,
  "the verdict counts are equal (" + a.verdicts.length + " vs " + b.verdicts.length + ")");
need(JSON.stringify(a.verdicts) === JSON.stringify(b.verdicts),
  "the verdicts themselves are equal with and without DOM stubs");
need(a.verdicts.length === 7, "there is a verdict for each of the seven lessons");

for (const v of a.verdicts) {
  need(v.ok === true, v.id + ": the model is allowed to draw");
  need(v.log === "VERIFIED" && v.tape === "VERIFIED", v.id + ": both chains verified");
  need(v.failed === 0, v.id + ": no claim failed");
  need(v.checked > 0, v.id + ": at least one machine-checked claim");
  need(v.claimStatus.indexOf("fail") < 0, v.id + ": no step is in the fail state");
  if (v.id === "T5") {
    need(v.tamper.indexOf("BROKEN@17") === 0, "T5: the tampered copy broke at record 17");
    need(v.tamper === "BROKEN@17:16:3", "T5: 16 records kept, 3 stage rows exposed");
  } else {
    need(v.tamper === "-", v.id + ": no tamper outside T5");
  }
}

/* the DOM mode must actually have drawn the page */
need(b.dom !== null, "the DOM mode has a DOM");
if (b.dom) {
  need(b.dom.length === a.verdicts.length, "one DOM snapshot per verdict");
  for (const d of b.dom) {
    need(d.railButtons === 7, d.id + ": the rail holds the seven lessons");
    need(d.steps > 0, d.id + ": the steps rendered");
    need(d.badges > 0, d.id + ": the claim badges rendered");
    need(d.failBadges === 0, d.id + ": no failed claim badge");
    need(/REPLAY/.test(d.banner), d.id + ": the banner says REPLAY");
    need(/PUBLIC TIER/.test(d.banner), d.id + ": the banner says the public tier is replay only");
    need(/SIMULATION/.test(d.banner), d.id + ": the banner says SIMULATION");
    if (d.id === "T5") {
      need(d.hasSvg === true, "T5: the trust boundary drew an SVG");
      need(d.extraHasSvg === true, "T5: the extra panel drew the boundary SVG");
      need(d.sheetBodyRows === 3, "T5: the sheet holds the THREE proven rows (" + d.sheetBodyRows + ")");
      need(d.keptRows > 0, "T5: the extra panel drew the kept-rows table");
      need(/UNTRUSTED/.test(d.visualText) || /UNTRUSTED/.test(d.extraText),
        "T5: the boundary says the tail is untrusted");
      need(/THE TRUST BOUNDARY/.test(d.visualText) || /THE TRUST BOUNDARY/.test(d.extraText),
        "T5: the boundary is labelled");
    } else {
      need(d.sheetHasTable === true, d.id + ": the sheet rendered a table");
    }
    if (d.id === "T6" || d.id === "T7") {
      need(d.grantDisabled === 2, d.id + ": the two approval buttons are present and disabled");
      need(/REPLAY ONLY/.test(d.extraText), d.id + ": the approval panel says REPLAY ONLY");
    }
  }
  const t6 = b.dom.filter((d) => d.id === "T6")[0];
  need(t6 && t6.uncheckedBadges >= 1, "T6: the unchecked step carries its NOT MACHINE-CHECKED badge");
}

console.log("");
console.log(fails === 0
  ? "L4 BROWSER STUB PASS: " + a.verdicts.length + " verdicts, DOM-independent"
  : "L4 BROWSER STUB FAIL: " + fails + " failures");
process.exit(fails === 0 ? 0 : 1);
