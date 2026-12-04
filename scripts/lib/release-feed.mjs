// Builds the files of one GitHub Release from the installers the `bundle` jobs uploaded: the
// installers, the signed updater artifacts, and `latest.json`, the feed the app's updater reads
// (plugin config `plugins.updater.endpoints`). Pure file work, no network, so the test runs it on
// fixtures. The signing itself is done by `tauri build` (TAURI_SIGNING_PRIVATE_KEY); this only
// checks what that left behind.

import {
  copyFileSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";

const VERSION = /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/;

// One entry per platform in latest.json: which file is the updater artifact, and the space-free
// name it gets on the release (GitHub rewrites spaces in asset names, which would break the URL).
export const PLATFORMS = [
  {
    key: "darwin-aarch64",
    label: "the macOS .app.tar.gz",
    match: (name) => name.endsWith(".app.tar.gz"),
    asset: (v) => `Bruha-Recorder_${v}_aarch64.app.tar.gz`,
  },
  {
    key: "windows-x86_64",
    label: "the Windows NSIS setup .exe",
    match: (name) => name.endsWith("-setup.exe"),
    asset: (v) => `Bruha-Recorder_${v}_x64-setup.exe`,
  },
  {
    key: "linux-x86_64",
    label: "the Linux .AppImage",
    match: (name) => name.endsWith(".AppImage"),
    asset: (v) => `Bruha-Recorder_${v}_amd64.AppImage`,
  },
];

// Installers people download by hand. They are not in latest.json.
export const INSTALLERS = [
  {
    label: "the macOS .dmg",
    match: (name) => name.endsWith(".dmg"),
    asset: (v) => `Bruha-Recorder_${v}_aarch64.dmg`,
  },
  {
    label: "the Windows .msi",
    match: (name) => name.endsWith(".msi"),
    asset: (v) => `Bruha-Recorder_${v}_x64_en-US.msi`,
  },
  {
    label: "the Linux .deb",
    match: (name) => name.endsWith(".deb"),
    asset: (v) => `Bruha-Recorder_${v}_amd64.deb`,
  },
  {
    label: "the Linux .rpm",
    match: (name) => name.endsWith(".rpm"),
    asset: (v) => `Bruha-Recorder_${v}_x86_64.rpm`,
  },
];

/** Every file under `dir`, as `{ name, path }`. */
export function listFiles(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...listFiles(path));
    else out.push({ name: entry.name, path });
  }
  return out;
}

function exactlyOne(files, kind, version) {
  const found = files.filter((f) => kind.match(f.name));
  if (found.length === 0) {
    throw new Error(`${kind.label} is missing from the build output`);
  }
  if (found.length > 1) {
    throw new Error(
      `${kind.label} is there ${found.length} times (${found.map((f) => f.name).join(", ")}); expected one`,
    );
  }
  return { file: found[0], asset: kind.asset(version) };
}

/**
 * Checks the text of a `.sig` file the way the updater reads it: base64 of a minisign signature.
 * Returns the version in its trusted comment (the signed part), or null when it carries none. A
 * signature signed for another version is refused, so a stale `.sig` cannot ride along.
 */
export function checkSignature(text, version, where) {
  const body = text.trim();
  if (!body) throw new Error(`${where} is empty`);
  let decoded;
  try {
    decoded = Buffer.from(body, "base64").toString("utf8");
  } catch {
    throw new Error(`${where} is not base64`);
  }
  const lines = decoded.split("\n");
  if (!lines[0]?.startsWith("untrusted comment:") || !lines[1]) {
    throw new Error(`${where} is not a minisign signature`);
  }
  const trusted = lines.find((l) => l.startsWith("trusted comment:")) ?? "";
  const signed = /(?:^|\t|\s)version:(\S+)/.exec(trusted)?.[1] ?? null;
  if (signed !== null && signed !== version) {
    throw new Error(
      `${where} was signed for version ${signed}, not ${version}`,
    );
  }
  return signed;
}

/**
 * Copies the release files from `inDir` into `outDir` and writes `latest.json` there.
 * Throws on anything missing, doubled, unsigned or signed for another version.
 */
export function buildRelease({
  inDir,
  outDir,
  version,
  tag,
  repo,
  notes,
  now = new Date(),
}) {
  if (!VERSION.test(version)) throw new Error(`"${version}" is not a version`);
  if (tag !== `v${version}`) {
    throw new Error(
      `the tag is ${tag} but tauri.conf.json says ${version}: bump the version, then tag v${version}`,
    );
  }
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo)) {
    throw new Error(`"${repo}" is not an owner/name repository`);
  }
  const files = listFiles(inDir);
  mkdirSync(outDir, { recursive: true });
  const platforms = {};
  const unversioned = [];
  for (const platform of PLATFORMS) {
    const { file, asset } = exactlyOne(files, platform, version);
    const sig = files.find((f) => f.path === `${file.path}.sig`);
    if (!sig) throw new Error(`${file.name} has no .sig file next to it`);
    const signature = readFileSync(sig.path, "utf8").trim();
    const signed = checkSignature(signature, version, `${file.name}.sig`);
    if (signed === null) unversioned.push(file.name);
    copyFileSync(file.path, join(outDir, asset));
    writeFileSync(join(outDir, `${asset}.sig`), `${signature}\n`);
    platforms[platform.key] = {
      signature,
      url: `https://github.com/${repo}/releases/download/${tag}/${asset}`,
    };
  }
  for (const installer of INSTALLERS) {
    const found = files.filter((f) => installer.match(f.name));
    if (found.length > 1) {
      throw new Error(`${installer.label} is there ${found.length} times`);
    }
    if (found[0]) {
      copyFileSync(found[0].path, join(outDir, installer.asset(version)));
    }
  }
  const feed = {
    version,
    notes,
    pub_date: now.toISOString().replace(/\.\d{3}Z$/, "Z"),
    platforms,
  };
  writeFileSync(
    join(outDir, "latest.json"),
    `${JSON.stringify(feed, null, 2)}\n`,
  );
  return { feed, unversioned };
}
