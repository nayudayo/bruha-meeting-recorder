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
//   BRUHAOS_WEB_DIR        the bruhaOS web folder (default: the 1175 worktree)
//   RECORDER_CLI           default <repo>/target/debug/recorder-cli
//   BRUHA_NO_BYPASS_ADDR   host:port the signed-out check connects to (default 127.0.0.1:3201)
//   BRUHA_NO_BYPASS_HOST   Host header it sends (default os.bruha.test). The dev bypass signs in every
//                          `*.localhost` request, so a name outside `.localhost` is what reaches the same
//                          route signed out; point the two variables at a second server with no
//                          DEV_AUTH_BYPASS_STAFF to use that instead.
// The recorder key is never printed.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SERVER = (process.env.BRUHA_SERVER ?? "http://os.localhost:3201").replace(/\/$/, "");
const SERVER_URL = new URL(SERVER);
const LOOPBACK_ADDR = `127.0.0.1:${SERVER_URL.port}`;
const WEB_DIR =
  process.env.BRUHAOS_WEB_DIR ?? "/Users/nayu/code/bruhaOS/.claude/worktrees/1175-recordings/web";
const CLI = process.env.RECORDER_CLI ?? path.join(repo, "target/debug/recorder-cli");
const NO_BYPASS_ADDR = process.env.BRUHA_NO_BYPASS_ADDR ?? LOOPBACK_ADDR;
const NO_BYPASS_HOST = process.env.BRUHA_NO_BYPASS_HOST ?? "os.bruha.test";
const PLAYWRIGHT =
  process.env.PLAYWRIGHT_MODULE ??
  path.join(os.homedir(), ".claude/skills/ui-visual-review/scripts/node_modules/playwright/index.mjs");
const EVENTS_FIXTURE = path.join(repo, "extension/fixtures/sample-events.jsonl");
/** The fixture's `at` values are epoch milliseconds; `--events` wants milliseconds from the start. */
const EVENT_TIME_SCALE = 100;
const STEPS = 8;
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
    if (at > 0 && !line.startsWith("#")) values[line.slice(0, at).trim()] = line.slice(at + 1).trim();
  }
  const db = new URL(values.DATABASE_URL ?? "");
  check(
    db.hostname === "127.0.0.1" && db.port === "55322" && db.pathname === "/bruha_e2e",
    `DATABASE_URL is not the local stack (${db.hostname}:${db.port}${db.pathname}); refusing`,
  );
  const api = new URL(values.NEXT_PUBLIC_SUPABASE_URL ?? "");
  check(
    api.hostname === "127.0.0.1" && api.port === "55321",
    `NEXT_PUBLIC_SUPABASE_URL is not the local stack (${api.host}); refusing`,
  );
  check(
    SERVER_URL.hostname === "os.localhost" || SERVER_URL.hostname === "127.0.0.1",
    `${SERVER_URL.hostname} is not a local server; refusing`,
  );
  console.log(
    `target: db ${db.hostname}:${db.port}${db.pathname}, auth ${api.host}, server ${SERVER_URL.host}`,
  );
}

/** A request with a chosen Host header and no redirects (undici's fetch would drop the header). */
function rawFetch(addr, host, pathname) {
  const [hostname, port] = addr.split(":");
  return new Promise((resolve, reject) => {
    const req = http.request(
      { host: hostname, port: Number(port), path: pathname, method: "GET", headers: { Host: host } },
      (res) => {
        let body = "";
        res.setEncoding("utf8");
        res.on("data", (chunk) => {
          body += chunk;
        });
        res.on("end", () => resolve({ status: res.statusCode, location: res.headers.location, body }));
      },
    );
    req.on("error", reject);
    req.end();
  });
}

const rawGet = async (addr, host, pathname) => (await rawFetch(addr, host, pathname)).status;

