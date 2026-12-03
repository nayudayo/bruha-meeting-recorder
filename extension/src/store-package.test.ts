import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { inflateRawSync } from "node:zlib";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  ALLOWED_FILE,
  buildStoreZip,
  collectDistFiles,
  storeExtensionId,
  storeManifest,
} from "../../scripts/lib/store-package.mjs";

const devManifestPath = resolve(import.meta.dirname, "../manifest.json");
const devManifest = JSON.parse(readFileSync(devManifestPath, "utf8")) as Record<
  string,
  unknown
>;

/** Reads a zip back by its central directory, independent of the writer under test. */
function readZip(zip: Buffer): Map<string, Buffer> {
  const eocd = zip.lastIndexOf(Buffer.from([0x50, 0x4b, 0x05, 0x06]));
  expect(eocd).toBeGreaterThanOrEqual(0);
  const count = zip.readUInt16LE(eocd + 10);
  let offset = zip.readUInt32LE(eocd + 16);
  const files = new Map<string, Buffer>();
  for (let i = 0; i < count; i++) {
    expect(zip.readUInt32LE(offset)).toBe(0x02014b50);
    const method = zip.readUInt16LE(offset + 10);
    const size = zip.readUInt32LE(offset + 20);
    const nameLength = zip.readUInt16LE(offset + 28);
    const extraLength = zip.readUInt16LE(offset + 30);
    const commentLength = zip.readUInt16LE(offset + 32);
    const local = zip.readUInt32LE(offset + 42);
    const name = zip.toString("utf8", offset + 46, offset + 46 + nameLength);
    const localNameLength = zip.readUInt16LE(local + 26);
    const localExtraLength = zip.readUInt16LE(local + 28);
    const start = local + 30 + localNameLength + localExtraLength;
    const raw = zip.subarray(start, start + size);
    files.set(name, method === 8 ? inflateRawSync(raw) : Buffer.from(raw));
    offset += 46 + nameLength + extraLength + commentLength;
  }
  return files;
}

let dist: string;

function writeDist(files: Record<string, string | Buffer>): void {
  for (const [name, data] of Object.entries(files)) {
    const path = join(dist, name);
    mkdirSync(join(path, ".."), { recursive: true });
    writeFileSync(path, data);
  }
}

const goodDist = () => ({
  "manifest.json": JSON.stringify(devManifest),
  "background.js": "export {};\n",
  "content.js": "(function(){})();\n",
  "icons/icon-16.png": Buffer.from([1]),
  "icons/icon-32.png": Buffer.from([2]),
  "icons/icon-48.png": Buffer.from([3]),
  "icons/icon-128.png": Buffer.from([4]),
});

beforeEach(() => {
  dist = mkdtempSync(join(tmpdir(), "bruha-store-"));
});
afterEach(() => {
  rmSync(dist, { recursive: true, force: true });
});

describe("storeManifest", () => {
  it("drops key and changes nothing else in the real manifest", () => {
    expect(devManifest).toHaveProperty("key");
    const store = storeManifest(devManifest) as Record<string, unknown>;
    expect(store).not.toHaveProperty("key");
    const { key: _key, ...rest } = devManifest;
    expect(store).toEqual(rest);
  });

  it("keeps exactly the permissions of the dev manifest", () => {
    const store = storeManifest(devManifest) as {
      permissions: string[];
      host_permissions: string[];
    };
    expect([...store.permissions].sort()).toEqual(["nativeMessaging", "tabs"]);
    expect(store.host_permissions).toEqual(["https://meet.google.com/*"]);
  });

  it("names every icon file it references", () => {
    const icons = devManifest.icons as Record<string, string>;
    expect(Object.keys(icons).sort()).toEqual(["128", "16", "32", "48"]);
    for (const path of Object.values(icons)) {
      expect(path).toMatch(/^icons\/icon-\d+\.png$/);
    }
  });

  it("keeps the summary within the store's 132 characters", () => {
    expect(String(devManifest.description).length).toBeLessThanOrEqual(132);
  });
});

