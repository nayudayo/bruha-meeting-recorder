import assert from "node:assert/strict";
import { test } from "node:test";
import {
  formatBytes,
  formatClock,
  formatDuration,
  formatStarted,
  hourTakes,
  matchesQuery,
  percentOf,
  stamp,
  transcriptText,
} from "./format.ts";

test("the clock matches the tray's: minutes and seconds, then hours", () => {
  assert.equal(formatClock(0), "00:00");
  assert.equal(formatClock(59_999), "00:59");
  assert.equal(formatClock(724_000), "12:04");
  assert.equal(formatClock(3_725_000), "1:02:05");
  assert.equal(formatClock(-5), "00:00");
});

test("a segment time is hh:mm:ss, as the .txt transcript writes it", () => {
  assert.equal(stamp(1_000), "00:00:01");
  assert.equal(stamp(3_725_000), "01:02:05");
});

test("durations are rounded to minutes and say hours past the first", () => {
  assert.equal(formatDuration(20_000), "under 1 min");
  assert.equal(formatDuration(47 * 60_000), "47 min");
  assert.equal(formatDuration(60 * 60_000), "1 h");
  assert.equal(formatDuration(62 * 60_000), "1 h 2 min");
});

test("the start time is read from the text as written, whatever the zone of this computer", () => {
  assert.equal(formatStarted("2026-12-01T14:30:05+08:00"), "Tue 1 Dec, 14:30");
  assert.equal(formatStarted("2026-12-03T23:59:59-05:00"), "Thu 3 Dec, 23:59");
  assert.equal(formatStarted("not a date"), "not a date");
});

test("sizes use decimal units, as a download page does", () => {
  assert.equal(formatBytes(885_098), "885 KB");
  assert.equal(formatBytes(874_188_075), "874 MB");
  assert.equal(formatBytes(3_095_033_483), "3.1 GB");
  assert.equal(formatBytes(512), "512 B");
});

test("a percent never leaves 0 to 100", () => {
  assert.equal(percentOf(0, 0), 0);
  assert.equal(percentOf(50, 200), 25);
  assert.equal(percentOf(999, 1000), 99);
  assert.equal(percentOf(2000, 1000), 100);
});

test("search wants every word, in the title or the date", () => {
  const entry = {
    title: "Weekly sync",
    started_at: "2026-12-03T10:00:12+08:00",
  };
  assert.equal(matchesQuery(entry, ""), true);
  assert.equal(matchesQuery(entry, "WEEKLY"), true);
  assert.equal(matchesQuery(entry, "sync dec"), true);
  assert.equal(matchesQuery(entry, "sync budget"), false);
});

test("the copied transcript is one line per segment with the speaker when there is one", () => {
  const text = transcriptText([
    { start_ms: 1000, text: "Kumusta,   let's start.", speaker: "Ana" },
    { start_ms: 4000, text: "   ", speaker: null },
    { start_ms: 65_000, text: "Sige.", speaker: null },
  ]);
  assert.equal(
    text,
    "[00:00:01] Ana: Kumusta, let's start.\n[00:01:05] Sige.\n",
  );
});

test("a measured speed says how long an hour of audio takes, never more precisely than it was measured", () => {
  assert.equal(hourTakes(0.31), "about 19 min");
  assert.equal(hourTakes(0.001), "about 1 min");
  assert.equal(hourTakes(1.5), "about 1 h 30 min");
});