function runCli(args, { expectOk = true, secret } = {}) {
  const result = spawnSync(CLI, args, { encoding: "utf8" });
  const text = `${result.stdout}${result.stderr}`;
  check(!secret || !text.includes(secret), "the recorder key appeared in the CLI output");
  if (expectOk) check(result.status === 0, `recorder-cli ${args[0]} exited ${result.status}:\n${text}`);
  return { status: result.status, text, lines: result.stdout.trim().split("\n") };
}

/** The fixture's epoch `at` values become offsets that land inside a short synthetic run. */
function rebasedEvents(into) {
  const lines = fs.readFileSync(EVENTS_FIXTURE, "utf8").split("\n").filter((l) => l.trim());
  const parsed = lines.map((l) => JSON.parse(l));
  const base = parsed[0].at;
  const out = parsed.map((m) => ({ ...m, at: Math.round((m.at - base) / EVENT_TIME_SCALE) }));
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
  const run = runCli(["upload", dir, "--server", SERVER, "--key", key], { expectOk, secret: key });
  return { ...run, last: run.lines[run.lines.length - 1] };
}

const names = (dir) => fs.readdirSync(dir).sort();
const show = (run) => console.log(run.lines.map((l) => `     ${l}`).join("\n"));
const sizeOf = (dir, suffix) => {
  const file = names(dir).find((n) => n.endsWith(suffix));
  check(file, `no file ending ${suffix} in ${dir}`);
  return fs.statSync(path.join(dir, file)).size;
};

