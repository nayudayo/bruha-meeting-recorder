import assert from "node:assert/strict";
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { buildRelease, checkSignature } from "./lib/release-feed.mjs";

// A real signature, made with a throwaway key whose secret half was deleted, for version 0.2.0
// (the Rust updater tests use the same files).
const SIG = readFileSync(
  fileURLToPath(
    new URL(
      "../app/src-tauri/tests/fixtures/updater/artifact.bin.sig",
      import.meta.url,
    ),
  ),
  "utf8",
).trim();

const ARTIFACTS = {
  "installers-macos-15/macos/Bruha Recorder.app.tar.gz": true,
  "installers-macos-15/dmg/Bruha Recorder_0.2.0_aarch64.dmg": false,
  "installers-windows-latest/nsis/Bruha Recorder_0.2.0_x64-setup.exe": true,
  "installers-windows-latest/msi/Bruha Recorder_0.2.0_x64_en-US.msi": false,
  "installers-ubuntu-22.04/appimage/bruha-recorder_0.2.0_amd64.AppImage": true,
  "installers-ubuntu-22.04/deb/Bruha Recorder_0.2.0_amd64.deb": false,
  "installers-ubuntu-22.04/rpm/Bruha Recorder-0.2.0-1.x86_64.rpm": false,
};

function workspace(extra = (_files) => {}) {
  const dir = mkdtempSync(join(tmpdir(), "release-feed-"));
  const inDir = join(dir, "in");
  const files = new Map();
  for (const [path, signed] of Object.entries(ARTIFACTS)) {
    files.set(path, `bytes of ${path}`);
    if (signed) files.set(`${path}.sig`, `${SIG}\n`);
  }
  extra(files);
  for (const [path, text] of files) {
    const full = join(inDir, path);
    mkdirSync(join(full, ".."), { recursive: true });
    writeFileSync(full, text);
  }
  return { dir, inDir, outDir: join(dir, "out") };
}

const base = (ws, over = {}) => ({
  inDir: ws.inDir,
  outDir: ws.outDir,
  version: "0.2.0",
  tag: "v0.2.0",
  repo: "nayudayo/bruha-meeting-recorder",
  notes: "n",
  now: new Date("2026-12-04T09:00:00.123Z"),
  ...over,
});

test("a full build gives latest.json for the three platforms and space-free asset names", () => {
  const ws = workspace();
  try {
    const { feed, unversioned } = buildRelease(base(ws));
    assert.deepEqual(
      unversioned,
      [],
      "the fixture signature carries its version",
    );
    assert.equal(feed.version, "0.2.0");
    assert.equal(feed.pub_date, "2026-12-04T09:00:00Z");
    assert.deepEqual(Object.keys(feed.platforms).sort(), [
      "darwin-aarch64",
      "linux-x86_64",
      "windows-x86_64",
    ]);
    const base_url =
      "https://github.com/nayudayo/bruha-meeting-recorder/releases/download/v0.2.0";
    assert.equal(
      feed.platforms["darwin-aarch64"].url,
      `${base_url}/Bruha-Recorder_0.2.0_aarch64.app.tar.gz`,
    );
    assert.equal(
      feed.platforms["windows-x86_64"].url,
      `${base_url}/Bruha-Recorder_0.2.0_x64-setup.exe`,
    );
    assert.equal(
      feed.platforms["linux-x86_64"].url,
      `${base_url}/Bruha-Recorder_0.2.0_amd64.AppImage`,
    );
    for (const platform of Object.values(feed.platforms)) {
      assert.equal(
        platform.signature,
        SIG,
        "the content of the .sig file, not a path",
      );
    }
    const written = JSON.parse(
      readFileSync(join(ws.outDir, "latest.json"), "utf8"),
    );
    assert.deepEqual(written, feed);

    const out = readdirSync(ws.outDir).sort();
    assert.ok(
      out.every((name) => !name.includes(" ")),
      `no spaces: ${out}`,
    );
    for (const platform of Object.values(feed.platforms)) {
      const asset = platform.url.split("/").pop();
      assert.ok(out.includes(asset), `${asset} is uploaded`);
      assert.ok(out.includes(`${asset}.sig`), `${asset}.sig is uploaded`);
    }
    for (const installer of [
      "Bruha-Recorder_0.2.0_aarch64.dmg",
      "Bruha-Recorder_0.2.0_x64_en-US.msi",
      "Bruha-Recorder_0.2.0_amd64.deb",
      "Bruha-Recorder_0.2.0_x86_64.rpm",
    ]) {
      assert.ok(out.includes(installer), `${installer} is uploaded`);
    }
  } finally {
    rmSync(ws.dir, { recursive: true, force: true });
  }
});

