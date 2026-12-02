import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

// Must equal `EXTENSION_ID` in crates/native-host/src/install.rs: the host manifest only lets this
// exact extension origin in.
const EXTENSION_ID = "hhjceofonkobgnihicmianokbnddcgcf";

interface Manifest {
  manifest_version: number;
  key: string;
  permissions: string[];
  host_permissions: string[];
  background: { service_worker: string };
  content_scripts: Array<{ matches: string[]; js: string[] }>;
  action: Record<string, unknown>;
}

const manifest = JSON.parse(
  readFileSync(resolve(import.meta.dirname, "../manifest.json"), "utf8"),
) as Manifest;

/** Chrome's rule: SHA-256 of the DER public key, first 16 bytes as hex, each digit 0-f shown as a-p. */
function extensionIdFromKey(base64Der: string): string {
  const hex = createHash("sha256")
    .update(Buffer.from(base64Der, "base64"))
    .digest("hex")
    .slice(0, 32);
  return [...hex]
    .map((digit) =>
      String.fromCharCode("a".charCodeAt(0) + Number.parseInt(digit, 16)),
    )
    .join("");
}

describe("manifest", () => {
  it("pins the key whose ID the native host allows", () => {
    expect(extensionIdFromKey(manifest.key)).toBe(EXTENSION_ID);
  });

  it("asks only for native messaging and tabs, and only on Meet", () => {
    expect(manifest.manifest_version).toBe(3);
    expect([...manifest.permissions].sort()).toEqual([
      "nativeMessaging",
      "tabs",
    ]);
    expect(manifest.host_permissions).toEqual(["https://meet.google.com/*"]);
    expect(manifest.content_scripts).toEqual([
      expect.objectContaining({
        matches: ["https://meet.google.com/*"],
        js: ["content.js"],
      }),
    ]);
  });

  it("has a badge but no popup", () => {
    expect(manifest.action).not.toHaveProperty("default_popup");
    expect(manifest.background.service_worker).toBe("background.js");
  });
});

describe("sample-events.jsonl", () => {
  const lines = readFileSync(
    resolve(import.meta.dirname, "../fixtures/sample-events.jsonl"),
    "utf8",
  )
    .split("\n")
    .filter((line) => line.trim() !== "");
  const allowed = new Set([
    "v",
    "kind",
    "meet_session",
    "title",
    "name",
    "duration_ms",
    "at",
  ]);
  const kinds = new Set([
    "call_started",
    "call_ended",
    "speaker_changed",
    "caption_block",
    "title",
    "detector_health",
  ]);

  it("has at least six lines", () => {
    expect(lines.length).toBeGreaterThanOrEqual(6);
  });

  it("matches the ExtensionMessage v1 shape and never carries caption text", () => {
    for (const line of lines) {
      const message = JSON.parse(line) as Record<string, unknown>;
      expect(message.v).toBe(1);
      expect(kinds.has(String(message.kind))).toBe(true);
      expect(typeof message.meet_session).toBe("string");
      expect(typeof message.at).toBe("number");
      for (const key of Object.keys(message))
        expect(allowed.has(key)).toBe(true);
    }
  });
});
