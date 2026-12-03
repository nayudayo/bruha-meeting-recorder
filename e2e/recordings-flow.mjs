// Recorder -> upload -> Recordings page -> download, with authorisation, against the LOCAL bruhaOS
// stack (Task 18, steps 1-4). Local only: the script reads the bruhaOS web/.env.local and refuses to
// run unless DATABASE_URL is 127.0.0.1:55322/bruha_e2e and the Supabase URL is 127.0.0.1:55321.
//
//   node e2e/recordings-flow.mjs
//
// Needs: the local stack up, a bruhaOS dev server on :3201 with DEV_AUTH_BYPASS_STAFF=staff2@example.test
// (the page is open to staff2 through the bypass), and `cargo build -p recorder-cli`.
// Optional environment:
//   BRUHA_SERVER           default http://os.localhost:3201
//   BRUHAOS_WEB_DIR        the bruhaOS web folder (default: the 1188-transcripts worktree)
//   RECORDER_CLI           default <repo>/target/debug/recorder-cli
//   BRUHA_NO_BYPASS_ADDR   host:port the signed-out check connects to (default 127.0.0.1:3201)
//   BRUHA_NO_BYPASS_HOST   Host header it sends (default os.bruha.test). The dev bypass signs in every
//                          `*.localhost` request, so a name outside `.localhost` is what reaches the same
//                          route signed out; point the two variables at a second server with no
//                          DEV_AUTH_BYPASS_STAFF to use that instead.
// The recorder key is never printed.
import { spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SERVER = (process.env.BRUHA_SERVER ?? "http://os.localhost:3201").replace(
  /\/$/,
  "",
);
const SERVER_URL = new URL(SERVER);
const LOOPBACK_ADDR = `127.0.0.1:${SERVER_URL.port}`;
const WEB_DIR =
  process.env.BRUHAOS_WEB_DIR ??
  "/Users/nayu/code/bruhaOS/.claude/worktrees/1188-transcripts/web";
const CLI =
  process.env.RECORDER_CLI ?? path.join(repo, "target/debug/recorder-cli");
const NO_BYPASS_ADDR = process.env.BRUHA_NO_BYPASS_ADDR ?? LOOPBACK_ADDR;
const NO_BYPASS_HOST = process.env.BRUHA_NO_BYPASS_HOST ?? "os.bruha.test";
const PLAYWRIGHT =
  process.env.PLAYWRIGHT_MODULE ??
  path.join(
    os.homedir(),
    ".claude/skills/ui-visual-review/scripts/node_modules/playwright/index.mjs",
  );
const EVENTS_FIXTURE = path.join(
  repo,
  "extension/fixtures/sample-events.jsonl",
);
/** The fixture's `at` values are epoch milliseconds; `--events` wants milliseconds from the start. */
const EVENT_TIME_SCALE = 100;
const STEPS = 10;
/** Titles carry the run, so rows an earlier run left behind never stand in for this run's rows. */
const RUN = new Date().toISOString().slice(11, 19).replaceAll(":", "");
const SYNC_TITLE = `E2E sync ${RUN}`;
const MANUAL_TITLE = `E2E manual ${RUN}`;
const READY_LINE = /^ready [0-9a-f-]{36}$/;

let step = 0;
const say = (text) => console.log(`[${++step}/${STEPS}] ${text}`);
const check = (condition, text) => {
  if (!condition) throw new Error(text);
};

function guardLocal() {
  const envFile = path.join(WEB_DIR, ".env.local");
  check(fs.existsSync(envFile), `${envFile} does not exist`);
  const values = {};
  for (const line of fs.readFileSync(envFile, "utf8").split("\n")) {
    const at = line.indexOf("=");
    if (at > 0 && !line.startsWith("#"))
      values[line.slice(0, at).trim()] = line.slice(at + 1).trim();
  }
  const db = new URL(values.DATABASE_URL ?? "");
  check(
    db.hostname === "127.0.0.1" &&
      db.port === "55322" &&
      db.pathname === "/bruha_e2e",
    `DATABASE_URL is not the local stack (${db.hostname}:${db.port}${db.pathname}); refusing`,
  );
  const api = new URL(values.NEXT_PUBLIC_SUPABASE_URL ?? "");
  check(
    api.hostname === "127.0.0.1" && api.port === "55321",
    `NEXT_PUBLIC_SUPABASE_URL is not the local stack (${api.host}); refusing`,
  );
  check(
    SERVER_URL.hostname === "os.localhost" ||
      SERVER_URL.hostname === "127.0.0.1",
    `${SERVER_URL.hostname} is not a local server; refusing`,
  );
  console.log(
    `target: db ${db.hostname}:${db.port}${db.pathname}, auth ${api.host}, server ${SERVER_URL.host}`,
  );
}

/** A request with a chosen Host header and no redirects (undici's fetch would drop the header). */
function rawRequest(addr, host, method, pathname, { headers = {}, json } = {}) {
  const [hostname, port] = addr.split(":");
  const payload = json === undefined ? undefined : JSON.stringify(json);
  const sent = { Host: host, ...headers };
  if (payload !== undefined) {
    sent["Content-Type"] = "application/json";
    sent["Content-Length"] = Buffer.byteLength(payload);
  }
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        host: hostname,
        port: Number(port),
        path: pathname,
        method,
        headers: sent,
      },
      (res) => {
        let body = "";
        res.setEncoding("utf8");
        res.on("data", (chunk) => {
          body += chunk;
        });
        res.on("end", () =>
          resolve({
            status: res.statusCode,
            location: res.headers.location,
            body,
          }),
        );
      },
    );
    req.on("error", reject);
    if (payload !== undefined) req.write(payload);
    req.end();
  });
}