async function main() {
  guardLocal();
  check(fs.existsSync(CLI), `${CLI} is missing: run cargo build -p recorder-cli`);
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
    const seed = spawnSync("node", ["playwright/recordingsSeed.mjs"], { cwd: WEB_DIR, encoding: "utf8" });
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
      "--synthetic", "6", "--pause-at", "2", "--resume-at", "3",
      "--events", rebasedEvents(path.join(work, "events.jsonl")),
      "--title", "E2E sync",
    ]);
    const syncFiles = names(syncDir);
    for (const suffix of [" - mic.ogg", " - meeting.ogg", " - speakers.vtt", " - speakers.jsonl", " - recording.json"]) {
      check(syncFiles.some((n) => n.endsWith(suffix)), `the sync recording has no ${suffix}: ${syncFiles}`);
    }
    const synced = uploadFolder(syncDir, key);
    show(synced);
    check(READY_LINE.test(synced.last), `expected "ready <id>", got "${synced.last}"`);

    say("Record 3 s with no events, check it has no speaker files, upload");
    const manualDir = record(work, ["--synthetic", "3", "--title", "E2E manual"]);
    check(
      !names(manualDir).some((n) => n.includes("speakers")),
      `the manual recording has speaker files: ${names(manualDir)}`,
    );
    const manual = uploadFolder(manualDir, key);
    show(manual);
    check(READY_LINE.test(manual.last), `expected "ready <id>", got "${manual.last}"`);

    say("Reload /recordings: both rows with their downloads; Mic downloads the same bytes");
    await page.goto("/recordings");
    const row = (title) => page.getByTestId("recording-row").filter({ hasText: title }).first();
    const syncRow = row("E2E sync");
    await syncRow.waitFor();
    for (const id of ["download-mic", "download-meeting", "download-vtt"]) {
      check((await syncRow.getByTestId(id).count()) === 1, `E2E sync has no ${id}`);
    }
    const manualRow = row("E2E manual");
    await manualRow.waitFor();
    check((await manualRow.getByTestId("download-mic").count()) === 1, "E2E manual has no Mic");
    check((await manualRow.getByTestId("download-meeting").count()) === 1, "E2E manual has no Meeting");
    check((await manualRow.getByTestId("download-vtt").count()) === 0, "E2E manual has a Names button");
    check((await manualRow.textContent())?.includes("no speaker names"), "E2E manual lacks 'no speaker names'");
    const micHref = await syncRow.getByTestId("download-mic").getAttribute("href");
    check(micHref?.startsWith("/recording-files/"), `unexpected Mic link ${micHref}`);
    // The browser follows the 303 to Storage; Node's own DNS cannot resolve *.localhost, so a click is the way.
    const [download] = await Promise.all([
      page.waitForEvent("download"),
      syncRow.getByTestId("download-mic").click(),
    ]);
    const saved = path.join(work, "downloaded-mic.ogg");
    await download.saveAs(saved);
    check(download.suggestedFilename().endsWith(".ogg"), `Mic is named ${download.suggestedFilename()}`);
    const bytes = fs.statSync(saved).size;
    const local = sizeOf(syncDir, " - mic.ogg");
    check(bytes === local, `Mic downloaded ${bytes} bytes, the local file is ${local}`);
    console.log(`     Mic: ${bytes} bytes downloaded = ${local} bytes on disk`);

    say("Signed out, the same file URL answers 401; signed in as staff2 it redirects (303)");
    // `os.bruha.test` is a second os host outside `.localhost` (web/src/shared/hosts.ts:25), so the app
    // routes it like os.localhost but the dev bypass does not sign it in. Two checks keep a host-level
    // rejection from passing as auth: the page redirects to sign-in (the host reached the os app), and
    // the download's 401 carries the route's own message (route.ts: "Sign in to download recordings.").
    const page401 = await rawFetch(NO_BYPASS_ADDR, NO_BYPASS_HOST, "/recordings");
    check(
      page401.status >= 300 && page401.status < 400 && /login/i.test(page401.location ?? ""),
      `signed out, /recordings answered ${page401.status} ${page401.location}; expected a redirect to sign-in`,
    );
    const denied = await rawFetch(NO_BYPASS_ADDR, NO_BYPASS_HOST, micHref);
    const signedOut = denied.status;
    check(signedOut === 401, `signed out, Mic answered ${signedOut}, not 401`);
    check(
      denied.body === "Sign in to download recordings.",
      `the 401 is not the download route's own answer: "${denied.body.slice(0, 80)}"`,
    );
    const signedIn = await rawGet(LOOPBACK_ADDR, SERVER_URL.host, micHref);
    check(signedIn === 303, `signed in, Mic answered ${signedIn}, not 303`);
    console.log(`     signed out ${signedOut} (Host ${NO_BYPASS_HOST}), signed in ${signedIn}`);

    say("Another staff member's recording shows no Delete to staff2");
    // Rows with no menu are other people's; the seed's staff1 recording (still uploading) is one of them.
    const notMine = page
      .locator('[data-testid="recording-row"][data-state="uploading"]')
      .filter({ hasNot: page.getByTestId("recording-menu") });
    await notMine.first().waitFor();
    check(
      (await page.locator('[data-testid="recording-menu"][data-owner="other"]').count()) === 0,
      "staff2 sees a menu on someone else's recording",
    );
    check((await syncRow.getByTestId("recording-menu").count()) === 1, "staff2 has no menu on their own recording");

    say("Delete E2E manual: the row leaves and its file answers 404");
    const manualId = await manualRow.getAttribute("data-recording-id");
    const manualMic = await manualRow.getByTestId("download-mic").getAttribute("href");
    await manualRow.getByTestId("recording-menu").click();
    await page.getByTestId("recording-delete").click();
    await page.getByTestId("delete-confirm").click();
    await page
      .locator(`[data-testid="recording-row"][data-recording-id="${manualId}"]`)
      .waitFor({ state: "detached" });
    const gone = await rawGet(LOOPBACK_ADDR, SERVER_URL.host, manualMic);
    check(gone === 404, `the deleted recording's Mic answered ${gone}, not 404`);

    say("Revoke the key: the next upload says to replace it");
    await page.getByTestId("recordings-connect").click();
    const keyItem = page.getByTestId("recorder-key-item").filter({ hasText: keyName });
    await keyItem.waitFor();
    await keyItem.getByTestId("recorder-key-revoke").click();
    await keyItem.waitFor({ state: "detached" });
    const lateDir = record(work, ["--synthetic", "2", "--title", "E2E revoked"]);
    const refused = uploadFolder(lateDir, key, { expectOk: false });
    show(refused);
    check(refused.status === 1, `the revoked-key upload exited ${refused.status}, not 1`);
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
