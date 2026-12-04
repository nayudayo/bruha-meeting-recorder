import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import type { LibraryEntry } from "./api";
import {
  MSG_NEEDS_MODEL,
  MSG_TRANSCRIPT_LOCAL,
  MSG_TRANSCRIPT_WAITING,
  MSG_UPDATE_BUSY,
  recordingUploadLine,
  rowStatus,
  transcriptUploadLine,
  uploadNoteText,
} from "./sentences.ts";

const rust = (file: string) =>
  readFileSync(new URL(`../../${file}`, import.meta.url), "utf8");

function constant(source: string, name: string): string {
  const match = new RegExp(`pub const ${name}: &str =\\s*"([^"]*)"`).exec(
    source,
  );
  assert.ok(match, `${name} is in the Rust source`);
  return match[1] ?? "";
}

test("the two Library sentences are the app's own, word for word", () => {
  const upload = rust("crates/recorder-core/src/upload.rs");
  assert.equal(MSG_TRANSCRIPT_LOCAL, constant(upload, "MSG_TRANSCRIPT_LOCAL"));
  assert.equal(
    MSG_TRANSCRIPT_WAITING,
    constant(upload, "MSG_TRANSCRIPT_WAITING"),
  );
});

test("the needs-a-model sentence is the transcriber's", () => {
  const source = rust("app/src-tauri/src/transcriber.rs");
  const match = /const NEEDS_MODEL: &str = "([^"]*)"/.exec(source);
  assert.equal(MSG_NEEDS_MODEL, match?.[1]);
});

test("the update-blocked sentence is the one the app's install command gives", () => {
  const source = rust("app/src-tauri/src/updates.rs");
  const match = /const BUSY_RECORDING: &str = "([^"]*)"/.exec(source);
  assert.equal(MSG_UPDATE_BUSY, match?.[1]);
});

test("the sentence for a finished job is the one the app writes under the transcript", () => {
  assert.equal(
    uploadNoteText({ state: "queued" }),
    "Uploading the transcript to bruhaOS",
  );
  assert.equal(
    uploadNoteText({ state: "upload_off" }),
    "Transcript saved on this computer (upload is off)",
  );
  assert.equal(
    uploadNoteText({ state: "local_only" }),
    "Transcript saved on this computer",
  );
  assert.equal(
    uploadNoteText({
      state: "not_queued",
      detail: "the upload worker is gone",
    }),
    "Transcript saved on this computer: the upload worker is gone",
  );
});

test("every transcript upload state has its own sentence, and the reason is kept", () => {
  const states = [
    { state: "LocalOnly" },
    { state: "NotQueued" },
    { state: "WaitingForRecording" },
    { state: "Queued" },
    { state: "Uploading" },
    { state: "Done" },
    { state: "Failed", detail: "bruhaOS refused the transcript" },
    { state: "Dropped", detail: "Deleted on bruhaOS" },
  ] as const;
  const lines = states.map((s) => transcriptUploadLine(s));
  assert.equal(
    new Set(lines).size,
    states.length,
    "no two states read the same",
  );
  assert.ok(lines.every((l) => l.length > 0));
  assert.match(lines[6] ?? "", /bruhaOS refused the transcript/);
  assert.match(lines[7] ?? "", /Deleted on bruhaOS/);
});

test("a recording that is not in the upload queue says nothing about uploading", () => {
  assert.equal(recordingUploadLine({ state: "NotQueued" }), null);
  assert.equal(
    recordingUploadLine({ state: "Failed", detail: "No connection." }),
    "Upload failed: No connection.",
  );
});

function entry(extra: Partial<LibraryEntry>): LibraryEntry {
  return {
    folder: "/r/a",
    base: "a",
    title: "A",
    started_at: "2026-12-01T10:00:00+08:00",
    duration_ms: 1000,
    source: "manual",
    status: "Complete",
    mixed: null,
    tracks: [],
    speakers: false,
    transcript: "None",
    live_transcript: false,
    upload: { state: "Done" },
    transcript_upload: { state: "NotQueued" },
    ...extra,
  };
}

test("a row says whether there is a transcript, a live draft only, or nothing", () => {
  assert.deepEqual(rowStatus(entry({})), {
    transcript: { on: false, text: "No transcript" },
    detail: "On bruhaOS",
  });
  assert.equal(
    rowStatus(entry({ live_transcript: true })).transcript.text,
    "Live draft only",
  );
  const saved = rowStatus(
    entry({
      transcript: "Saved",
      transcript_upload: { state: "WaitingForRecording" },
    }),
  );
  assert.deepEqual(saved, {
    transcript: { on: true, text: "Transcript" },
    detail: MSG_TRANSCRIPT_WAITING,
  });
});