const rawFetch = (addr, host, pathname) =>
  rawRequest(addr, host, "GET", pathname);
const rawGet = async (addr, host, pathname) =>
  (await rawFetch(addr, host, pathname)).status;

/** A recorder-key call to the local server (the key goes in the header and is never printed). */
const keyed = (key, method, pathname, json) =>
  rawRequest(LOOPBACK_ADDR, SERVER_URL.host, method, pathname, {
    headers: { Authorization: `Bearer ${key}` },
    json,
  });

/** A small valid VTT whose text names the version, so a download shows which one it is. */
const transcriptVtt = (label) =>
  `WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nAna: ${label} unang linya.\n\n00:00:02.000 --> 00:00:04.000\nBen: ${label} ikalawang linya.\n`;

/**
 * The append → PUT → confirm exchange for one transcript, as the recorder runs it. Returns the file id.
 * Never calls the recording's `complete`: a complete after an append would answer "incomplete".
 */
async function appendTranscript(key, recordingId, text) {
  const bytes = Buffer.from(text, "utf8");
  const appended = await keyed(
    key,
    "POST",
    `/api/recordings/${recordingId}/files`,
    {
      kind: "transcript",
      filename: "e2e - transcript.vtt",
      sizeBytes: bytes.length,
      contentType: "text/vtt",
    },
  );
  check(
    appended.status === 201 || appended.status === 200,
    `append answered ${appended.status}: ${appended.body}`,
  );
  const [target] = JSON.parse(appended.body).uploads;
  check(
    target?.kind === "transcript" && target.signedUrl && target.fileId,
    "append returned no transcript upload target",
  );
  const put = await fetch(target.signedUrl, {
    method: "PUT",
    headers: { "Content-Type": "text/vtt" },
    body: bytes,
  });
  check(put.ok, `the transcript PUT answered ${put.status}`);
  const confirmed = await keyed(
    key,
    "POST",
    `/api/recordings/${recordingId}/files/${target.fileId}/confirm`,
  );
  check(
    confirmed.status === 200,
    `confirm answered ${confirmed.status}: ${confirmed.body}`,
  );
  return { fileId: target.fileId, part: target.part, bytes };
}

function runCli(args, { expectOk = true, secret } = {}) {
  const result = spawnSync(CLI, args, { encoding: "utf8" });
  const text = `${result.stdout}${result.stderr}`;
  check(
    !secret || !text.includes(secret),
    "the recorder key appeared in the CLI output",
  );
  if (expectOk)
    check(
      result.status === 0,
      `recorder-cli ${args[0]} exited ${result.status}:\n${text}`,
    );
  return {
    status: result.status,
    text,
    lines: result.stdout.trim().split("\n"),
  };
}

/** The fixture's epoch `at` values become offsets that land inside a short synthetic run. */
function rebasedEvents(into) {
  const lines = fs
    .readFileSync(EVENTS_FIXTURE, "utf8")
    .split("\n")
    .filter((l) => l.trim());
  const parsed = lines.map((l) => JSON.parse(l));
  const base = parsed[0].at;
  const out = parsed.map((m) => ({
    ...m,
    at: Math.round((m.at - base) / EVENT_TIME_SCALE),
  }));
  fs.writeFileSync(into, `${out.map((m) => JSON.stringify(m)).join("\n")}\n`);
  return into;
}

