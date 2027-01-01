#!/usr/bin/env node
/* tools/l3-page/browser-stub.mjs — the L3 page's code path WITHOUT a browser.
 *
 * The in-app browser is dead on this box (trust/LIMITS.md L13, witnessed), so
 * pixel checks are Casey-gated. This harness is the proxy: it loads the page's
 * own two scripts the way a <script> tag loads them (no bundler, no module
 * system — the global QroomChain / QroomSim assignments) into a bare vm page
 * context, with only what a browser page provides: WebCrypto, TextEncoder,
 * TextDecoder, timers, and OPTIONAL DOM stubs.
 *
 * It then runs the page's OWN entry point (QroomSim.boot) over every recorded
 * replay bundle, and over a broken chain, with and without DOM stubs. The
 * verdict counts must be equal — the DOM may change how the page LOOKS, never
 * what it CONCLUDES.
 *
 * Exit 0 = every verdict agrees. Usage: node tools/l3-page/browser-stub.mjs
 */
import { readFileSync, existsSync, readdirSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";
import { webcrypto } from "node:crypto";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, "..", "..");
const FIXTURES = join(REPO, "web", "sim", "fixtures");
const L2 = join(REPO, "tools", "l2-goldens", "fixtures");

const chainSrc = readFileSync(join(REPO, "web", "qroom-chain.js"), "utf8");
const simSrc = readFileSync(join(REPO, "web", "sim", "qroom-sim.js"), "utf8");

/* The house law: the page must never put a log string into innerHTML. */
if (/innerHTML/.test(simSrc)) {
  console.log("BROWSER STUB FAIL: web/sim/qroom-sim.js mentions innerHTML");
  process.exit(1);
}

const index = JSON.parse(readFileSync(join(FIXTURES, "index.json"), "utf8"));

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
    /* the host reads the bytes; the page's own toBytes() copies them across
       realms, so the page sees its own realm's Uint8Array */
    getBytes: async (rel) => {
      const p = join(FIXTURES, rel);
      if (!existsSync(p)) throw new Error("no fixture file " + rel);
      return new Uint8Array(readFileSync(p));
    },
    getBroken: () => new Uint8Array(readFileSync(join(L2, "byte-flip-hashdigit", "events.log"))),
    getBrokenManifest: () => JSON.parse(readFileSync(join(L2, "byte-flip-hashdigit", "manifest.json"), "utf8"))
  };
  if (withDom) {
    sandbox.document = makeDoc();
    sandbox.window = {};
    sandbox.navigator = { userAgent: "node-vm-stub" };
  }
  vm.createContext(sandbox);
  vm.runInContext(chainSrc, sandbox);
  vm.runInContext(simSrc, sandbox);

  const assignedChain = typeof sandbox.QroomChain === "object" && sandbox.QroomChain !== null;
  const assignedSim = typeof sandbox.QroomSim === "object" && sandbox.QroomSim !== null;

  const driver = `(async () => {
    const S = globalThis.QroomSim;
    const doc = (typeof document !== "undefined") ? document : null;
    const verdicts = [];
    const domSnaps = [];
    const index = JSON.parse(new TextDecoder().decode(await getBytes("index.json")));
    for (const b of index.bundles) {
      const app = await S.boot({ doc: doc, basePath: "", fetchBytes: getBytes, bundleId: b.id });
      const m = app.model;
      if (doc) {
        const sheet = doc._byId.get("stage-table");
        const refus = doc._byId.get("refusal-table");
        const strip = doc._byId.get("timeline");
        domSnaps.push({
          id: b.id,
          banner: doc._byId.get("banner").children.map((c) => c._text).join("|"),
          sheetRows: sheet.children.length ? sheet.children[0].children.length : 0,
          refusalRows: refus.children.length ? refus.children[0].children.length : 0,
          timelineCells: strip.children.length ? strip.children[0].children.length : 0,
          hasSvg: doc._byId.get("visual").children.some((c) => c.tagName === "svg")
        });
      }
      verdicts.push({
        id: b.id,
        ok: m.ok,
        canDraw: m.canDraw,
        log: m.log.verdict,
        logRecords: m.log.records,
        logHead: m.log.headHex,
        tape: m.tape.verdict,
        tapeRecords: m.tape.records,
        tapeHead: m.tape.headHex,
        rows: m.rows.length,
        frames: m.frames.length,
        refusals: m.refusals.map((r) => r.code).join("|"),
        angles: m.frames.map((f) => f.pins.filter((p) => p.angle_text !== null)
          .map((p) => p.pin + "=" + p.angle_text).join(",")).join(";"),
        summary: S.canonicalSummary(m)
      });
    }
    /* a broken chain: the page must refuse to draw */
    const broken = await S.buildModel({
      manifest: getBrokenManifest(),
      bytes: { "events.log": getBroken() }
    });
    verdicts.push({
      id: "broken-chain",
      ok: broken.ok,
      canDraw: broken.canDraw,
      log: broken.log.verdict,
      logRecords: broken.log.records,
      logHead: broken.log.headHex,
      tape: broken.tape.verdict,
      tapeRecords: broken.tape.records,
      tapeHead: broken.tape.headHex,
      rows: broken.rows.length,
      frames: broken.frames.length,
      refusals: broken.refusals.map((r) => r.code).join("|"),
      angles: "",
      summary: S.canonicalSummary(broken)
    });
    /* a broken chain must also REFUSE in the DOM: the page draws nothing */
    if (doc) {
      S.render(doc, broken, { frameIndex: 0, sortKey: "seq", sortDir: "asc", filter: "",
                              selectedSeq: null, onSort: function () {}, onSelect: function () {}, onFrame: function () {} });
      domSnaps.push({
        id: "broken-chain",
        banner: doc._byId.get("banner").children.map((c) => c._text).join("|"),
        sheetRows: 0,
        refusalRows: 0,
        timelineCells: 0,
        hasSvg: doc._byId.get("visual").children.some((c) => c.tagName === "svg"),
        visualText: doc._byId.get("visual").children.map((c) => c._text).join("|")
      });
    }
    return { verdicts: verdicts, dom: domSnaps.length ? domSnaps : null };
  })()`;

  const res = await vm.runInContext(driver, sandbox);
  const v = res.verdicts;
  const pass = v.length;
  console.log("  " + (assignedChain && assignedSim ? "✓" : "·") + " " + label.padEnd(26) +
    " globals=" + assignedChain + "/" + assignedSim +
    "  " + pass + " verdicts" +
    (res.dom ? ("  dom: " + res.dom.map((d) => d.id + "(sheet=" + d.sheetRows + ",refusals=" + d.refusalRows +
                ",cells=" + d.timelineCells + ",svg=" + d.hasSvg + ")").join(" ")) : "  dom: (none)"));
  return res;
}

