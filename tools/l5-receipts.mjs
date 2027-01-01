#!/usr/bin/env node
/* tools/l5-receipts.mjs — write the deploy receipts for the PUBLIC replay build.
 *
 * The house rule (QB9 §2.6): a deploy without receipts is a kill. This writes
 * receipts.json into the staged public build, listing the sha256 and byte count of
 * EVERY file that is published. After the deploy, root re-fetches each published
 * file and compares the bytes; a mismatch is a rollback.
 *
 * receipts.json cannot list its own hash (it would have to contain its own hash),
 * so it lists every OTHER published file and states its own exclusion explicitly.
 *
 * Usage:
 *   node tools/l5-receipts.mjs [--out dist/public] [--receipts dist/public/receipts.json]
 *
 *   --out       the staged public build to receipt (default dist/public)
 *   --receipts  where to write receipts.json (default <out>/receipts.json)
 */
import { readFileSync, writeFileSync, existsSync, statSync, readdirSync } from "node:fs";
import { join, dirname, relative, sep } from "node:path";
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";

const REPO = join(process.cwd());

function walk(dir, base, out) {
  for (const name of readdirSync(dir).sort()) {
    const p = join(dir, name);
    const st = statSync(p);
    if (st.isDirectory()) walk(p, base, out);
    else out.push(relative(base, p).split(sep).join("/"));
  }
  return out;
}

function sha256(buf) {
  return createHash("sha256").update(buf).digest("hex");
}

function gitCommit() {
  try {
    return execFileSync("git", ["-C", REPO, "rev-parse", "HEAD"], { encoding: "utf8" }).trim();
  } catch (e) {
    return null;
  }
}

function parseArgs(argv) {
  const out = { out: "dist/public", receipts: null };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--out") out.out = argv[++i];
    else if (argv[i] === "--receipts") out.receipts = argv[++i];
  }
  if (!out.receipts) out.receipts = join(out.out, "receipts.json");
  return out;
}

const args = parseArgs(process.argv.slice(2));
const outDir = args.out;
if (!existsSync(outDir)) {
  console.error("no staged public build at " + outDir + " - run tools/l4-tutorials/public-build.mjs first");
  process.exit(1);
}

const relReceipts = relative(outDir, args.receipts).split(sep).join("/");
const files = walk(outDir, outDir, []).filter((f) => f !== relReceipts);

const entries = [];
let totalBytes = 0;
for (const rel of files) {
  const bytes = readFileSync(join(outDir, rel));
  totalBytes += bytes.length;
  entries.push({ path: rel, sha256: sha256(bytes), bytes: bytes.length });
}

const receipts = {
  schema: "qroom-public-receipts/v1",
  generated_at: new Date().toISOString(),
  source_commit: gitCommit(),
  tier: "public replay - static, no writable endpoint, no code path that could create one",
  note: "receipts.json itself is excluded: it cannot contain its own hash.",
  file_count: entries.length,
  total_bytes: totalBytes,
  files: entries
};

writeFileSync(args.receipts, JSON.stringify(receipts, null, 2) + "\n");
console.log("receipts written to " + args.receipts);
console.log("  files       " + entries.length);
console.log("  total bytes " + totalBytes);
console.log("  commit      " + (receipts.source_commit || "(unknown)"));