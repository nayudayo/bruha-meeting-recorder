#!/usr/bin/env node
// Builds `bruha-recorder-host` (the Chrome Native Messaging host) and copies it to
// app/src-tauri/binaries/bruha-recorder-host-<target-triple>[.exe], where Tauri's
// `bundle.externalBin` looks for it. Tauri strips the triple again when it bundles.
//
//   node scripts/build-host.mjs [--target <triple>]
//
// The triple comes from --target, else TAURI_ENV_TARGET_TRIPLE (set by `tauri build` for its
// before-build command), else the host triple reported by `rustc -vV`.
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { storeExtensionId } from "./lib/store-package.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const outDir = join(root, "app", "src-tauri", "binaries");

function fail(message) {
  console.error(`build-host: ${message}`);
  process.exit(1);
}

function argTarget() {
  const at = process.argv.indexOf("--target");
  if (at === -1) return undefined;
  const value = process.argv[at + 1];
  if (!value || value.startsWith("--")) fail("--target needs a value");
  return value;
}

function hostTriple() {
  const out = spawnSync("rustc", ["-vV"], { encoding: "utf8" });
  if (out.status !== 0) fail(`rustc -vV failed: ${out.stderr || out.error}`);
  const line = out.stdout.split("\n").find((l) => l.startsWith("host: "));
  if (!line) fail("rustc -vV printed no host triple");
  return line.slice("host: ".length).trim();
}

// BRUHA_STORE_EXTENSION_ID (the Chrome Web Store item ID) is compiled into the host's allowed
// origins next to the dev ID. A bad value stops the build here instead of shipping a dead origin.
let storeId;
try {
  storeId = storeExtensionId(process.env);
} catch (error) {
  fail(error.message);
}
const cargoEnv = { ...process.env };
if (storeId) cargoEnv.BRUHA_STORE_EXTENSION_ID = storeId;
else delete cargoEnv.BRUHA_STORE_EXTENSION_ID;
console.error(
  storeId
    ? `build-host: allowed origins: the dev extension ID and the store ID ${storeId}`
    : "build-host: BRUHA_STORE_EXTENSION_ID is not set; allowed origins: the dev extension ID only",
);

const explicit = argTarget() ?? process.env.TAURI_ENV_TARGET_TRIPLE;
const triple = explicit || hostTriple();

const cargoArgs = [
  "build",
  "--release",
  "-p",
  "native-host",
  "--bin",
  "bruha-recorder-host",
];
cargoArgs.push("--message-format=json-render-diagnostics");
if (explicit) cargoArgs.push("--target", explicit);

console.error(`build-host: cargo ${cargoArgs.join(" ")}`);
const build = spawnSync("cargo", cargoArgs, {
  cwd: root,
  encoding: "utf8",
  env: cargoEnv,
  maxBuffer: 256 * 1024 * 1024,
  stdio: ["ignore", "pipe", "inherit"],
});
if (build.error) fail(`could not run cargo: ${build.error.message}`);
if (build.status !== 0) fail(`cargo build failed with status ${build.status}`);

// cargo reports where it put the executable, which also holds when CARGO_TARGET_DIR is set.
let executable;
for (const line of build.stdout.split("\n")) {
  if (!line.startsWith("{")) continue;
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    continue;
  }
  if (
    message.reason === "compiler-artifact" &&
    message.target?.name === "bruha-recorder-host" &&
    message.executable
  ) {
    executable = message.executable;
  }
}
if (!executable) fail("cargo did not report a bruha-recorder-host executable");

const suffix = triple.includes("windows") ? ".exe" : "";
const destination = join(outDir, `bruha-recorder-host-${triple}${suffix}`);
mkdirSync(outDir, { recursive: true });
copyFileSync(executable, destination);
console.error(`build-host: ${executable} -> ${destination}`);