console.log("L3 browser stub — the page's own code path, page context, no bundler");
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

for (const v of a.verdicts) {
  if (v.id === "broken-chain") {
    need(v.ok === false, "the broken chain is refused");
    need(v.canDraw === false, "the broken chain cannot be drawn");
    need(v.rows === 0 && v.frames === 0, "no row or frame comes out of a broken chain");
    need(v.log === "BROKEN", "the walker's verdict is BROKEN");
  } else {
    need(v.ok === true, v.id + ": the model is allowed to draw");
    need(v.log === "VERIFIED" && v.tape === "VERIFIED", v.id + ": both chains verified");
    need(v.frames > 0, v.id + ": at least one tape frame");
    need(v.angles.length > 0, v.id + ": at least one drawn angle");
    if (v.refusals.indexOf("no_profile") >= 0) {
      need(v.rows === 0, v.id + ": a room with no profile ran no stage, so it has no row");
    } else {
      need(v.rows > 0, v.id + ": at least one stage row");
    }
  }
}

/* the DOM mode must actually have drawn the page */
need(b.dom !== null, "the DOM mode has a DOM");
if (b.dom) {
  need(b.dom.length === a.verdicts.length, "one DOM snapshot per verdict");
  for (const d of b.dom) {
    if (d.id === "broken-chain") {
      need(/REFUSED/.test(d.visualText), "the broken chain draws nothing: the page says REFUSED");
      need(d.hasSvg === false, "the broken chain renders no SVG");
      need(/REFUSES TO DRAW/.test(d.banner), "the banner refuses to draw");
    } else {
      need(d.sheetRows > 0, d.id + ": the sheet rendered a table");
      need(d.refusalRows > 0, d.id + ": the refusals rendered a table");
      need(d.timelineCells > 0, d.id + ": the tape strip rendered its cells");
      need(d.hasSvg === true, d.id + ": the visual rendered an SVG");
      need(/REPLAY/.test(d.banner), d.id + ": the banner says REPLAY");
      need(/DRAWING of duty/.test(d.banner), d.id + ": the banner says the angle is a drawing of duty");
      need(/PUBLIC TIER/.test(d.banner), d.id + ": the banner says the public tier is replay only");
    }
  }
}

console.log("");
console.log(fails === 0
  ? "L3 BROWSER STUB PASS: " + a.verdicts.length + " verdicts, DOM-independent"
  : "L3 BROWSER STUB FAIL: " + fails + " failures");
process.exit(fails === 0 ? 0 : 1);