function record(outDir, args) {
  const run = runCli(["record", ...args, "--out", outDir]);
  const saved = run.lines.find((l) => l.startsWith("saved "));
  check(saved, `record printed no "saved <dir>" line:\n${run.text}`);
  return saved.slice("saved ".length);
}

function uploadFolder(dir, key, { expectOk = true } = {}) {
  const run = runCli(["upload", dir, "--server", SERVER, "--key", key], {
    expectOk,
    secret: key,
  });
  return { ...run, last: run.lines[run.lines.length - 1] };
}

const names = (dir) => fs.readdirSync(dir).sort();
const show = (run) => console.log(run.lines.map((l) => `     ${l}`).join("\n"));
const sizeOf = (dir, suffix) => {
  const file = names(dir).find((n) => n.endsWith(suffix));
  check(file, `no file ending ${suffix} in ${dir}`);
  return fs.statSync(path.join(dir, file)).size;
};

/** The mixed audio is one Ogg stream: the OggS magic, and (when ffprobe is on the host) Opus, mono, 48 kHz. */
function checkMixedOgg(file) {
  const head = Buffer.alloc(4);
  const fd = fs.openSync(file, "r");
  try {
    fs.readSync(fd, head, 0, 4, 0);
  } finally {
    fs.closeSync(fd);
  }
  check(head.toString("latin1") === "OggS", `${file} does not start with OggS`);
  const probe = spawnSync(
    "ffprobe",
    [
      "-v",
      "error",
      "-show_entries",
      "stream=codec_name,channels,sample_rate",
      "-of",
      "json",
      file,
    ],
    { encoding: "utf8" },
  );
  if (probe.error?.code === "ENOENT") {
    console.log(
      "     ffprobe is not on this host: checked the OggS magic only",
    );
    return;
  }
  check(probe.status === 0, `ffprobe failed on ${file}:\n${probe.stderr}`);
  const streams = JSON.parse(probe.stdout).streams ?? [];
  check(
    streams.length === 1,
    `expected one audio stream, ffprobe saw ${streams.length}`,
  );
  const [s] = streams;
  check(
    s.codec_name === "opus" &&
      Number(s.channels) === 1 &&
      Number(s.sample_rate) === 48000,
    `expected Opus mono 48000, ffprobe saw ${s.codec_name} ${s.channels}ch ${s.sample_rate}Hz`,
  );
  console.log("     ffprobe: opus, mono, 48000 Hz");
}

