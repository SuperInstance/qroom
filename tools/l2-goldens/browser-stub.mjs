#!/usr/bin/env node
/* tools/l2-goldens/browser-stub.mjs — browser smoke without a browser.
 *
 * The in-app browser is dead on this box (trust/LIMITS.md L13, witnessed),
 * so pixel checks are Casey-gated. This harness proves the PAGE-CONTEXT code
 * path instead: the walker is loaded in a bare vm context the way a <script>
 * tag loads it (no module system — the global QroomChain assignment), with
 * only what a browser page provides: a WebCrypto object, TextEncoder/
 * TextDecoder, and optional DOM stubs. It then walks every golden fixture
 * from inside that context. Method mirrors the superinstance.ai Receipt Rail
 * lane (14/14 stub passes there).
 *
 * Exit 0 = every fixture verdict matches the manifest, identical to the node
 * (createRequire) path. Usage: node browser-stub.mjs
 */
import { readFileSync, readdirSync, existsSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";
import { webcrypto } from "node:crypto";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, "..", "..");
const src = readFileSync(join(REPO, "web", "qroom-chain.js"), "utf8");

const list = readdirSync(join(HERE, "fixtures"))
  .filter((n) => existsSync(join(HERE, "fixtures", n, "manifest.json")))
  .map((n) => {
    const dir = join(HERE, "fixtures", n);
    const man = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
    return {
      name: n,
      file: existsSync(join(dir, "events.log")) ? new Uint8Array(readFileSync(join(dir, "events.log"))) : null,
      wire: man.wire && existsSync(join(dir, man.wire.file)) ? new Uint8Array(readFileSync(join(dir, man.wire.file))) : null,
      expected: man.expected || null,
      manWire: man.wire || null
    };
  });

async function runMode(label, domStubs) {
  const sandbox = {
    crypto: webcrypto,
    TextEncoder,
    TextDecoder,
    console,
    getFixtures: async () => {
      /* re-deliver per-realm: the sandbox code rebuilds Uint8Arrays itself */
      return list.map((f) => ({
        name: f.name,
        fileBytes: f.file ? [...f.file] : null,
        wireText: f.wire ? Buffer.from(f.wire).toString("utf8") : null,
        expected: f.expected,
        manWire: f.manWire
      }));
    },
    hostText: (u8arr) => Buffer.from(u8arr).toString("utf8")
  };
  if (domStubs) {
    sandbox.document = {
      getElementById: () => null,
      querySelector: () => null,
      createElement: () => ({ set textContent(_v) {}, textContent: "", appendChild() {} })
    };
    sandbox.window = {};
    sandbox.navigator = { userAgent: "node-vm-stub" };
  }
  vm.createContext(sandbox);
  vm.runInContext(src, sandbox);
  const assigned = typeof sandbox.QroomChain === "object" && sandbox.QroomChain !== null;
  const driver = `(async () => {
    const Q = globalThis.QroomChain;
    const fs = await getFixtures();
    let pass = 0, fail = 0;
    for (const f of fs) {
      if (f.fileBytes && f.expected) {
        const bytes = new Uint8Array(f.fileBytes);
        const r = await Q.walkFile(bytes);
        const ok = r.verdict === f.expected.verdict &&
          r.records === f.expected.records &&
          r.headHex === f.expected.headHex &&
          (f.expected.verdict !== "BROKEN" ||
            (r.firstBreak.seq === f.expected.firstBreak.seq &&
             r.firstBreak.line === f.expected.firstBreak.line &&
             r.firstBreak.byteOffset === f.expected.firstBreak.byteOffset &&
             r.firstBreak.reason === f.expected.firstBreak.reason));
        if (ok) pass++; else { fail++; console.log("  FAIL(page) " + f.name + " -> " + Q.formatVerdict(r)); }
      }
      if (f.wireText && f.manWire) {
        const r = await Q.walkWire(f.wireText);
        const ok = r.verdict === f.manWire.verdict &&
          (f.manWire.verdict === "VERIFIED" ? true : r.firstBreak.seq === f.manWire.seq);
        if (ok) pass++; else { fail++; console.log("  FAIL(page-wire) " + f.name + " -> " + Q.formatVerdict(r)); }
      }
    }
    return { pass, fail };
  })()`;
  const res = await vm.runInContext(driver, sandbox);
  console.log("  " + (res.fail === 0 && assigned ? "✓" : "·") + " " + label.padEnd(28) +
              " global-assign=" + assigned + "  " + res.pass + "/" + (res.pass + res.fail) + " fixture verdicts");
  return res.fail === 0 && assigned;
}

console.log("browser-stub (page-context path, no bundler, no DOM dependency)");
const a = await runMode("bare page (no DOM)", false);
const b = await runMode("page with DOM stubs", true);
console.log(a && b ? "BROWSER STUB PASS: 0 disagreements, DOM-independent" : "BROWSER STUB FAIL");
process.exit(a && b ? 0 : 1);
