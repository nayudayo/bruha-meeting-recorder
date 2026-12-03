// Rules for the Chrome Web Store package: which files may ship, the store manifest, the zip, and
// the store extension ID check. Used by scripts/build-store-extension.mjs and scripts/build-host.mjs,
// tested in extension/src/store-package.test.ts.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { crc32, deflateRawSync } from "node:zlib";

const here = dirname(fileURLToPath(import.meta.url));
export const DEV_MANIFEST_PATH = resolve(here, "../../extension/manifest.json");

/** The only files the store package may hold. A new file needs a conscious entry here. */
const ALLOWED_FILE =
  /^(manifest\.json|background\.js|content\.js|icons\/icon-(16|32|48|128)\.png)$/;
const REQUIRED_FILES = [
  "manifest.json",
  "background.js",
  "content.js",
  "icons/icon-128.png",
];
const SCRIPT_FILE = /\.js$/;
const STORE_ID = /^[a-p]{32}$/;
const STORE_ID_VAR = "BRUHA_STORE_EXTENSION_ID";

/** The dev manifest without `key`. The store assigns its own extension ID, so a pinned key must go. */
export function storeManifest(devManifest) {
  const { key: _key, ...rest } = devManifest;
  return rest;
}

function sameList(a, b) {
  return (
    JSON.stringify([...(a ?? [])].sort()) ===
    JSON.stringify([...(b ?? [])].sort())
  );
}

function contentMatches(manifest) {
  return (manifest.content_scripts ?? []).flatMap((s) => s.matches ?? []);
}

function assertSamePermissions(built, dev) {
  if (
    !sameList(built.permissions, dev.permissions) ||
    !sameList(built.host_permissions, dev.host_permissions) ||
    !sameList(contentMatches(built), contentMatches(dev))
  ) {
    throw new Error(
      "the built manifest's permissions, host_permissions or content script matches differ from extension/manifest.json",
    );
  }
}

function walk(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    return entry.isDirectory() ? walk(path) : [path];
  });
}

/**
 * Reads `distDir` and returns `{ name, data }` entries for the store zip, manifest rewritten
 * without `key`. Throws when anything outside the allow-list is present, a script carries a source
 * map link or a private key, a required file is missing, or the manifest's permissions differ from
 * the dev manifest.
 */
export function collectDistFiles(distDir, devManifestPath = DEV_MANIFEST_PATH) {
  const names = walk(distDir).map((path) =>
    relative(distDir, path).split(sep).join("/"),
  );
  for (const name of names) {
    if (!ALLOWED_FILE.test(name)) {
      throw new Error(`${name} is not allowed in the store package`);
    }
  }
  for (const required of REQUIRED_FILES) {
    if (!names.includes(required)) {
      throw new Error(`the build did not produce ${required}`);
    }
  }
  const files = names.map((name) => {
    const path = join(distDir, name);
    if (!statSync(path).isFile())
      throw new Error(`${name} is not a regular file`);
    const data = readFileSync(path);
    if (SCRIPT_FILE.test(name)) {
      const text = data.toString("utf8");
      if (/sourceMappingURL/.test(text)) {
        throw new Error(`${name} points at a source map`);
      }
      if (/-----BEGIN [A-Z ]*PRIVATE KEY-----/.test(text)) {
        throw new Error(`${name} holds a private key`);
      }
    }
    return { name, data };
  });
  const manifestEntry = files.find((f) => f.name === "manifest.json");
  const built = JSON.parse(manifestEntry.data.toString("utf8"));
  const dev = JSON.parse(readFileSync(devManifestPath, "utf8"));
  assertSamePermissions(built, dev);
  manifestEntry.data = Buffer.from(
    `${JSON.stringify(storeManifest(built), null, 2)}\n`,
  );
  return files.sort((a, b) => (a.name < b.name ? -1 : 1));
}

// Fixed DOS timestamp (1980-01-01 00:00) so the same input gives the same bytes.
const DOS_TIME = 0;
const DOS_DATE = (1 << 5) | 1;
const UNIX_FILE_MODE = (0o100644 << 16) >>> 0;

/** A zip (deflate) of `files`, in order, with no extra fields and fixed timestamps. */
export function buildStoreZip(files) {
  const locals = [];
  const centrals = [];
  let offset = 0;
  for (const { name, data } of files) {
    const nameBytes = Buffer.from(name, "utf8");
    const raw = Buffer.from(data);
    const packed = deflateRawSync(raw, { level: 9 });
    const crc = crc32(raw);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0x0800, 6);
    local.writeUInt16LE(8, 8);
    local.writeUInt16LE(DOS_TIME, 10);
    local.writeUInt16LE(DOS_DATE, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(packed.length, 18);
    local.writeUInt32LE(raw.length, 22);
    local.writeUInt16LE(nameBytes.length, 26);
    locals.push(local, nameBytes, packed);

    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE((3 << 8) | 20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0x0800, 8);
    central.writeUInt16LE(8, 10);
    central.writeUInt16LE(DOS_TIME, 12);
    central.writeUInt16LE(DOS_DATE, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(packed.length, 20);
    central.writeUInt32LE(raw.length, 24);
    central.writeUInt16LE(nameBytes.length, 28);
    central.writeUInt32LE(UNIX_FILE_MODE, 38);
    central.writeUInt32LE(offset, 42);
    centrals.push(central, nameBytes);
    offset += local.length + nameBytes.length + packed.length;
  }
  const centralBytes = Buffer.concat(centrals);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(files.length, 8);
  end.writeUInt16LE(files.length, 10);
  end.writeUInt32LE(centralBytes.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, centralBytes, end]);
}

/**
 * The Chrome Web Store item ID from `BRUHA_STORE_EXTENSION_ID`: undefined when unset or blank,
 * the trimmed ID when valid (32 letters a-p), an error otherwise. An unchecked value would put a
 * dead origin in the native host's `allowed_origins`.
 */
export function storeExtensionId(env) {
  const value = (env[STORE_ID_VAR] ?? "").trim();
  if (value === "") return undefined;
  if (!STORE_ID.test(value)) {
    throw new Error(
      `${STORE_ID_VAR} must be 32 lowercase letters a to p (the item ID from the Chrome Web Store dashboard), got "${value}"`,
    );
  }
  return value;
}
