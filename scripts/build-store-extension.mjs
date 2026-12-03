#!/usr/bin/env node
// Builds the Chrome Web Store package: builds `extension/dist`, checks it against the store
// allow-list, drops `key` from the manifest, and writes
// store/bruha-recorder-extension-<version>.zip. It uploads nothing: publishing is a manual step
// (README: Publish to Chrome Web Store).
//
//   node scripts/build-store-extension.mjs [--skip-build]
import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { buildStoreZip, collectDistFiles } from "./lib/store-package.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const dist = join(root, "extension", "dist");
const storeDir = join(root, "store");

function fail(message) {
  console.error(`build-store-extension: ${message}`);
  process.exit(1);
}

if (!process.argv.includes("--skip-build")) {
  const pnpm = process.platform === "win32" ? "pnpm.cmd" : "pnpm";
  console.error("build-store-extension: pnpm --filter extension build");
  const build = spawnSync(pnpm, ["--filter", "extension", "build"], {
    cwd: root,
    stdio: "inherit",
  });
  if (build.error) fail(`could not run pnpm: ${build.error.message}`);
  if (build.status !== 0)
    fail(`the extension build failed with status ${build.status}`);
}

let files;
try {
  files = collectDistFiles(dist);
} catch (error) {
  fail(error.message);
}

const manifest = JSON.parse(
  files.find((f) => f.name === "manifest.json").data.toString("utf8"),
);
if ("key" in manifest) fail("the store manifest still has a key");
const output = join(
  storeDir,
  `bruha-recorder-extension-${manifest.version}.zip`,
);
mkdirSync(storeDir, { recursive: true });
const zip = buildStoreZip(files);
writeFileSync(output, zip);

// Read the file back: what is on disk is what gets uploaded.
const written = readFileSync(output);
if (!written.equals(zip))
  fail(`${output} does not hold the bytes that were built`);
console.error(`build-store-extension: ${output} (${zip.length} bytes)`);
for (const { name, data } of files)
  console.error(`  ${name} (${data.length} bytes)`);
console.log(output);
