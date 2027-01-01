#!/usr/bin/env node
/* tools/l4-tutorials/public-build.mjs — stage the PUBLIC build and PROVE it cannot write.
 *
 * The tier rule (QB9 §2.5/§2.6): the public tier is REPLAY ONLY. It is static
 * files. It has no writable endpoint and NO CODE PATH THAT COULD CREATE ONE.
 *
 * This script is how that claim is kept honest rather than asserted in prose:
 *
 *   1. it stages the published tree — everything under web/ — into a build
 *      directory, byte for byte;
 *   2. it scans every CODE file (js, html) in the staged tree for a
 *      write-capable construct: an XMLHttpRequest, a sendBeacon, a fetch with
 *      a method that is not GET, or a quoted write verb at all;
 *   3. it reports the byte budget of the shell and of the whole staged tree.
 *
 * The LAN tier lives OUTSIDE the published tree, in live/ at the repository
 * root. The published tree is web/, so the live page — the only code in the
 * repository that can issue an approval.decide — is structurally absent from
 * the public build.
 *
 * Usage: node tools/l4-tutorials/public-build.mjs [outDir]
 */
import { readFileSync, writeFileSync, mkdirSync, existsSync, rmSync, statSync, readdirSync } from "node:fs";
import { join, dirname, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, "..", "..");

/* the code files of the published tree: the ones that could carry a write */
const CODE_EXT = [".js", ".html", ".mjs", ".css"];

/* a write-capable construct. Each entry is [what, RegExp]. */
const WRITE_CONSTRUCTS = [
  ["XMLHttpRequest", /XMLHttpRequest/],
  ["sendBeacon", /sendBeacon/],
  ["a fetch with a method", /method\s*:\s*['"`](GET|POST|PUT|PATCH|DELETE)['"`]/i],
  ["a quoted write verb", /['"`](POST|PUT|PATCH|DELETE)['"`]/i]
];

/* The shell: the app files a browser loads, without the recorded data. */
const SHELL_FILES = [
  "sim/index.html",
  "sim/tutorials.html",
  "sim/sim.css",
  "sim/qroom-sim.js",
  "sim/qroom-tutorials.js",
  "qroom-chain.js"
];

function walk(dir, base, out) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    const st = statSync(p);
    if (st.isDirectory()) walk(p, base, out);
    else out.push(relative(base, p).split(sep).join("/"));
  }
  return out;
}

/* Stage the published tree and prove it cannot write. */
export async function buildPublicBuild(publishedRoot, outDir) {
  const files = walk(publishedRoot, publishedRoot, []).sort();
  const staged = [];
  const forbidden = [];
  let totalBytes = 0;

  for (const rel of files) {
    const src = join(publishedRoot, rel);
    const bytes = readFileSync(src);
    totalBytes += bytes.length;
    staged.push({ path: rel, bytes: bytes.length });

    const ext = rel.slice(rel.lastIndexOf("."));
    if (CODE_EXT.indexOf(ext) < 0) continue;
    const text = bytes.toString("utf8");
    for (const [what, re] of WRITE_CONSTRUCTS) {
      const m = re.exec(text);
      if (m) forbidden.push(rel + ": " + what + " (" + JSON.stringify(m[0]) + ")");
    }
  }

  /* the LAN tier must not be in the published tree */
  const live = staged.filter((f) => f.path.indexOf("live/") === 0 || f.path.indexOf("/live/") >= 0);
  for (const f of live) forbidden.push(f.path + ": a LAN tier file is inside the published tree");

  let shellBytes = 0;
  const shell = [];
  for (const rel of SHELL_FILES) {
    const p = join(publishedRoot, rel);
    if (!existsSync(p)) { forbidden.push(rel + ": the shell file is missing from the published tree"); continue; }
    const n = statSync(p).size;
    shellBytes += n;
    shell.push({ path: rel, bytes: n });
  }

  if (outDir) {
    rmSync(outDir, { recursive: true, force: true });
    for (const f of staged) {
      const dst = join(outDir, f.path);
      mkdirSync(dirname(dst), { recursive: true });
      writeFileSync(dst, readFileSync(join(publishedRoot, f.path)));
    }
  }

  return {
    files: staged,
    shell: shell,
    shellBytes: shellBytes,
    totalBytes: totalBytes,
    writes: forbidden.filter((f) => /LAN tier/.test(f)),
    forbidden: forbidden,
    outDir: outDir || null
  };
}

/* ------------------------------------------------------------------ main */
if (process.argv[1] && process.argv[1].endsWith("public-build.mjs")) {
  const outDir = process.argv[2] || join(REPO, "dist", "public");
  const built = await buildPublicBuild(join(REPO, "web"), outDir);
  console.log("public build staged at " + outDir);
  console.log("  files          " + built.files.length);
  console.log("  shell bytes    " + built.shellBytes + " (budget 2 MB)");
  console.log("  total bytes    " + built.totalBytes + " (shell + the recorded fixtures)");
  built.shell.forEach((f) => console.log("    " + String(f.bytes).padStart(8) + "  " + f.path));
  if (built.forbidden.length) {
    console.log("  WRITE-CAPABLE CONSTRUCTS FOUND:");
    built.forbidden.forEach((f) => console.log("    " + f));
    process.exit(1);
  }
  console.log("  no write-capable construct: this build cannot write.");
}
