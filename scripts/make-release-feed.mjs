#!/usr/bin/env node
// Prepares the files of one GitHub Release: the installers, the signed updater artifacts and
// latest.json. The release workflow runs it after the three `bundle` jobs, then uploads `--out`.
//
//   node scripts/make-release-feed.mjs --in artifacts --out release --tag v0.2.0 --repo owner/name
//
// It refuses a tag that is not v<version in tauri.conf.json>, a missing or doubled artifact, a
// missing .sig, and a .sig made for another version. It never reads a private key.
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { buildRelease } from "./lib/release-feed.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");

function fail(message) {
  console.error(`make-release-feed: ${message}`);
  process.exit(1);
}

function option(name) {
  const at = process.argv.indexOf(`--${name}`);
  const value = at === -1 ? undefined : process.argv[at + 1];
  if (!value || value.startsWith("--")) fail(`--${name} is required`);
  return value;
}

const conf = JSON.parse(
  readFileSync(resolve(root, "app/src-tauri/tauri.conf.json"), "utf8"),
);
try {
  const { feed, unversioned } = buildRelease({
    inDir: resolve(option("in")),
    outDir: resolve(option("out")),
    version: conf.version,
    tag: option("tag"),
    repo: option("repo"),
    notes: `Bruha Recorder ${conf.version}. The installers are not code-signed: see the Install section of the README.`,
  });
  for (const [key, platform] of Object.entries(feed.platforms)) {
    console.error(`  ${key}: ${platform.url}`);
  }
  if (unversioned.length > 0) {
    console.error(
      `make-release-feed: warning: no signed version in the signature of ${unversioned.join(", ")}`,
    );
  }
  console.error(`make-release-feed: latest.json for ${feed.version}`);
} catch (error) {
  fail(error.message);
}