test("a tag that is not v<version> is refused", () => {
  const ws = workspace();
  try {
    assert.throws(
      () => buildRelease(base(ws, { tag: "v0.2.1" })),
      /tag is v0\.2\.1 but tauri\.conf\.json says 0\.2\.0/,
    );
    assert.throws(
      () => buildRelease(base(ws, { version: "0.2" })),
      /not a version/,
    );
  } finally {
    rmSync(ws.dir, { recursive: true, force: true });
  }
});

test("a missing artifact, a doubled one and a missing signature are each refused", () => {
  const missing = workspace((files) => {
    files.delete(
      "installers-windows-latest/nsis/Bruha Recorder_0.2.0_x64-setup.exe",
    );
    files.delete(
      "installers-windows-latest/nsis/Bruha Recorder_0.2.0_x64-setup.exe.sig",
    );
  });
  const doubled = workspace((files) => {
    files.set("installers-linux-2/x.AppImage", "x");
    files.set("installers-linux-2/x.AppImage.sig", `${SIG}\n`);
  });
  const unsigned = workspace((files) => {
    files.delete("installers-macos-15/macos/Bruha Recorder.app.tar.gz.sig");
  });
  try {
    assert.throws(
      () => buildRelease(base(missing)),
      /Windows NSIS setup \.exe is missing/,
    );
    assert.throws(
      () => buildRelease(base(doubled)),
      /Linux \.AppImage is there 2 times/,
    );
    assert.throws(() => buildRelease(base(unsigned)), /has no \.sig file/);
  } finally {
    for (const ws of [missing, doubled, unsigned]) {
      rmSync(ws.dir, { recursive: true, force: true });
    }
  }
});

test("a signature made for another version, an empty one and a garbled one are refused", () => {
  assert.equal(checkSignature(SIG, "0.2.0", "x.sig"), "0.2.0");
  assert.throws(
    () => checkSignature(SIG, "0.3.0", "x.sig"),
    /signed for version 0\.2\.0, not 0\.3\.0/,
  );
  assert.throws(() => checkSignature("  \n", "0.2.0", "x.sig"), /is empty/);
  assert.throws(
    () =>
      checkSignature(
        Buffer.from("not a signature").toString("base64"),
        "0.2.0",
        "x.sig",
      ),
    /not a minisign signature/,
  );
  const stale = workspace((files) => {
    files.set(
      "installers-macos-15/macos/Bruha Recorder.app.tar.gz.sig",
      Buffer.from(
        "untrusted comment: x\nRWQxxxx\ntrusted comment: timestamp:1\tfile:a\tversion:0.1.0\nzzzz\n",
      ).toString("base64"),
    );
  });
  try {
    assert.throws(
      () => buildRelease(base(stale)),
      /signed for version 0\.1\.0, not 0\.2\.0/,
    );
  } finally {
    rmSync(stale.dir, { recursive: true, force: true });
  }
});

test("a signature with no version in it is accepted and reported", () => {
  const old = Buffer.from(
    "untrusted comment: x\nRWQxxxx\ntrusted comment: timestamp:1\tfile:a\nzzzz\n",
  ).toString("base64");
  assert.equal(checkSignature(old, "0.2.0", "x.sig"), null);
});