async function main() {
  guardLocal();
  check(
    fs.existsSync(CLI),
    `${CLI} is missing: run cargo build -p recorder-cli`,
  );
  let work;
  let browser;
  try {
    fs.mkdirSync(path.join(repo, "tmp"), { recursive: true });
    work = fs.mkdtempSync(path.join(repo, "tmp", "e2e-"));
    const { chromium } = await import(PLAYWRIGHT);
    browser = await chromium.launch({ headless: true });
    const context = await browser.newContext({ baseURL: SERVER });
    const page = await context.newPage();

    // The list seed (local only, guarded inside): staff1's recording that staff2 must not delete.
    const seed = spawnSync("node", ["playwright/recordingsSeed.mjs"], {
      cwd: WEB_DIR,
      encoding: "utf8",
    });
    check(seed.status === 0, `the list seed failed:\n${seed.stderr}`);

    say("As staff2, open /recordings and create a recorder key");
    await page.goto("/recordings");
    await page.getByTestId("recordings-connect").click();
    const keyName = `E2E flow ${new Date().toISOString().slice(11, 19)}`;
    await page.getByTestId("recorder-key-name").fill(keyName);
    await page.getByTestId("recorder-key-create").click();
    const secretBox = page.getByTestId("recorder-key-secret");
    await secretBox.waitFor();
    const key = (await secretBox.textContent())?.trim() ?? "";
    check(key.length > 20, "the recorder key looks empty");
    console.log(`     key created (${key.length} characters, not printed)`);

    say("Record 6 s with a pause and the sample events, then upload");
    const syncDir = record(work, [
      "--synthetic",
      "6",
      "--pause-at",
      "2",
      "--resume-at",
      "3",
      "--events",
      rebasedEvents(path.join(work, "events.jsonl")),
      "--title",
      SYNC_TITLE,
    ]);
    const syncFiles = names(syncDir);
    for (const suffix of [
      " - mic.ogg",
      " - meeting.ogg",
      " - speakers.vtt",
      " - speakers.jsonl",
      " - recording.json",
    ]) {
      check(
        syncFiles.some((n) => n.endsWith(suffix)),
        `the sync recording has no ${suffix}: ${syncFiles}`,
      );
    }
    const synced = uploadFolder(syncDir, key);
    show(synced);
    check(
      READY_LINE.test(synced.last),
      `expected "ready <id>", got "${synced.last}"`,
    );
    // The upload mixes the two tracks first; the tracks stay on disk, the mixed file and its marker join them.
    const syncedFiles = names(syncDir);
    for (const suffix of [
      " - mic.ogg",
      " - meeting.ogg",
      " - recording.ogg",
      " - recording.mixed-complete",
    ]) {
      check(
        syncedFiles.some((n) => n.endsWith(suffix)),
        `after upload the folder has no ${suffix}: ${syncedFiles}`,
      );
    }
    check(
      synced.text.includes("mixing the two tracks into one file"),
      `the upload did not say it mixed:\n${synced.text}`,
    );
    check(
      !synced.text.includes("mix failed"),
      `the mix fell back to two tracks:\n${synced.text}`,
    );

    say("Record 3 s with no events, check it has no speaker files, upload");
    const manualDir = record(work, [
      "--synthetic",
      "3",
      "--title",
      MANUAL_TITLE,
    ]);
    check(
      !names(manualDir).some((n) => n.includes("speakers")),
      `the manual recording has speaker files: ${names(manualDir)}`,
    );
    const manual = uploadFolder(manualDir, key);
    show(manual);
    check(
      READY_LINE.test(manual.last),
      `expected "ready <id>", got "${manual.last}"`,
    );

    say(
      "Reload /recordings: one Download per row, no Mic or Meeting; the mixed file is the local mix",
    );
    await page.goto("/recordings");
    const row = (title) =>
      page.getByTestId("recording-row").filter({ hasText: title }).first();
    const syncRow = row(SYNC_TITLE);
    await syncRow.waitFor();
    const manualRow = row(MANUAL_TITLE);
    await manualRow.waitFor();
    // The set is mixed + speakers + manifest. A recording the page lists with a mixed file shows one
    // Download; a stray mic or meeting row would appear as its own pill or under More.
    for (const [title, r] of [
      [SYNC_TITLE, syncRow],
      [MANUAL_TITLE, manualRow],
    ]) {
      check(
        (await r.getByTestId("download-mixed").count()) === 1,
        `${title} has no single Download`,
      );
      check(
        (await r.getByTestId("download-mic").count()) === 0,
        `${title} has a Mic pill`,
      );
      check(
        (await r.getByTestId("download-meeting").count()) === 0,
        `${title} has a Meeting pill`,
      );
      await r.getByTestId("recording-more").click();
      const links = await page
        .getByRole("link", { name: new RegExp(`^Download ${title}: `) })
        .allTextContents();
      // The row's own Download chip carries the same name prefix; the More items never start with "Download".
      const items = links
        .map((t) => t.trim())
        .filter((t) => !t.startsWith("Download"));
      const moreText = items.join(" | ");
      check(items.length > 0, `${title}: the More menu listed no files`);
      check(
        !items.some((t) => /^(Mic|Meeting)/.test(t)),
        `${title} lists a mic or meeting file under More: ${moreText}`,
      );
      check(
        moreText.includes("recording.json"),
        `${title} has no recording.json under More: ${moreText}`,
      );
      const hasNames =
        moreText.includes("Names (VTT)") && moreText.includes("Names (JSONL)");
      check(
        title === SYNC_TITLE ? hasNames : !moreText.includes("Names"),
        `${title} has the wrong names files under More: ${moreText}`,
      );
      console.log(`     ${title}: Download + More [${moreText}]`);
      await page.keyboard.press("Escape");
    }
    check(
      (await manualRow.textContent())?.includes("no speaker names"),
      `${MANUAL_TITLE} lacks 'no speaker names'`,
    );
    const mixedHref = await syncRow
      .getByTestId("download-mixed")
      .getAttribute("href");
    check(
      mixedHref?.startsWith("/recording-files/"),
      `unexpected Download link ${mixedHref}`,
    );
    // The browser follows the 303 to Storage; Node's own DNS cannot resolve *.localhost, so a click is the way.
    const [download] = await Promise.all([
      page.waitForEvent("download"),
      syncRow.getByTestId("download-mixed").click(),
    ]);
    const saved = path.join(work, "downloaded-mixed.ogg");
    await download.saveAs(saved);
    check(
      download.suggestedFilename().endsWith(".ogg"),
      `Download is named ${download.suggestedFilename()}`,
    );
    const bytes = fs.statSync(saved).size;
    const local = sizeOf(syncDir, " - recording.ogg");
    check(
      bytes === local,
      `Download gave ${bytes} bytes, the local mixed file is ${local}`,
    );
    console.log(
      `     Download: ${bytes} bytes downloaded = ${local} bytes on disk`,
    );
    checkMixedOgg(saved);

    say(
      "Append a transcript: it shows under More, a second version replaces it, Download returns it",
    );
    const syncId = await syncRow.getAttribute("data-recording-id");
    check(syncId, "the sync row has no recording id");
    const transcriptLink = page.getByRole("link", {
      name: new RegExp(`^Download ${SYNC_TITLE}: Transcript`),
    });
    // Opens More on the reloaded page and downloads the one Transcript item it must list.
    const transcriptNow = async (expectedText, label) => {
      await page.goto("/recordings");
      await syncRow.waitFor();
      await syncRow.getByTestId("recording-more").click();
      check(
        (await transcriptLink.count()) === 1,
        `${label}: More does not list exactly one Transcript`,
      );
      const [file] = await Promise.all([
        page.waitForEvent("download"),
        transcriptLink.click(),
      ]);
      check(
        file.suggestedFilename().endsWith(".vtt"),
        `${label}: the Transcript is named ${file.suggestedFilename()}`,
      );
      const got = path.join(work, `downloaded-${label}.vtt`);
      await file.saveAs(got);
      check(
        fs.readFileSync(got, "utf8") === expectedText,
        `${label}: the downloaded Transcript is not what was appended`,
      );
      await page.keyboard.press("Escape");
    };
    const firstText = transcriptVtt("v1");
    const first = await appendTranscript(key, syncId, firstText);
    check(
      first.part === 1,
      `the first transcript took part ${first.part}, not 1`,
    );
    await transcriptNow(firstText, "v1");
    console.log(
      `     v1: part ${first.part}, ${first.bytes.length} bytes shown under More and downloaded`,
    );
    const secondText = transcriptVtt("v2");
    const second = await appendTranscript(key, syncId, secondText);
    check(
      second.part === 2,
      `the second transcript took part ${second.part}, not 2`,
    );
    await transcriptNow(secondText, "v2");
    console.log(
      `     v2: part ${second.part}; More still lists one Transcript, the newest`,
    );

    say(
      "Signed out, the same file URL answers 401; signed in as staff2 it redirects (303)",
    );
    // `os.bruha.test` is a second os host outside `.localhost` (web/src/shared/hosts.ts:25), so the app
    // routes it like os.localhost but the dev bypass does not sign it in. Two checks keep a host-level
    // rejection from passing as auth: the page redirects to sign-in (the host reached the os app), and
    // the download's 401 carries the route's own message (route.ts: "Sign in to download recordings.").
    const page401 = await rawFetch(
      NO_BYPASS_ADDR,
      NO_BYPASS_HOST,
      "/recordings",
    );
    check(
      page401.status >= 300 &&
        page401.status < 400 &&
        /login/i.test(page401.location ?? ""),
      `signed out, /recordings answered ${page401.status} ${page401.location}; expected a redirect to sign-in`,
    );
    const denied = await rawFetch(NO_BYPASS_ADDR, NO_BYPASS_HOST, mixedHref);
    const signedOut = denied.status;
    check(
      signedOut === 401,
      `signed out, Download answered ${signedOut}, not 401`,
    );
    check(
      denied.body === "Sign in to download recordings.",
      `the 401 is not the download route's own answer: "${denied.body.slice(0, 80)}"`,
    );
    const signedIn = await rawGet(LOOPBACK_ADDR, SERVER_URL.host, mixedHref);
    check(
      signedIn === 303,
      `signed in, Download answered ${signedIn}, not 303`,
    );
    console.log(
      `     signed out ${signedOut} (Host ${NO_BYPASS_HOST}), signed in ${signedIn}`,
    );

    say("Another staff member's recording shows no Delete to staff2");
    // Rows with no menu are other people's; the seed's staff1 recording (still uploading) is one of them.
    const notMine = page
      .locator('[data-testid="recording-row"][data-state="uploading"]')
      .filter({ hasNot: page.getByTestId("recording-menu") });
    await notMine.first().waitFor();
    check(
      (await page
        .locator('[data-testid="recording-menu"][data-owner="other"]')
        .count()) === 0,
      "staff2 sees a menu on someone else's recording",
    );
    check(
      (await syncRow.getByTestId("recording-menu").count()) === 1,
      "staff2 has no menu on their own recording",
    );

    say(
      "Append refusals: signed out 401, other owner 404, wrong kind and 5 MB cap 400",
    );
    const validBody = {
      kind: "transcript",
      filename: "x.vtt",
      sizeBytes: 64,
      contentType: "text/vtt",
    };
    const appendPath = (id) => `/api/recordings/${id}/files`;
    const unkeyed = await rawRequest(
      LOOPBACK_ADDR,
      SERVER_URL.host,
      "POST",
      appendPath(syncId),
      { json: validBody },
    );
    check(
      unkeyed.status === 401,
      `append with no key answered ${unkeyed.status}, not 401`,
    );
    const wrongKey = await keyed(
      "brk_not-a-real-key",
      "POST",
      appendPath(syncId),
      validBody,
    );
    check(
      wrongKey.status === 401,
      `append with a wrong key answered ${wrongKey.status}, not 401`,
    );
    const otherId = await notMine.first().getAttribute("data-recording-id");
    check(
      otherId && otherId !== syncId,
      "found no other owner's recording to append to",
    );
    const other = await keyed(key, "POST", appendPath(otherId), validBody);
    check(
      other.status === 404,
      `append to another owner's recording answered ${other.status}, not 404`,
    );
    const missing = await keyed(
      key,
      "POST",
      appendPath(randomUUID()),
      validBody,
    );
    check(
      missing.status === 404,
      `append to a missing recording answered ${missing.status}, not 404`,
    );
    check(
      other.body === missing.body,
      "another owner's recording answers differently from a missing one",
    );
    const wrongKind = await keyed(key, "POST", appendPath(syncId), {
      ...validBody,
      kind: "mic",
    });
    check(
      wrongKind.status === 400 && JSON.parse(wrongKind.body).field === "kind",
      `wrong kind answered ${wrongKind.status} ${wrongKind.body}`,
    );
    const tooBig = await keyed(key, "POST", appendPath(syncId), {
      ...validBody,
      sizeBytes: 5 * 1024 * 1024 + 1,
    });
    check(
      tooBig.status === 400 && JSON.parse(tooBig.body).field === "sizeBytes",
      `a 5 MB + 1 transcript answered ${tooBig.status} ${tooBig.body}`,
    );
    console.log(
      `     no key ${unkeyed.status}, wrong key ${wrongKey.status}, other owner ${other.status}, missing ${missing.status}, wrong kind ${wrongKind.status}, over cap ${tooBig.status}`,
    );

    say("Delete the manual recording: the row leaves and its file answers 404");
    const manualId = await manualRow.getAttribute("data-recording-id");
    const manualMixed = await manualRow
      .getByTestId("download-mixed")
      .getAttribute("href");
    await manualRow.getByTestId("recording-menu").click();
    await page.getByTestId("recording-delete").click();
    await page.getByTestId("delete-confirm").click();
    await page
      .locator(`[data-testid="recording-row"][data-recording-id="${manualId}"]`)
      .waitFor({ state: "detached" });
    const gone = await rawGet(LOOPBACK_ADDR, SERVER_URL.host, manualMixed);
    check(
      gone === 404,
      `the deleted recording's Download answered ${gone}, not 404`,
    );

    say("Revoke the key: the next upload says to replace it");
    await page.getByTestId("recordings-connect").click();
    const keyItem = page
      .getByTestId("recorder-key-item")
      .filter({ hasText: keyName });
    await keyItem.waitFor();
    await keyItem.getByTestId("recorder-key-revoke").click();
    await keyItem.waitFor({ state: "detached" });
    const lateDir = record(work, [
      "--synthetic",
      "2",
      "--title",
      "E2E revoked",
    ]);
    const refused = uploadFolder(lateDir, key, { expectOk: false });
    show(refused);
    check(
      refused.status === 1,
      `the revoked-key upload exited ${refused.status}, not 1`,
    );
    check(
      refused.last === "failed Key not accepted — replace it in Settings",
      `expected the key-not-accepted line, got "${refused.last}"`,
    );

    console.log("E2E PASS");
  } finally {
    await browser?.close();
    if (work) fs.rmSync(work, { recursive: true, force: true });
  }
}

main().catch((error) => {
  console.error(error instanceof Error ? error.message : error);
  process.exit(1);
});