describe("collectDistFiles", () => {
  it("lists exactly the built files, manifest without key", () => {
    writeDist(goodDist());
    const files = collectDistFiles(dist);
    expect(files.map((f) => f.name).sort()).toEqual([
      "background.js",
      "content.js",
      "icons/icon-128.png",
      "icons/icon-16.png",
      "icons/icon-32.png",
      "icons/icon-48.png",
      "manifest.json",
    ]);
    const manifest = files.find((f) => f.name === "manifest.json");
    expect(JSON.parse(String(manifest?.data))).not.toHaveProperty("key");
  });

  it.each([
    ["a source map", { "background.js.map": "{}" }],
    ["an .env file", { ".env": "TOKEN=1" }],
    ["a stray config", { "vite.config.ts": "export default {}" }],
    ["a nested file", { "src/background.ts": "x" }],
    ["a test file", { "background.test.js": "x" }],
  ])("refuses %s", (_label, extra) => {
    writeDist({ ...goodDist(), ...extra });
    expect(() => collectDistFiles(dist)).toThrow(
      /not allowed in the store package/,
    );
  });

  it("refuses a script that points at a source map", () => {
    writeDist({
      ...goodDist(),
      "background.js": "export {};\n//# sourceMappingURL=background.js.map\n",
    });
    expect(() => collectDistFiles(dist)).toThrow(/source map/);
  });

  it("refuses a script that holds a private key", () => {
    writeDist({
      ...goodDist(),
      "content.js": "const k='-----BEGIN PRIVATE KEY-----';",
    });
    expect(() => collectDistFiles(dist)).toThrow(/private key/);
  });

  it("refuses a dist with no icon, because the store reads the 128 icon from the zip", () => {
    const files = goodDist() as Record<string, string | Buffer>;
    delete files["icons/icon-128.png"];
    writeDist(files);
    expect(() => collectDistFiles(dist)).toThrow(/icons\/icon-128\.png/);
  });

  it("refuses a manifest that lists a permission the dev manifest does not", () => {
    writeDist({
      ...goodDist(),
      "manifest.json": JSON.stringify({
        ...devManifest,
        permissions: ["nativeMessaging", "tabs", "cookies"],
      }),
    });
    expect(() => collectDistFiles(dist)).toThrow(/in: permissions/);
  });

  it("refuses an added content_security_policy", () => {
    writeDist({
      ...goodDist(),
      "manifest.json": JSON.stringify({
        ...devManifest,
        content_security_policy: {
          extension_pages: "script-src 'self' https://cdn.example.com",
        },
      }),
    });
    expect(() => collectDistFiles(dist)).toThrow(/in: content_security_policy/);
  });

  it("refuses a changed content script file", () => {
    writeDist({
      ...goodDist(),
      "manifest.json": JSON.stringify({
        ...devManifest,
        content_scripts: [
          {
            matches: ["https://meet.google.com/*"],
            js: ["other.js"],
            run_at: "document_idle",
          },
        ],
      }),
    });
    expect(() => collectDistFiles(dist)).toThrow(/in: content_scripts/);
  });

  it("accepts a manifest equal to the source apart from key", () => {
    const { key: _key, ...withoutKey } = devManifest;
    writeDist({
      ...goodDist(),
      "manifest.json": JSON.stringify(withoutKey),
    });
    expect(() => collectDistFiles(dist)).not.toThrow();
  });
});

describe("buildStoreZip", () => {
  it("holds only the dist files and round-trips their bytes", () => {
    writeDist(goodDist());
    const files = collectDistFiles(dist);
    const zip = readZip(buildStoreZip(files));
    expect([...zip.keys()].sort()).toEqual(files.map((f) => f.name).sort());
    for (const name of zip.keys()) expect(name).toMatch(ALLOWED_FILE);
    for (const file of files) {
      expect(zip.get(file.name)?.equals(Buffer.from(file.data))).toBe(true);
    }
    expect(zip.has("manifest.json")).toBe(true);
    expect(JSON.parse(String(zip.get("manifest.json")))).not.toHaveProperty(
      "key",
    );
  });

  it("is byte-identical on a second run, so a rebuild is checkable", () => {
    writeDist(goodDist());
    const files = collectDistFiles(dist);
    expect(buildStoreZip(files).equals(buildStoreZip(files))).toBe(true);
  });
});

describe("storeExtensionId", () => {
  const ID = "abcdefghijklmnopabcdefghijklmnop";
  it("is undefined when unset or blank", () => {
    expect(storeExtensionId({})).toBeUndefined();
    expect(
      storeExtensionId({ BRUHA_STORE_EXTENSION_ID: "  " }),
    ).toBeUndefined();
  });
  it("returns a valid 32-letter a-p ID", () => {
    expect(storeExtensionId({ BRUHA_STORE_EXTENSION_ID: ` ${ID}\n` })).toBe(ID);
  });
  it.each([
    "short",
    "ABCDEFGHIJKLMNOPABCDEFGHIJKLMNOP",
    `${ID}a`,
    "q".repeat(32),
  ])("refuses %s", (bad) => {
    expect(() => storeExtensionId({ BRUHA_STORE_EXTENSION_ID: bad })).toThrow(
      /BRUHA_STORE_EXTENSION_ID/,
    );
  });
});

describe("store images", () => {
  /** PNG width and height from the IHDR chunk. */
  function pngSize(path: string): [number, number] {
    const bytes = readFileSync(path);
    expect(bytes.subarray(1, 4).toString()).toBe("PNG");
    return [bytes.readUInt32BE(16), bytes.readUInt32BE(20)];
  }
  const assets = resolve(import.meta.dirname, "../../store/assets");

  it("has the 128 store icon, the icons the manifest names, and the promo tile at their sizes", () => {
    const icons = resolve(import.meta.dirname, "../icons");
    for (const size of [16, 32, 48, 128]) {
      expect(pngSize(join(icons, `icon-${size}.png`))).toEqual([size, size]);
    }
    expect(pngSize(join(assets, "icon-128.png"))).toEqual([128, 128]);
    expect(pngSize(join(assets, "promo-small-440x280.png"))).toEqual([
      440, 280,
    ]);
  });

  it("has three 1280x800 screenshots", () => {
    for (const name of [
      "screenshot-1-call-detected",
      "screenshot-2-library",
      "screenshot-3-transcript",
    ]) {
      expect(pngSize(join(assets, `${name}.png`))).toEqual([1280, 800]);
    }
  });
});
