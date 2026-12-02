---
plan_type: full
surface_task: true
ui_task: true
design_loadout: [frontend-design-spatial-design, frontend-design-interaction-design, frontend-design-ux-writing, personal-style]
---

# Bruha Meeting Recorder Implementation Plan

> **For agentic workers:** dispatch each `## Task N` to the `sdd` agent (security-audit rows go to `sekyu`, the operator-verification row to the operator). Steps use `- [ ]` checkboxes. Every task names its repo and the branch it commits to. Tasks tagged `Depends on decision: Dn` are written against the LEAN of that decision; a different answer at the PLAN gate maps to the revision named in the decision.

**Goal:** A tray/menu-bar desktop app (macOS, Windows, Linux) plus a Chrome extension that records a Google Meet call as two separate audio tracks (your mic, the meeting audio) and a speaker-names sidecar, saves them to the Desktop, uploads them to bruhaOS, and lists them on a new staff-only Recordings page.

**Problem:** N/A — additive work, no prior problem (net-new feature). Gap filled: the team has no way to capture Meet calls with per-side audio for manual transcription, and no shared place to find the files.

**Symptom vs. Generator:** N/A — not a bug fix.
**Reproduction grounding:** N/A — not a bug fix.

**Intent / Optimizing-for:**
- Outcome: Nayu's team records Google Meet calls with separate mic and meeting-audio tracks plus a speaker-names sidecar, gets the files on their Desktop, and finds them on a staff-only Recordings page in bruhaOS to download for manual transcription.
- Optimizing-for: a working end-to-end v1 on one OS with the other two OS capture paths built and smoke-tested > polish; smallest bruhaOS change that reuses existing patterns > new infrastructure.
- Boundaries: no AI transcription/diarization; no production deploy; no Supabase project changes (buckets, plan) without Nayu's yes via the hub; hand-written SQL migrations that the hub applies; never record without the user's start or the Meet auto-start they turned on; bruhaOS change small and additive in its own branch (#1172 is building in bruhaOS now).

**Bedrock constraint & framing verdict:** Bedrock: someone must later transcribe who said what in a Meet call, and today the audio is either not kept or is one mixed track with no names. Verdict: **Direct** — separate mic/meeting tracks plus a names log from Meet captions is the raw material manual transcription needs. The settled decision to build it is not reopened (adversarial-candor settled-decision carve-out). Two shape flags are carried as decisions: D10 (whole-system capture also records other apps) and D13 (whether the sidecar keeps caption text or names only).

**Architecture:** Two repos. (1) `bruha-meeting-recorder` (greenfield): a Tauri v2 app whose Rust side holds a pure `recorder-core` crate (naming, clock, state machine, Opus/Ogg writer, sidecar writers, upload worker) plus a `capture` crate with one system-audio backend per OS behind one trait and a wall-clock aligner; a small Native Messaging host binary forwards Chrome-extension events to the running app over a local socket; an MV3 Chrome extension reads Meet's DOM for call start/end, title and caption speaker names. (2) `bruhaOS/web` (brownfield-additive): a migration adding `recorder_keys`, `recordings`, `recording_files`; bearer-key route handlers (external os-origin paths `/api/recordings…`, files under `os/api/recordings`) that mint signed Storage upload URLs (bytes go desktop → Storage, never through the app, as `storage.ts:41-45` documents); a `/recordings` page built on the Drive page's list pattern, with downloads at `/recording-files/{id}/{fileId}` (file `os/recording-files/[id]/[fileId]/route.ts`, team-files style). Neither repo has `docs/diary/architecture.md` (checked 2026-12-01), so no documented boundary is crossed; the bruhaOS change follows the layout the Drive feature uses (`shared/db`, `shared/domain`, `shared/storage`, `os/(app)/<route>`, `os/api/<name>/route.ts`, `os/team-files/[id]/route.ts`).

**Tech Stack:**
- Desktop (greenfield, Rust + TS): Tauri 2.13.0, `cpal` 0.18.2 (mic everywhere; Windows loopback), `cidre` 0.30.1 (macOS Core Audio process tap), `libpulse-binding` 2.30.1 (Linux monitor source), `opus` 0.4.0 (libopus binding), `ogg` 0.9.2, `rubato` 5.1.0 (resample to 48 kHz), `interprocess` 2.4.11 (host↔app local socket), `dirs` 7.0.0 (Desktop dir), `reqwest` 0.13.5 (HTTP client for uploads; `default-features = false`, features `blocking`, `rustls`, `json`; MIT OR Apache-2.0, released 2026-09-08 per crates.io), Tauri plugins single-instance 2.5.5 / notification 2.8.1. No launch-at-login (`tauri-plugin-autostart` removed — unused, YAGNI). Settings window: vanilla TS + Vite, pnpm.
- Extension: TypeScript MV3, Vite build, vitest + jsdom for parsers, Biome, pnpm.
- stack-defaults conformance: follows stack-defaults where a layer exists (pnpm + TypeScript, Vitest, Biome). Deviations: `UI framework → vanilla TS instead of Next.js App Router because a 2-screen Tauri webview (settings, consent) needs no router, RSC or server`; `client state → none instead of Zustand/TanStack Query because the webview has 2 forms and no server data`; `boundary validation → serde deny_unknown_fields instead of Zod because the extension→app boundary terminates in Rust`.
- bruhaOS: brownfield — matches installed stack (Next.js 16.3.8, React 19, Prisma types + hand-written SQL, zod, vitest, Biome, pnpm).

**Prior Art:**
- fastrepl/anarlog (Hyprnote audio crates) — MIT, active (GitHub API pushed 2026-12-01) — ideas only for per-OS capture wiring; no code copied in v1. If Task 12 ports a function, keep the MIT notice and record repo + commit.
- vivek-nexus/transcriptonic — MIT, pushed 2026-11-08 — ideas: call-start detection via the `call_end` icon, captions region selector. If Task 15 ports selector code, keep the MIT notice + commit SHA beside it.
- insidegui/AudioCap — BSD-2-Clause — ideas only for Core Audio tap setup order.
- Meetily (Zackriya-Solutions/meeting-minutes) — GitHub API answered "Moved Permanently" (2026-12-01); not re-checked; not used.
- Screenpipe — commercial licence — ruled out. OBS — GPL — ideas only.
- Adopt Checks (crates.io API, 2026-12-01): every crate above has a permissive licence (MIT / Apache-2.0 / BSD-3 / 0BSD) and a release within 2 years (oldest: `ogg` 2025-01-12, `libpulse-binding` 2025-04-19). ⚠️ UNVERIFIED ADOPT CHECK — security advisories for each pinned crate: Task 1 runs `cargo audit` and records the result; a critical/high advisory → BLOCKED. Carrying cost: no dependency bot (new repo, no remote); Task 19 adds `cargo audit` + `pnpm audit` to the README release checklist.
- `internal-systems: n/a — page added to the existing bruhaOS os, whose Drive page already fixes the list pattern`.

**CMS:** N/A — existing system — plan adds no public site or staff surface beyond one page inside the existing bruhaOS os staff app.
**SEO:** N/A — no public site.
**Tracking:** N/A — no public site.

**Out of Scope:** transcription, diarization, playback, trimming or editing; video; Meet chat auto-posting; Zoom/Teams; browsers other than Chrome; signed/notarised installers (D5 lean); auto-update; launch-at-login; production deploy of bruhaOS; creating the production Storage bucket (queued as an operator actionable); editing #1172's files; sharing recordings outside staff; search/filter on the Recordings page.

**Outcome Reality:**
1. Existing vs going-forward: going-forward only. Only meetings recorded with the app after install exist.
2. Takes effect when: (desktop) the user installs the app, loads the extension, opens the app once (it installs the host manifest), finishes the consent screen, sets the bruhaOS address, pastes a recorder key, and turns Meet auto-start on; (bruhaOS) the hub applies the migration, the operator creates the `meeting-recordings` bucket (Nayu's yes), and the branch merges + deploys — none of which this plan does in production.
3. Verified how: PC3 (WSL2, headless) runs every unit test, the bruhaOS vitest + test-pg suites, and an automated local end-to-end plus a real-stack contract pass (recorder CLI / worker → local bruhaOS stack → Recordings page via Playwright). Live Meet auto-start, real mic/system capture and the caption-names sidecar are **UNVERIFIED-LIVE on PC3**; the operator verifies them on the D7 machine in Task 20, uploading to the bruhaOS target chosen in D12 (lean: PC3's local stack reached over an SSH tunnel). If no target is reachable, Task 20 step 4 cannot pass and is reported as not met. The two non-D7 OSes end as "capture path built, compiled in CI or on that OS, smoke-tested or marked UNVERIFIED" per DONE WHEN.

**Flags (default ON unless a locked decision says otherwise):**
- bruhaOS `RECORDINGS_UPLOADS` env — default ON (unset = on; `0` = upload routes answer 503). Kill switch.
- App `uploadEnabled` setting — default ON. Uploads start once a bruhaOS address and a recorder key are both set.
- App `server_url` setting — **default unset (empty), never a production URL** (production has no recordings tables or bucket yet; Out of Scope). While unset, finished recordings wait in the queue and the tray reads "Set the bruhaOS address in Settings". Allowed values: `https://` any host; `http://` only for `localhost`, `127.0.0.1` and hosts ending in `.localhost`.
- App `meetAutoStart` setting — **default OFF on first launch, offered as a toggle on the consent screen.** Locked decision, user's words (hub dispatch.md, 2026-12-01): "Never record without the user's start or the Meet auto-start they turned on." → the user turns auto-start on. (bob confirmed this reading; surfaced at the PLAN gate.)
- App `consentAcknowledged` — first-run gate enforced in the state machine (Task 3), not a feature flag.

**Locked Decisions:**
- Platforms macOS + Windows + Linux, system audio + mic (user, 2026-12-01) — honored by: Tasks 11–12 build one backend per OS behind one trait.
- Separate tracks (mic vs meeting) + Meet speaker-names sidecar, no AI diarization (user, 2026-12-01) — honored by: paired Ogg files + `speakers.vtt`/`speakers.jsonl` from captions (Tasks 3, 15); the sidecar's text content is D13.
- Auto-start/stop with Meet AND manual Start/Pause/Resume/Stop from tray (user, 2026-12-01) — honored by: state machine (Task 3), tray menu (Task 13), extension events (Task 15), host-liveness auto-stop (Task 14).
- Output to Desktop named with date, time, meeting title, then uploaded and listed on a bruhaOS Recordings page (user, 2026-12-01) — honored by: naming (Task 2), uploader (Task 16), page (Task 9).
- Never record without the user's start or the Meet auto-start they turned on (user's words, dispatch.md: "Never record without the user's start or the Meet auto-start they turned on.") — honored by: `meetAutoStart` default OFF until the user turns it on; consent gate in the state machine; capture code runs only in the Recording state.
- Interaction model — entry point: tray/menu-bar app + Meet tab (user, 2026-12-01) — honored by: Tasks 13, 15.
- Interaction model — execution locus: the desktop app on the user's machine (user, 2026-12-01) — honored by: capture + encode run in the app process; bruhaOS only stores.
- Interaction model — trigger: Meet call start/end via extension, or manual tray action (user, 2026-12-01) — honored by: Tasks 13–15.
- Interaction model — result surface: Desktop file + bruhaOS Recordings page (user, 2026-12-01) — honored by: Tasks 2, 9, 16.
- Interaction model — new runtime surface: desktop app + extension settled by the user; **the extension→app channel is not settled** → D6 at the PLAN gate (Task 14 depends on it).
- Boundaries: no prod deploy, no Supabase project change without Nayu's yes, hub applies migrations, own bruhaOS branch (user, dispatch 2026-12-01) — honored by: Task 5 applies the migration to the local stack only; the bucket is an operator actionable; work in a new bruhaOS worktree.

**Collision check:**
- bruhaOS sibling branches (`git -C /Users/nayu/code/bruhaOS worktree list`, 2026-12-01: 12 worktrees). `git diff --name-only main...worktree-spoke-1172-client-hub` overlaps this plan on `web/DESIGN.md`, `web/prisma/schema.prisma`, `web/test-pg/schema.pg.test.ts`. Resolution: our edits there are append-only hunks; Tasks 5 and 9 rebase on `main` after #1172 merges if it merges first; the migration number is taken by `ls` at execution time (#1172 holds 0031) and the audit CHECK list is read from both branches (Task 5 step 2). We do NOT touch `web/src/shared/env.ts`, `web/src/shared/auth/staff.ts`, `web/src/app/(crm)/os/actions.ts`, `web/src/app/(crm)/os/(app)/outcomes.ts`, `web/db/local/seed.sql` or `web/supabase/config.toml` (all changed on #1172) — recordings code keeps its own ops/actions files and a Playwright seed script.
- Other bruhaOS branches (`feat/seo-keyword-targets`, `docs/kuro-qa-role`, `fix/deploy-cache-fake`, `feat/lalouette-discount`, `feat/msa-credit-clause`, `feat/pitch-schools-hotels`, `feat/rock-inn-launch-pricing`, `feat/challeya-launch-pricing`, `worktree-spoke-744-animatic`): not diffed path-by-path; `links.ts` and `OsShell.tsx` are shared nav files → our hunk adds one nav row + constants; any conflict is small and textual.
- `bruha-meeting-recorder`: one init commit, no other branches.
- Logged user decisions read: hub dispatch.md, LOCKED_DECISIONS above. No user-set value is overwritten.

**Assumptions** (sdd stops and returns if any is false):
- A1 PC3 can install a user-level Rust toolchain (rustup, no sudo) — Task 1 checks.
- A2 PC3 has, or the hub installs, Tauri's Linux build deps: `webkit2gtk-4.1`, `ayatana-appindicator3`, `libpulse` dev headers, `librsvg2`, `cmake`, a C compiler. Checked by `pkg-config --exists` in Task 1; missing → BLOCKED with the exact `apt` line (a host change the hub approves).
- A3 The local bruhaOS stack (`docker`, `supabase` CLI, `psql` on PATH: `command -v`, 2026-12-01) starts with `web/scripts/local-stack.sh`.
- A4 Device requests reach the route files under `os/api/*` only through the external os-origin path (`<os origin>/api/recordings…`): `hosts.ts:34` fences `/^\/(brew|os|hub)(\/|$)/i` and `decideRoute` answers `notFound` for it (`hosts.ts:167`), so a client must never send `/os/...`. Bearer requests pass `proxy.ts` unchanged — inferred from the MCP route precedent and `proxy.ts:154-160` (matcher excludes only static paths).
- A5 A device key needs no IP allowlist. MCP staff keys require one (`mcp/auth.ts:121`: `if (ip === null || found.ipAllowlist.length === 0) return null;`), so recorder keys are a separate key class.
- A6 Recording volume is small (a team; tens per week). The list still uses keyset pagination.
- A7 Opus 32 kbps mono ≈ 14.4 MB per track-hour (32000 bit/s × 3600 s / 8, arithmetic). A 40 MiB part cap ≈ 2.9 h per part, under a Supabase Free 50 MB per-file cap (supabase.com/docs/guides/storage/uploads/file-limits, fetched 2026-12-01) whatever plan prod is on. Prod plan: unknown (inferred Pro, since `team-files` is configured at 500 MB in `bucket.ts:34`).
- A8 macOS Core Audio taps need macOS 14.2+ and `NSAudioCaptureUsageDescription`; a denied permission yields zero-filled buffers with no error (web search 2026-12-01: insidegui/AudioCap, dev.to "2000 buffers of nothing", Apple forum thread 825780). Inferred, not observed.
- A9 cpal WASAPI turns on loopback when an output device is used as an input (docs.rs cpal wasapi source via search, 2026-12-01; snippet truncated) — Task 12 confirms on Windows or marks UNVERIFIED. WASAPI loopback delivers no packets while nothing plays (inferred) → the aligner fills silence (Task 11).
- A10 Tauri tray on Linux emits no click events; only the right-click menu works (docs.rs tauri 2.x `TrayIconEvent`, "Linux: Unsupported", 2026-12-01). Every action is in the menu.
- A11 Chrome Native Messaging: host→Chrome message max 1 MB, Chrome→host max 64 MiB, `connectNative` keeps the host running until the port closes and keeps an MV3 service worker alive (Chrome 105+), `allowed_origins` takes exact extension origins with no wildcards (developer.chrome.com native-messaging + service-worker lifecycle pages, fetched 2026-12-01). If Chrome quits or crashes, the port closes and the host exits (implied by "until the port is destroyed"); the app sees the socket close.
- A12 Meet DOM selectors (call_end icon, captions region `div[role="region"][tabindex="0"]`) are fragile and unverified against a live 2026-12 Meet — Task 15 adds real saved HTML from Nayu before Task 20.
- A13 `createUpload` mints a signed upload URL without upsert (`storage.ts:46-52`); Storage refuses a second upload to an existing object path, so every retry after a wrong-size upload goes through a repeat create that removes the object first (Task 7).
- Model Constraints: N/A — no model call.
- Native Modules: `opus` (via `opusic-sys` 0.7.9, builds libopus from source, needs cmake + cc — Task 1 spike), `libpulse` (system lib), `cidre` (macOS frameworks), Tauri (webkit2gtk on Linux). PC3: Rust missing (`command -v rustc` → nothing, 2026-12-01); C toolchain and dev libs checked in Task 1.
- Source State Verification: bruhaOS files read 2026-12-01 on the `main` worktree (`877a7ba`): `storage.ts`, `bucket.ts`, `mcp/auth.ts`, `mcp/staffKey.ts`, `mcpKeyOps.ts:1-95`, `libraryOps.ts:60-134`, `team-files/[id]/route.ts`, `proxy.ts:100-161`, `hosts.ts:34,121-123,167`, `auth/staff.ts:179-191,218-220`, `auth/devBypass.ts:27-43`, `scripts/bucket-config.mjs`, `scripts/local-stack.sh:163-219`, `db/migrations/0030_mcp_keys.sql`, `SavedDataGuard.tsx`. Stale assumptions found: none.

**External Verification Resources:**
- **Resource:** live Google Meet call with a Google account, captions available
  - **Used by:** Task 20, all live criteria
  - **Access status:** user-provided later
  - **Access path:** Nayu joins a Meet on the D7 machine with the built app + unpacked extension
  - **Provider:** user
  - **Required for completion:** yes
  - **If unavailable:** Task 20 stays `pending`; plan State stays `in progress`.
- **Resource:** the D7 live machine (lean: Nayu's Mac, macOS ≥ 14.2, Chrome)
  - **Used by:** Tasks 12 (macOS smoke), 20
  - **Access status:** user-provided later
  - **Access path:** build artifact from the D7 build route (CI or local build on that machine)
  - **Provider:** user
  - **Required for completion:** yes (one OS)
  - **If unavailable:** block before Task 20.
- **Resource:** a bruhaOS target the D7 machine can reach (Depends on decision: D12, lean A — PC3 local stack through an SSH tunnel)
  - **Used by:** Task 20 step 4
  - **Access status:** user-provided later (the tunnel runs from Nayu's Mac; PC3 must be up with the local stack and two dev servers running)
  - **Access path:** `ssh -p 2222 -N -L 54321:127.0.0.1:54321 -L 3201:127.0.0.1:3201 -L 3202:127.0.0.1:3202 nayu@100.68.143.122` on the Mac (README, Task 19)
  - **Provider:** user + pipeline
  - **Required for completion:** yes (DONE WHEN: "the file appears on the bruhaOS Recordings page (local stack)")
  - **If unavailable:** Task 20 step 4 is reported not met; steps 1–3 and 5 can still pass.
- **Resource:** a Windows machine; a Linux desktop with audio
  - **Used by:** Task 12 smoke
  - **Access status:** unavailable (none named)
  - **Access path:** N/A
  - **Provider:** unknown
  - **Required for completion:** no — DONE WHEN allows "clearly marked unverified"
  - **If unavailable:** those paths ship as "compiles, UNVERIFIED on hardware".
- **Resource:** bruhaOS local stack on PC3
  - **Used by:** Tasks 5–10, 16, 18
  - **Access status:** available (`docker`, `supabase`, `psql` on PATH, 2026-12-01)
  - **Access path:** `web/scripts/local-stack.sh`, then `pnpm test:pg` (per docs/SETUP.md; re-read in Task 5)
  - **Provider:** pipeline
  - **Required for completion:** yes
  - **If unavailable:** BLOCKED before Task 5.
- **Resource:** authed browser on the os page
  - **Used by:** Task 9 visual review, Task 18
  - **Access status:** available — `web/playwright/ui-review.os-staff.json` declares `auth.strategy: "devBypass"` with `DEV_AUTH_BYPASS_STAFF=staff2@example.test` (read 2026-12-01); the dev auth bypass is present, applies only when the Supabase URL is the local stack and the host ends in `.localhost` (`devBypass.ts:27-43`), and is enabled by that env var on a dev server per the manifest's `testAccountNote`. Signed-out checks use a second dev server on 3202 started without it.
  - **Access path:** those dev servers
  - **Provider:** pipeline
  - **Required for completion:** yes
  - **If unavailable:** pending-operator-verification for the visual criterion only.

**Data Safety:**
- Destructive operations: soft-delete of a `recordings` row + `remove()` of its Storage objects (user action, one recording, by owner or admin; failed removals stay `removal_pending` and are retried by the create-time sweep); the sweep removes objects of files `pending` > 24 h; `ensure_bucket` in `local-stack.sh` empties/recreates the LOCAL `meeting-recordings` bucket (local only); Visual Review interactions delete/revoke seeded LOCAL rows.
- Isolation guarantee: (1) `local-stack.sh` targets the local Supabase API it starts; (2) test-pg, the seed script and the e2e script run only after echoing `DATABASE_URL` host/db and matching `127.0.0.1:55322`; (3) the machine `db-isolation-gate` hook blocks destructive SQL without `# DB_ISOLATION_OK`; (4) the plan never connects to production.
- Guard count: 4 (above).
- Recovery path: prod out of scope. Locally the stack is disposable (`local-stack.sh` reset; `recordingsSeed.mjs` re-run). A user-deleted recording is gone from bruhaOS but stays on the uploader's Desktop.
- Business vs test data: recordings are business data in prod (personal data — voices, names); locally they are synthetic tones from the recorder CLI.
- Non-interactive safety: every script runs non-interactively; no prompts.
- Rehearsal: N/A — no untried destructive tool.

**Migration Safety:**
- Deploy ordering: migration before code (new tables only; old code unaffected; new code 500s without them).
- Lock class & blast: `create table if not exists` ×3 (no existing rows); `audit_log` CHECK swap takes ACCESS EXCLUSIVE on `audit_log` briefly, added `not valid` then `validate` in a separate statement (same shape as `0030_mcp_keys.sql:74-80`).
- Timeouts: `lock_timeout = '3s'`, `statement_timeout = '30s'` (as 0030).
- Expand/contract: additive — safe.
- Idempotency: `if not exists` guards, policy creation guarded by a `pg_policies` lookup, constraint `drop ... if exists`; Task 5 applies the migration twice.
- Non-transactional DDL: N/A — none.
- Engine defaults: N/A.
- Backfill: N/A.
- Reversibility: `db/rollback/00NN_down.sql` drops the three tables and restores the previous audit CHECK list.
- Apply + verify-applied: Task 5 applies to the LOCAL stack and runs `db/verify/00NN_verify.sql` (`to_regclass`, `pg_get_constraintdef`, `has_table_privilege`). Prod apply = hub action, recorded as a deferred operator action; Task 5's completion says "applied locally; prod not applied".
- DDL credential feasibility: local `psql` against the local stack — DDL-capable; prod: hub only.
- Remote-state citation: N/A — no claim about prod migration state.
- Migration numbering: Task 5 runs `ls web/db/migrations/` at execution time and takes the next free number above every number on `main` and on `worktree-spoke-1172-client-hub` (0031 there today) → expected 0032. The `00NN` in this plan is a placeholder.

**Verification Safety:**
- Isolation mechanism: local Supabase docker stack (`local-stack.sh`); `DATABASE_URL` host/db echoed and matched to `127.0.0.1:55322` per `ui-review.os-staff.json` `testAccountNote`; the test-pg suite's existing guard.
- Recovery path: disposable local stack (re-run `local-stack.sh`, then `recordingsSeed.mjs`).
- Dry-run: N/A — no mutate-from-SELECT script.

**Containerization:** test-stack: yes — the existing bruhaOS local Supabase docker stack, reused as-is (no new compose file); deploy: no — a desktop app and an extension install on user machines; bruhaOS keeps its existing deploy. Teardown: `supabase stop` at the end of Task 18 when that task started the stack.

**Resilience & Retry:**
- Fallible calls: (a) app → bruhaOS create/confirm/complete at `<os origin>/api/recordings…` (transient: timeout, reset, 429, 5xx; permanent: 400, 403, 404, 413 `over_budget`; 401 = reauth); (b) app → Storage signed PUT (transient: timeout, reset, 5xx; 403, or a 400 whose body mentions `jwt`, `exp` or `signature` (case-insensitive) = expired or invalid URL → fresh URLs via the idempotent create; any other 400, and 413, is permanent) — Task 16 measures the local stack's real response; (c) bruhaOS route → Storage `createSignedUploadUrl` / `readHead` / `remove` (existing helpers; failure → 503 to the device, or `removal_pending` on delete).
- Per-call timeouts: create/confirm/complete 15 s; PUT 10 min per file (40 MiB at ≥ 0.6 Mbit/s); `readHead` keeps its 8 s (`storage.ts:10`).
- Retry policy: app side, house default — exponential base-2, attempts 0..7 (cap 2^7 = 128× base), full jitter, base = 2 s, `Retry-After` honoured, total deadline 6 h per recording. **Every RefreshUrls cycle and every size-mismatch re-create counts as an attempt** toward the 8-attempt cap. After the cap the item stays in the persisted queue as `Failed` and retries on next launch or a manual "Retry upload". bruhaOS route side: no retries.
- Not retried: 400/403-on-API/404; any 410 `deleted` → item `Dropped` with tray line "Deleted on bruhaOS — not uploaded again" (Desktop copy kept, never retried); Create 413 `over_budget` → `Failed` with tray text "Daily upload limit reached — use Retry upload tomorrow"; a local file that no longer exists → `Failed` "file moved or deleted".
- Size mismatch: confirm answers 409 `size_mismatch` after marking the file `failed` and removing the object → the app's next step is a repeat create (fresh URL) → re-PUT. Never a second PUT to the same URL (A13).
- Idempotency: create is idempotent on `(staff_email, client_recording_id)` (unique), resets `failed` files to `pending`, re-checks non-ready objects with `readHead`, and returns fresh URLs only for files not `ready`; confirm and complete are idempotent.
- Terminal give-up: error log `upload_failed recording=<id> file=<kind> attempts=8`, counter `upload_failures`, tray state "Upload failed", notification. Never silent.
- Fallback / degraded path: files stay on the Desktop (primary copy); upload resumes later.
- Breaker & timeout interaction: N/A — no breaker, no visibility timeout.

**Fundamentals:**
- Bounded results: `/recordings` lists 50 per page, keyset `(started_at desc, id desc)`; ≤ 45 file rows per recording; one join query per page (no N+1); sweeps act on ≤ 100 rows per run.
- Atomicity: create = one transaction inserting `recordings` + all `recording_files`; Storage URLs minted after commit; partial states resolved: "row exists, object missing" → confirm `409 missing` + abandoned-pending sweep (files `pending` > 24 h → `failed` + objects removed, run on each create like `sweepAbandonedTeamFiles`, `libraryOps.ts:84`); "row deleted, object remains" → files `removal_pending`, retried by the same sweep.
- Kill switch & reversibility: `RECORDINGS_UPLOADS=0` (env + restart, no deploy); down-migration reverses schema.
- Authz / tenancy: upload routes: key → `recorder_keys.key_hash` → owner must be active; every file op filters `recordings.staff_email = $owner` in the SQL (data layer). Page + download route: `requireStaff()` / `resolveStaffForRequest()`; visibility per D3 lean = all active staff; delete = owner or admin, enforced in the SQL `where` (`staff_email = $actor or $actorIsAdmin`). A recorder key cannot list or download.
- Rate limiting (inbound): `hit("os-rec:<keyId>", 60, 60)` on upload routes; daily byte budget 4 GiB per owner (`413 over_budget`); key create uses `actLimit`; downloads `hit("os-rec-dl:<email>", 120, 60)`.
- Throttling (outbound): app uploads serially, one file at a time — no third-party limit beyond Storage.
- Outbound timeouts: see Resilience & Retry.
- Correlation id: `client_recording_id` (UUID made at Start) in manifest, every API body and every app log line; bruhaOS logs its `x-request-id`.
- Backpressure: capture → encoder bounded channel (2 s per track); overflow drops the oldest block, counts `capture_overruns`, and the aligner fills the gap with silence so tracks stay wall-clock aligned (Task 11).
- Retention & deletion: kept until a staff member deletes it (D3 lean); delete soft-deletes rows and removes every Storage object (failures retried via `removal_pending`); a deleted recording is never accepted again — create/confirm/complete answer 410 and the app stops uploading it (Tasks 7, 16). Desktop copies stay on the uploader's machine. ⚠️ Desktop is often cloud-synced (iCloud Desktop & Documents, OneDrive Known Folder Move) → recordings leave the machine through the user's own sync. Accepted: the user chose the Desktop; README states it.
- Audit trail: `audit_log` rows for `recorder_key_created`, `recorder_key_revoked`, `recording_deleted` (actor, target id, time), separate from the mutated rows.
- Cache invalidation: N/A server-side; the saved list view is replaced on every server render and cleared on sign-out by the existing `SavedDataGuard`.
- Delivery semantics: create idempotent on client id (UNIQUE); confirm/complete idempotent; the app queue retries until complete returns `ready`. No webhooks, no queue jobs.
- Agent confinement: N/A — no agent or model step.

**Usage Metering:**
- Counters: app — `recordings_started{source=meet|manual}`, `recordings_stopped{reason}`, `upload_attempts{outcome}`, `upload_bytes`, `upload_failures`, `capture_overruns{track}`, `meet_events{kind}`, `auto_stops{reason=call_ended|host_gone}`. bruhaOS — none new; `recordings` + `recording_files` rows are the count.
- Rotating window: app `usage.json` keeps 30 daily buckets; buckets older than 30 days are dropped inside the same `record()` call that increments.
- Sink: app has no database → JSON at `<app data dir>/usage.json`, atomic write (temp + rename). bruhaOS has a DB → no new table. **Surfaced to user:** yes — as a stated default the user may override at the PLAN gate.
- Write concurrency: single writer (the app), counters buffered in memory, flushed every 60 s and on Stop.
- Read path: the file; tray "Open logs folder".
- Failure posture: metering write errors logged at warn, never propagated.

**Data-Volume & Latency Budget:** `/recordings` page 1 (50 rows + files join): now ≈ 0 rows; ~10× ≈ a few thousand rows over a year → 1 indexed query, ~50 rows × ~400 B ≈ 20 KB of row data. Budget: HTML document < 60 KB transfer (gzip), TTFB < 800 ms median of 5 on the local stack. Baseline: none — new surface; Task 9 records the first measurement with `curl -so /dev/null -H 'Accept-Encoding: gzip' -b <staff cookie> -w '%{http_code} %{size_download} %{time_starttransfer}\n' <os origin>/recordings` before the budget gates.

**Performance:**
- Frontend: F1 not applicable: no heavy module; F2 route-level split by Next; F3 first load = page head + list rows; F4 max 50 rows/page, keyset "Older recordings" link — see List contract; F5 not applicable: no images; F6 one server query, no waterfall; F7 see Instant feedback.
- Backend: B1 see Fundamentals: Bounded results + List contract; B2 no request-path work > 1 s (Storage signing / `readHead` on ≤ 45 files only on repeat creates); B3 file rows inserted in one multi-row insert; B4 rows only, no blobs; B6 existing role timeouts apply (no new role).
- Caching: no cache — read rate is a handful of staff page views per day (A6); server render per request, as Drive.
- List contract:
  - recordings list: sort `(started_at desc, id desc)` + seek `where (started_at, id) < ($1, $2)` + index `recordings_live_idx (started_at desc, id desc) where deleted_at is null`; cursor base64url JSON `{startedAt as DB text, id, shape:"v1"}`, Zod-validated, invalid → page 1; count `has-more` (`limit 51`); search none; sort/filter allowlist: default sort only, only `before` param read; URL state `?before=<cursor>`; cache n/a (RSC); bulk/export n/a; offset n/a.
- Instant feedback: n/a — SSR-only for reads (RSC page, no client data layer, as Drive). Mutations here: delete → pending state (irreversible: removes Storage objects), button keeps label + `aria-busy`; create key → pending state (secret shown once), double-submit guarded (one request); revoke → pending state.
- Prefetch: n/a — no client cache (server-rendered app).
- Saved-first: `/recordings` persists its rendered list rows (title, date, duration, uploader first name, file kinds/sizes, row status — no keys, no signed URLs) through the existing `os/(app)/savedView.ts` helper the tracker uses (`tracker/SaveTrackerView.tsx`, `tracker/SavedTrackerView.tsx`), shown with "updated Xs ago" until the server render arrives; download buttons are live links (the route signs at click). Detail/editor keys: none on this surface.
- Judgment Calls: n/a — no decision judges unstructured input (caption parsing is deterministic DOM reading).

**Operational Lifecycle:**
- Access interface: tray menu + settings window (user); extension → host → app local socket; app → bruhaOS HTTPS API at the os-origin `/api/recordings…` paths.
- Scheduling: event-driven (Meet events, tray actions); upload queue drains after Stop, every 5 s while items are due, and on app launch.
- Staleness strategy: N/A — recordings are immutable after Stop.
- Schema versioning: `recording.json` has `schemaVersion: 1`; extension→host messages have `v: 1`; the app rejects other versions loudly.
- Concurrency: one app instance (`tauri-plugin-single-instance`); one active recording (state machine refuses a second start); one upload worker.
- Lock reclamation: the active-recording marker is in memory; after a crash the Desktop folder's `recording.json` keeps `status: Recording` → next launch's recovery scan marks it `Interrupted`, computes duration from the Ogg granule positions, finalizes the Ogg end-of-stream if missing, queues upload. A Meet-sourced recording whose host connection closes (Chrome quit or crashed) is auto-stopped after a 30 s grace unless the session is re-announced (Task 14).
- Clocks: recording timeline from a monotonic clock (`std::time::Instant`) with pause offsets; audio blocks aligned to that timeline by `captured_at` (silence fills gaps); sidecar times are `clock.elapsed_ms(receipt)`; filenames use local wall time at start; manifest/API times are ISO-8601 with explicit UTC offset; a DST jump mid-call cannot make durations negative.
- Work-item disposition: upload items — retry-exhausted → `Failed`, kept in the persisted queue, tray "Upload failed — Retry", error log + counter; missing local file → `Failed` "file moved or deleted"; stranded (app quit mid-upload) → requeued on launch; backlog signal → tray "N uploads waiting" + `upload_failures`. Server side: files `pending` > 24 h → `failed` (row shows "Upload incomplete"); `removal_pending` objects retried by the sweep.
- Shutdown drain: Quit or OS logout while recording → the Stop path runs (flush encoders, pad to stop time, EOS pages, manifest) bounded to 5 s; an in-flight upload is abandoned and requeued (idempotent create + re-PUT).

**Pre-Mortem:** lenses swept: correctness, scale, operations, data, integration, misuse, evolution, security, observability, assumption rot, authoritative source, first-deploy.
- macOS TCC denial, or an unsigned rebuild resetting "System Audio Recording" → tap delivers zeros with no error → meeting track silent for the whole call (A8) — H × H → mitigate now: silence detector (system track below −70 dBFS for 30 s while recording → one notification per recording "Meeting audio is silent — check System Audio Recording permission" + manifest `warnings`) — Tasks 11, 12, 13.
- macOS denies Desktop folder access (TCC "Files and Folders") → the Start-time folder/manifest write fails → nothing is recorded — M × H → mitigate now: `NSDesktopFolderUsageDescription` in Info.plist; a failed Start-time write refuses the start, notifies, and shows a tray error; README permissions line — Tasks 13, 19.
- Meet changes its DOM → call start never detected → no auto-start while the user believes it is recording — H × M → mitigate now: extension sends `detector_health` (meeting URL but unknown call state for 60 s) → tray "Meet detection not working — use Start recording"; manual start always works; real-HTML fixtures — Tasks 13, 15.
- Chrome quits/crashes or the host dies during a Meet-started recording → no `call_ended` ever arrives → the recording runs until someone notices — M × H → mitigate now: on host connection close, end that connection's sessions and auto-stop a Meet-sourced recording after 30 s unless the session is re-announced; the extension re-announces open sessions on reconnect and shows an "OFF" badge when the app is not running — Tasks 3, 14, 15.
- App crash mid-call → half-written files, upload never starts — M × H → mitigate now: Ogg page flush ≤ 1 s, manifest written at Start and on each Pause/Resume, recovery scan with granule duration on launch — Tasks 2, 13, 16.
- Dropped blocks, device reopen or idle WASAPI loopback → a track shorter than wall time → names in the sidecar drift from the audio — M × M → mitigate now: aligner fills gaps with silence by `captured_at` — Task 11.
- Recording with no caption events (manual, or captions off) → empty sidecar file → upload refused as invalid (size 0) — H × H → mitigate now: no sidecar files at 0 events; `create_body` skips 0-byte files; real-stack test — Tasks 3, 16, 18.
- Laptop offline at Stop → recording never reaches bruhaOS, nobody notices — M × M → mitigate now: persisted queue + loud failed state; repeat create revives `failed` files after > 24 h offline — Tasks 7, 16.
- Two Meet tabs, or Meet + manual → overlapping starts — M × L → mitigate now: single active recording; second start ignored + notification; re-announce of the bound session is a silent no-op — Task 3.
- App defaults to a production URL whose tables and bucket do not exist yet → every upload fails after Stop — M × M → mitigate now: `server_url` defaults to unset, uploads wait with a tray message — Tasks 13, 16.
- Recorder key leaked from a stolen laptop → attacker uploads junk — L × M → accept & document: key is upload-only (cannot list or download), revocable on the Recordings page; stored per Task 1's keystore decision. Revisit if keys gain read scope.
- 50 MB per-file cap on the Free plan / long meetings → upload rejected — L × M → mitigate now: 40 MiB part roll (A7) — Task 2.
- Clock drift between mic and system devices over 2 h → tracks misalign ~0.1–0.5 s (inferred from typical tens-of-ppm crystal drift) — M × L → accept & document; the aligner bounds drift to block granularity per gap; revisit if transcribers report drift.
- Desktop cloud sync copies voices off-machine — M × M → accept & document (README).
- Participants not told about recording (PH Data Privacy Act) — M × H → D4 at the PLAN gate; lean mitigation in Tasks 3 and 13 (consent gate + start notification); sidecar text exposure is D13.
- Audio device changes mid-call (headset plugged in) → cpal stream error → mic track stops — M × M → mitigate now: reopen the default device once, the aligner fills the gap, a gap marker goes in the manifest, notify; second failure → keep the other track, mark this one `failed` — Task 11.
- A recording deleted on bruhaOS while its laptop is offline is re-uploaded when the laptop returns, hidden from the page and the sweep — M × H → mitigate now: create/confirm/complete answer 410 for a deleted recording (checked before any reset or URL minting); the app drops the item with a tray line and keeps the Desktop copy — Tasks 7, 16, 18.
- Delete's Storage removal fails → objects of a deleted recording linger — L × M → mitigate now: files `removal_pending`, retried by the create-time sweep — Tasks 5, 7, 9.
- First deploy: bucket missing in prod → create answers errors — accept & document: bucket creation is a queued operator actionable; route answers `503 storage_unavailable` with a log line.
- Fatal: none.

**Ruled-Out Approaches:**
- Reuse MCP staff keys for device upload — ruled out by: `mcp/auth.ts:121` refuses a staff key with an empty IP allowlist (unless dev `MCP_ALLOW_ANY_IP`), and laptops have no stable IP.
- TUS resumable upload — ruled out by: no TUS anywhere in bruhaOS (dispatch Explore 2026-12-01) and 40 MiB parts fit one signed PUT (A7); a failed PUT restarts that part.
- Proxy upload bytes through a bruhaOS route — ruled out by: house pattern keeps bytes off the app (`storage.ts:41-45`) and request body limits.
- Re-PUT to the same signed URL after a size mismatch — ruled out by: `createUpload` has no upsert (`storage.ts:46-52`), so Storage refuses the existing object (A13); retries go through a repeat create.
- Device paths under `/os/...` — ruled out by: `hosts.ts:34,167` answer `notFound` for a `/os` prefix from any host.
- Screenpipe code — ruled out by: commercial licence.
- Tray left-click actions on Linux — ruled out by: A10.

**Fan-Out Disclosure:** N/A — no fan-out (this session read bruhaOS files directly; the bruhaOS facts in the dispatch came from a hub-run Explore and were re-verified here by direct reads).
**Unclassified Explore Claims:** N/A — no fan-out.

**Files Touched:**
Repo `bruha-meeting-recorder` (branch `worktree-spoke-1175-meeting-recorder`):
- `.gitignore`
- `package.json`
- `pnpm-workspace.yaml`
- `biome.json`
- `README.md`
- `DESIGN.md`
- `Cargo.toml`
- `crates/recorder-core/Cargo.toml`
- `crates/recorder-core/src/lib.rs`
- `crates/recorder-core/src/naming.rs`
- `crates/recorder-core/src/clock.rs`
- `crates/recorder-core/src/state.rs`
- `crates/recorder-core/src/encoder.rs`
- `crates/recorder-core/src/sidecar.rs`
- `crates/recorder-core/src/manifest.rs`
- `crates/recorder-core/src/messages.rs`
- `crates/recorder-core/src/liveness.rs`
- `crates/recorder-core/src/upload.rs`
- `crates/recorder-core/src/usage.rs`
- `crates/recorder-core/tests/encoder_ffprobe.rs`
- `crates/recorder-core/tests/contract_local.rs`
- `crates/capture/Cargo.toml`
- `crates/capture/src/lib.rs`
- `crates/capture/src/align.rs`
- `crates/capture/src/mic.rs`
- `crates/capture/src/linux.rs`
- `crates/capture/src/macos.rs`
- `crates/capture/src/windows.rs`
- `crates/capture/src/silence.rs`
- `crates/recorder-cli/Cargo.toml`
- `crates/recorder-cli/src/main.rs`
- `crates/native-host/Cargo.toml`
- `crates/native-host/src/main.rs`
- `crates/native-host/src/install.rs`
- `app/package.json`
- `app/index.html`
- `app/consent.html`
- `app/src/settings.ts`
- `app/src/consent.ts`
- `app/src/styles.css`
- `app/src-tauri/Cargo.toml`
- `app/src-tauri/tauri.conf.json`
- `app/src-tauri/Info.plist`
- `app/src-tauri/capabilities/default.json`
- `app/src-tauri/src/main.rs`
- `app/src-tauri/src/engine.rs`
- `app/src-tauri/src/tray.rs`
- `app/src-tauri/src/ipc.rs`
- `app/src-tauri/src/uploader.rs`
- `app/src-tauri/src/recovery.rs`
- `app/src-tauri/src/keystore.rs`
- `app/src-tauri/src/settings.rs`
- `extension/package.json`
- `extension/manifest.json`
- `extension/vite.config.ts`
- `extension/src/content.ts`
- `extension/src/background.ts`
- `extension/src/parse/callState.ts`
- `extension/src/parse/title.ts`
- `extension/src/parse/captions.ts`
- `extension/src/parse/callState.test.ts`
- `extension/src/parse/title.test.ts`
- `extension/src/parse/captions.test.ts`
- `extension/src/background.test.ts`
- `extension/fixtures/README.md`
- `extension/fixtures/meet-*.html`
- `extension/fixtures/sample-events.jsonl`
- `e2e/recordings-flow.mjs`
- `.github/workflows/build.yml` (Depends on decision: D7; Task 12 creates it, Task 14 adds the bundle job)
- `scripts/build-host.mjs`
- `docs/plans/2026-12-01-meeting-recorder.md`
- `tmp/preview/recorder-preview.html` (git-ignored; preview fallback file)
Repo `bruhaOS` (new worktree, branch `feat/1175-recordings` from `main` — Depends on decision: D8):
- `web/db/migrations/00NN_meeting_recordings.sql` (NN by `ls` at execution; expected 0032)
- `web/db/rollback/00NN_down.sql`
- `web/db/verify/00NN_verify.sql`
- `web/prisma/schema.prisma`
- `web/test-pg/schema.pg.test.ts`
- `web/test-pg/recordings.pg.test.ts`
- `web/src/shared/domain/recordings.ts`
- `web/src/shared/domain/recordings.test.ts`
- `web/src/shared/domain/recorderKey.ts`
- `web/src/shared/domain/recorderKey.test.ts`
- `web/src/shared/db/recordings.ts`
- `web/src/shared/db/recorderKeys.ts`
- `web/src/shared/recordings/auth.ts`
- `web/src/shared/recordings/auth.test.ts`
- `web/src/shared/storage/bucket.ts`
- `web/src/shared/storage/bucket.test.ts`
- `web/scripts/bucket-config.mjs`
- `web/scripts/local-stack.sh`
- `web/src/app/(crm)/os/api/recordings/route.ts`
- `web/src/app/(crm)/os/api/recordings/route.test.ts`
- `web/src/app/(crm)/os/api/recordings/[id]/files/[fileId]/confirm/route.ts`
- `web/src/app/(crm)/os/api/recordings/[id]/complete/route.ts`
- `web/src/app/(crm)/os/api/recordings/[id]/routes.test.ts`
- `web/src/app/(crm)/os/(app)/recordingOps.ts`
- `web/src/app/(crm)/os/(app)/recordingOps.test.ts`
- `web/src/app/(crm)/os/(app)/recordings/page.tsx`
- `web/src/app/(crm)/os/(app)/recordings/RecordingRow.tsx`
- `web/src/app/(crm)/os/(app)/recordings/ConnectComputer.tsx`
- `web/src/app/(crm)/os/(app)/recordings/DeleteRecording.tsx`
- `web/src/app/(crm)/os/(app)/recordings/SaveRecordingsView.tsx`
- `web/src/app/(crm)/os/(app)/recordings/recordings.module.css`
- `web/src/app/(crm)/os/(app)/recordings/recordingsActions.ts`
- `web/src/app/(crm)/os/(app)/recordings/recordings.test.ts`
- `web/src/app/(crm)/os/recording-files/[id]/[fileId]/route.ts`
- `web/src/app/(crm)/os/(app)/links.ts`
- `web/src/app/(crm)/os/(app)/OsShell.tsx`
- `web/DESIGN.md`
- `web/playwright/recordingsSeed.mjs`
- `web/.env.example` (modify only if it exists; Task 7 checks)

---

## Status

**State:** in progress
**Progress:** 19 of 20 tasks built (Tasks 12, 13, 14 and 15 awaiting the Mac/Windows/Meet live check in Task 20)
**Bob-reviewed:** yes (2026-12-01)
**Last updated:** 2026-12-03

| # | Task | State | Commit | Date |
|---|------|-------|--------|------|
| 1 | Feasibility spike and toolchain | done | 4539c2f | 2026-12-02 |
| 2 | Recorder core walking skeleton: encoder, naming, manifest, synthetic CLI | done | 4dd0be7 | 2026-12-02 |
| 3 | Clock, state machine, pause/resume, sidecar writers | done | 5a1cd00 | 2026-12-02 |
| 4 | Preview file for the tray UI and Recordings page | done | no-commit (tmp/preview, approved b6779a9) | 2026-12-02 |
| 5 | bruhaOS migration for recordings and recorder keys | done | 5ac1081 | 2026-12-02 |
| 6 | bruhaOS recorder keys and device auth | done | 78a426a | 2026-12-02 |
| 7 | bruhaOS upload API routes | done | bfa48d1 | 2026-12-02 |
| 8 | Security Audit — bruhaOS device auth and upload routes | done | bruhaOS 0c38768 (fix of MEDIUM budget + LOW rate limit; 0 crit/high) | 2026-12-02 |
| 9 | bruhaOS Recordings page, downloads, delete, Connect a computer | done | bruhaOS 45cd73a (e0df623 + review fixes) | 2026-12-02 |
| 10 | Security Audit — Recordings page actions and download route | done | bruhaOS da5e770 (fix of MEDIUM download extension; 0 crit/high) | 2026-12-02 |
| 11 | Mic capture, Linux system capture, aligner | done | caa96b6 | 2026-12-02 |
| 12 | macOS and Windows system capture | pending-operator-verification | 58d48c9 | 2026-12-02 |
| 13 | Tauri tray app, consent, settings, recovery | pending-operator-verification (native tray + macOS/Windows keystore unobserved on PC3; Task 20) | 1993c9b | 2026-12-02 |
| 14 | Native Messaging host, local socket bridge, liveness, bundling | pending-operator-verification (Chrome-confirmed extension ID and macOS/Windows socket paths unobserved; Task 20) | 4d6351e | 2026-12-02 |
| 15 | Chrome extension: call detection, title, caption speakers | pending-operator-verification (real Meet DOM and caption selectors unobserved; Task 20) | 7c9796b | 2026-12-03 |
| 16 | Desktop upload worker | done (fake-server contract tests; real local-stack pass is Task 18) | 02959c3 + follow-up 343b4e5 | 2026-12-03 |
| 17 | Security Audit — native host, key storage, uploader | done (0 crit/high; 2 MEDIUM fixed in 4fd4445: Windows pipe DACL + server SID check, AppImage stable host path; Windows second-user and real-AppImage runs unverified → Task 20) | 4fd4445 | 2026-12-03 |
| 18 | Local end-to-end and contract pass on PC3 | done (`node e2e/recordings-flow.mjs` → E2E PASS; `contract_local` → 5 passed; step 6 2 h expiry body UNMEASURED; signed-out check uses `Host: os.bruha.test` on 3201 because Next dev allows one server per project dir) | 9952391 (code 122b007 + e2e fix) | 2026-12-03 |
| 19 | DESIGN.md reconcile, README and install docs | done (docs only, lint 0 errors on both DESIGN.md files; bruhaOS web/DESIGN.md at 016d02c) | bc20e52 (bdd2d6d, 484e11e, bc20e52) | 2026-12-03 |
| 20 | Runtime Verification (operator) — live Meet recording | pending | — | — |

### Execution amendments (Opera, 2026-12-02)

**E1 — Linux build and test run inside a Docker image, not on the PC3 host.** Operator decision (hub, 2026-12-02): "apt is OFF: PC3's nayu user cannot sudo (by design). Nayu chose: build and test the Linux recorder inside a Docker image (nayu is in the docker group). Put the Dockerfile in-tree (Tauri deps + libpulse-dev + pulseaudio/pulseaudio-utils inside the image; run a PulseAudio null-sink inside the container for audio tests). Do NOT use Docker to gain root on the host (no host mounts of /, /etc or the docker socket into containers, no --privileged). Nothing gets installed on PC3. GitHub Actions still builds the release." Replaces A2's apt route and Task 1's apt line.
- Files (created in Task 11): `docker/linux-build.Dockerfile` (Ubuntu base; `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libpulse-dev libxdo-dev libssl-dev pulseaudio pulseaudio-utils cmake build-essential pkg-config ffmpeg xvfb curl`; rustup stable; node + pnpm; a non-root user whose UID/GID come from build args) and `scripts/docker-run.sh` (builds/tags `bruha-recorder-build` and runs one command in it).
- Run rules: `--user $(id -u):$(id -g)`; mount ONLY the recorder worktree (read-write) plus named volumes for the cargo registry/target cache; never mount `/`, `/etc`, `/var/run/docker.sock` or `$HOME`; never `--privileged`, never `--cap-add`; `--network host` only for Task 18 (to reach the local bruhaOS stack on 127.0.0.1); `--rm`.
- Audio tests: inside the container start `pulseaudio --daemonize=yes --exit-idle-time=-1 --system=false`, `pactl load-module module-null-sink sink_name=rec_test`, `pactl set-default-sink rec_test`.
- Host vs container: crates that need no system libs (`recorder-core`, `recorder-cli` without the `capture` system backends, `native-host`, the extension, bruhaOS) keep building on the host. Anything linking `libpulse-binding` or Tauri (`capture` on Linux, `app/src-tauri`, `recorder-cli record --system`) builds and tests via `scripts/docker-run.sh`. Every Verification line below that says "on PC3" for those crates means "in the Docker image on PC3".
- GUI checks in the image use `xvfb-run`; the native tray is still verified by the operator in Task 20.

**E2 — spike corrections applied (Task 1):** `reqwest` features `blocking`, `rustls`, `json`; `opus` links `opusic-sys`; keystore = `keyring-core` + per-target native stores + 0600 file fallback (Task 13 step 6).

---

## Open Decisions (PLAN gate)

Each decision lists options with trade-offs; the LEAN is first. Tasks are written against the lean. "If not lean" names what changes.

### D1 — App framework
- **A. Tauri v2 + Rust (LEAN).** ~10 MB installers; native audio crates per OS exist (cidre, cpal/wasapi, libpulse); tray built in. Cost: Rust toolchain; Linux tray is menu-only (A10); webview differs per OS (fine for 2 small screens).
- B. Electron. Familiar TS; system audio through `desktopCapturer` (macOS 14.2+ needs the same permission key); ~150 MB installers; Linux loopback and separate tracks still need native code.
- C. Native per OS (Swift, C#, GTK). Best OS fit, three codebases and toolchains.
- If not lean: B rewrites Tasks 11–14 as Node native addons + Electron main; core logic moves to TS.

### D2 — Audio format, size, long meetings
- **A. Opus in Ogg, 48 kHz mono, 32 kbps, one file per track, new part at 40 MiB (~2.9 h) (LEAN).** ≈14.4 MB per track-hour (A7); one signed PUT per part; Ogg pages flushed ≤ 1 s so a crash keeps everything up to the last second; plays in VLC, ffmpeg, Audacity and most transcription tools.
- B. A plus a third "mixed" file (mic + meeting) for easy listening. +1 encoder, +14 MB/h.
- C. WAV 48 kHz 16-bit per track. Universal; 345.6 MB per track-hour → needs chunked/resumable upload (TUS) and breaks a 50 MB per-file cap; reopens Ruled-Out TUS.
- If not lean: B adds a mixer in Task 3 and a `mixed` kind in Task 5; C adds TUS client + server work (Tasks 7, 16) and a segmenting writer.

### D3 — bruhaOS storage and access
- Bucket: **A. new private bucket `meeting-recordings`, 50 MB per-file limit, MIME allowlist `audio/ogg`, `text/vtt`, `application/x-ndjson`, `application/json` (LEAN)** — separate from Drive, own limits; prod creation = one operator action needing Nayu's yes. B. reuse `team-files` under a `recordings/` prefix — no Supabase project change, but mixes voice recordings with Drive under its 500 MB / no-MIME config.
- Who uploads: **A. per-staff recorder key (`bos_rec_` + 43 base64url, sha256 stored, made on the Recordings page after a recent sign-in, shown once, revocable) (LEAN).** B. staff Google sign-in inside the app (Supabase Auth PKCE via system browser + loopback) — no copy/paste, much more auth code and a new redirect URI in the Supabase project (a project change).
- Who sees/downloads: **A. every active staff member, like Drive (LEAN)** — fits "whoever downloads the file" transcribes. B. uploader + admins only. C. uploader + explicitly shared staff.
- Who deletes: uploader or admin (all options).
- Retention: **A. kept until deleted (LEAN).** B. auto-delete after N days (needs a scheduled job; not in v1).
- If not lean: bucket B changes Task 5 (no bucket config) + Task 7 paths; uploader B replaces Task 6 and part of Task 13; viewers B/C add a predicate to `listRecordings` and the download route.

### D4 — Consent / recording notice (PH Data Privacy Act; Meet participants)
- **A. First-run consent screen + start notification (LEAN).** Screen text: "You are responsible for telling everyone in the call that you are recording. Under the Data Privacy Act, recordings of people's voices are personal data." Required checkbox "I will tell participants before recording", plus the `meetAutoStart` toggle (off). The state machine refuses every start until consent is given (Task 3). Each start shows "Recording started — tell the people in the call." Nothing changes inside Meet.
- B. A + the extension popup offers a one-click "Copy recording notice" for pasting into Meet chat (clipboard only, never auto-posted).
- C. A + a "Tell participants" checkbox before every manual start (friction; impossible with auto-start).
- If not lean: B adds a popup to Task 15; C adds a dialog to Task 13.

### D5 — Distribution
- **A. Unsigned builds first (LEAN).** macOS: right-click → Open, or System Settings → Privacy & Security → Open Anyway; permissions likely re-prompt after each rebuild (inferred). Windows: SmartScreen "More info → Run anyway". Linux: AppImage + .deb. Extension: "Load unpacked". $0.
- B. Signed: Apple Developer Program ($99/yr) + notarisation; Windows Azure Artifact Signing (~$9.99/mo, individuals US/CA only per research). Smooth installs, stable macOS permissions.
- If not lean: B adds signing config + secrets to Task 19 / CI (needs Nayu's accounts).

### D6 — Extension → app channel (interaction-model axis: new runtime surface)
- **A. Chrome Native Messaging host (LEAN).** Chrome starts `bruha-recorder-host` over stdio only for our extension ID (`allowed_origins`); the host forwards JSON lines to the running app over a per-user local socket (Unix socket / Windows named pipe via `interprocess`). No listening TCP port; no Local Network Access prompt. The socket closing tells the app Chrome went away (auto-stop liveness, Task 14). Cost: per-OS host manifest install; a fixed extension ID (`key` in manifest).
- B. Localhost HTTP/WebSocket on 127.0.0.1 with a shared token. Simpler wiring; any local process can reach the port; Chrome 142+ Local Network Access behaviour for extensions unresolved (research).
- If not lean: B replaces Task 14 with a small WS server in the app + token pairing in settings; liveness uses the WS close.

### D7 — Machine/OS for the live end-to-end
- **A. PC3 runs every automated test + a Linux capture loopback on a virtual PulseAudio null sink; Nayu's Mac (macOS ≥ 14.2) runs the live Meet check with a build from a GitHub Actions matrix (macOS/Windows/Linux) on a new private repo (LEAN).** Needs Nayu's yes to create the private repo + push, and apt installs on PC3 (PulseAudio or pipewire-pulse, Tauri deps — A2).
- B. As A, but the Mac build is made on the Mac (`pnpm tauri build`; Xcode CLT + Rust there; no GitHub repo).
- C. A Linux desktop/VM with audio runs the live check (Linux is the "one OS"); macOS/Windows ship compile-only.
- If not lean: B drops `.github/workflows/build.yml` and adds a Mac build runbook to the README; C swaps Task 20's machine.

### D8 — bruhaOS base branch
- **A. `main` (LEAN).** `feat/seo-keyword-targets` (main checkout today) carries 8 unrelated web commits.
- B. `feat/seo-keyword-targets`.
- If not lean: only Task 5's worktree base changes.

### D9 — Look of the recorder's settings/consent window (style gate)
- **A. Inherit the bruhaOS os look: tokens from `bruhaOS/web/DESIGN.md`, same faces, monochrome chrome (LEAN)** — the app reads as part of bruhaOS.
- B. Native-plain (system font, OS-default controls).
- C. Something else the user names.
- Style answer: not given yet → Task 4 builds A; Task 13 waits for the user's go on the preview.

### D10 — Whole-system audio vs Chrome-only capture
- **A. Whole-system output mix, excluding this app (LEAN).** Works for Meet in any browser/PWA; also records other apps' sounds during the call.
- B. Chrome-only process capture (macOS tap by PID; Windows per-process loopback via `wasapi`; Linux sink-input monitor — hardest). Cleaner track; breaks if Meet runs elsewhere.
- If not lean: B changes Tasks 11–12 backends and adds a process picker.

### D11 — Minimum macOS version
- **A. macOS 14.2+ with Core Audio process tap (LEAN).** Needs only "System Audio Recording".
- B. macOS 13+ via ScreenCaptureKit audio (`screencapturekit` 12.0.0) — needs "Screen Recording" permission and shows a capture indicator.
- If not lean: B adds a second macOS backend in Task 12 chosen by OS version.

### D12 — Which bruhaOS the live check (Task 20) uploads to and views
Constraint: production is out of scope and has no recordings tables or bucket. PC3's local stack signs upload URLs for `http://127.0.0.1:54321`, which the Mac cannot reach directly. The dev auth bypass works only when the Supabase URL is the local stack and the host ends in `.localhost` (`bruhaOS/web/src/shared/auth/devBypass.ts:27-43`). The Settings default for `server_url` is unset (see Flags), so the app never points at an empty prod by accident.
- **A. SSH tunnel from the Mac to PC3 over the tailnet (LEAN).** The Mac runs `ssh -p 2222 -N -L 54321:127.0.0.1:54321 -L 3201:127.0.0.1:3201 -L 3202:127.0.0.1:3202 nayu@100.68.143.122`. On the Mac, `127.0.0.1:54321` (Storage, from the signed URLs) and `os.localhost:3201` (staff dev server) then behave as they do on PC3. No bruhaOS or Supabase config change, and the dev bypass keeps working. Port 3202 is a second dev server started WITHOUT `DEV_AUTH_BYPASS_STAFF`, used for the signed-out 401 check. Adds: Task 16 — the HTTP client resolves hosts ending in `.localhost` to 127.0.0.1 itself (the Mac's resolver may not; inferred); Task 18 — starts the no-bypass server on 3202; Task 19 — README runbook; Task 20 — app server URL set to `http://os.localhost:3201`. Cost: PC3 must be up with the stack and both servers running during the check; ports 54321/3201/3202 must be free on the Mac.
- B. Expose the PC3 stack on the tailnet: set `NEXT_PUBLIC_SUPABASE_URL` / `SUPABASE_URL` to PC3's tailnet address and add WSL2 port proxies for 54321 and 3201. This turns off the dev bypass (`onLocalStack` fails), so Nayu needs a real local-stack login; it also exposes the stack to every tailnet device. Adds a scoped local config change + portproxy steps to Tasks 18/19.
- C. The Mac runs its own bruhaOS local stack from `feat/1175-recordings` (Docker Desktop, Supabase CLI, Node, pnpm on the Mac, plus `local-stack.sh`). Fully local; heavy for Nayu. Adds a Mac setup section to the README.
- D. Staging deploy of the branch with a staging Supabase project. Needs a hub/Nayu yes and Supabase project changes, outside the current boundaries. Adds a deploy task and a migration/bucket actionable.
- If not lean: B adds config + portproxy steps (Tasks 18, 19) and removes the Task 16 `.localhost` override; C replaces the tunnel runbook with a Mac stack runbook; D adds a deploy task before Task 20. If no option is approved, Task 20 step 4 cannot pass and is recorded as not met.

### D13 — Speaker sidecar content: names only, or names + caption text
Context: Meet's live captions carry both the speaker name and Meet's own speech-to-text. Storing the text makes the sidecar a rough transcript of what everyone said — more personal data in a file that leaves the machine (Data Privacy Act), and closer to the "no AI transcription in the tool" boundary (the text is Meet's, not ours). Either way the extension emits one `speaker_changed` event per change of speaker and one `caption_block` event per finished caption block — never one per DOM mutation.
- **A. Names only (LEAN).** `speakers.jsonl` lines `{t_ms, kind:"speaker_changed", name}` and `{t_start_ms, t_end_ms, kind:"caption_block", name}`; `speakers.vtt` cues carry only `<v Name>Name</v>`. Matches the literal ask ("a speaker-names log"); smallest personal-data footprint; transcribers still get who-spoke-when.
- B. Names + caption text: `caption_block` events and VTT cues also carry the block's final text. Helps transcribers find places in a long call; more personal data per file; README must say the file contains Meet's caption text.
- If not lean: B adds `text` to `caption_block` messages (Task 15), to the sidecar writer and its tests (Task 3), and a README line (Task 19). Tasks tagged `Depends on decision: D13`: 3, 15.

---

## Output Artifact

**Surface:** (1) OS tray/menu-bar menu (native, text), (2) OS notifications, (3) settings + first-run consent window (Tauri webview), (4) files in a Desktop folder, (5) the Chrome extension badge, (6) bruhaOS `/recordings` page.

**Preview canvas:** reference file `tmp/preview/recorder-preview.html` (Task 4; 47 screenshots in `tmp/preview/shots/`), published by the hub. **Approved 2026-12-02** by Nayu via the hub: "Go on leans". Build-to decisions from that approval: (1) the Recordings page drops the small caps eyebrow label ("LIBRARY") above its title — on that page only; the shared page-header component is not changed; (2) waiting and error tray menus show the reason line, its one action, then the normal items (Start recording, Open recordings folder, Settings…, Quit), leaving out whichever is already the action; (3) Meet auto-start is an Off | On button pair, not a slider; (4) on Windows, the "Can't save to the Desktop" and "Meeting audio is silent" texts point to "Windows Settings › Privacy" (macOS keeps "System Settings"). Copy the preview's added wording (Connect dialog "Recorder key for <computer name>", "Your keys", "Done"; More ▾ items "Names (JSONL)", "recording.json"; key detail line "created <date> · last used <date>"; notification title "Bruha Recorder") as shown in the preview.

**Rendered mock — tray menu per state** (first line is a disabled title item):
- Idle:
  ```
  Bruha Recorder — ready
  ─────────────
  Start recording
  Meet auto-start: On ✓        (or "Meet auto-start: Off")
  ─────────────
  Open recordings folder
  Settings…
  Quit
  ```
- Setup not finished (before consent): title `Bruha Recorder — finish setup`; items `Finish setup…` (opens the consent window), `Quit`. Start recording is disabled.
- Recording (meet, 12:04 elapsed):
  ```
  ● Recording 12:04 — Weekly sync
  Speaker names: from captions ✓    (or "Speaker names: turn on captions in Meet")
  ─────────────
  Pause
  Stop and save
  ─────────────
  Open recordings folder
  Settings…
  Quit (stops and saves)
  ```
- Paused: title `❚❚ Paused 12:04 — Weekly sync`; items `Resume`, `Stop and save`, then the same footer.
- Uploading: title `Uploading 1 of 2 — Weekly sync (14 MB of 29 MB)`; items `Start recording` (enabled), `Open recordings folder`, `Settings…`, `Quit`.
- Waiting (title item, reason item, action):
  - `Upload waiting — Weekly sync` / `Set the bruhaOS address in Settings` / `Settings…`
  - `Upload waiting — Weekly sync` / `Add a recorder key in Settings` / `Settings…`
- Error (title item, reason item, action):
  - `⚠ Upload failed — Weekly sync` / `No connection. Retrying at 14:52.` / `Retry upload`
  - `⚠ Upload failed — Weekly sync` / `Key not accepted — replace it in Settings` / `Settings…`
  - `⚠ Upload failed — Weekly sync` / `Daily upload limit reached — use Retry upload tomorrow` / `Retry upload`
  - `⚠ Upload failed — Weekly sync` / `A file was moved or deleted` / `Open recordings folder`
  - `Not uploaded — Weekly sync` / `Deleted on bruhaOS — not uploaded again` / `Open recordings folder` (informational; the Desktop copy stays)
  - `⚠ Can't save to the Desktop` / `Allow Desktop access in System Settings › Privacy & Security › Files and Folders` / `Open logs folder`
  - `⚠ Meeting audio is silent` / `Allow System Audio Recording in System Settings.` / `Open logs folder`
  - `⚠ Meet detection not working` / `Use Start recording.`
- Tray icon: idle = outline mic; recording = red-dot badge (the one place colour means "live"); paused = pause bars; uploading = up-arrow badge; waiting/error = warning badge.

**Notifications:** Start: "Recording started — tell the people in the call." Start refused before setup: "Finish setup first." Start refused (Desktop write failed): "Couldn't save to the Desktop. Recording did not start." Stop: "Saved to Desktop › Meeting Recordings › 2026-12-01 14.30 Weekly sync. Uploading…" Auto-stop after Chrome closed: "Chrome closed — recording stopped and saved." Done: "Uploaded to bruhaOS Recordings." Failure: "Upload failed. Your files are safe on the Desktop. Retrying." Silence (once per recording): "Meeting audio is silent — check System Audio Recording permission."

**Extension badge:** while a Meet call is open and the app does not answer (`app_not_running` or port closed): badge text `OFF`, tooltip "Bruha Recorder isn't running — this call is not being recorded". Cleared when the app answers or the call ends.

**Desktop folder (literal):**
```
~/Desktop/Meeting Recordings/2026-12-01 14.30 Weekly sync/
  2026-12-01 14.30 Weekly sync - mic.ogg
  2026-12-01 14.30 Weekly sync - meeting.ogg
  2026-12-01 14.30 Weekly sync - speakers.vtt
  2026-12-01 14.30 Weekly sync - speakers.jsonl
  2026-12-01 14.30 Weekly sync - recording.json
```
Past 40 MiB: `… - mic part 2.ogg`. No caption events (manual recording, captions off): neither `.vtt` nor `.jsonl` is written; `recording.json` says `speaker_source: none`.

**Consent window (first run):** heading "Before you record"; paragraph per D4 lean; required checkbox "I will tell participants before recording"; toggle "Start recording automatically when I join a Google Meet call" (off); optional fields "bruhaOS address" and "Recorder key"; primary button "Continue" (disabled until the checkbox is ticked, with the reason shown under it).

**Settings window:** bruhaOS address (empty by default, placeholder "Ask your admin for the address", helper line "Recordings wait on this computer until this is set"), recorder key (masked, "Replace"), Meet auto-start toggle, "Upload after recording" toggle (on), Chrome extension status ("Connected" / "Not connected — load the extension, then reopen Chrome"), Save.

**Recordings page (`/recordings`) — states:**
- List: PageHead "Recordings" + muted line "Meeting audio your team recorded. Download a track to transcribe it."; right-aligned action "Connect a computer". Rows newest first: title (hero) / line 2 `Mon 1 Dec · 14:30 · 52 min · Nayu`; right side buttons `Mic 12.4 MB`, `Meeting 12.6 MB`, `Names (VTT)`, `More ▾` (JSONL, recording.json); ⋮ menu with Delete (owner/admin only). A recording still uploading (< 24 h) shows "Uploading…" in place of the buttons; one older than 24 h or with a `failed` file shows "Upload incomplete" (muted) and only the ⋮ menu. Footer "Older recordings →" when there are more.
- Empty: EmptyState "No recordings yet" + "Install the Bruha Recorder on your computer and connect it with a recorder key." + button "Connect a computer".
- Error: "Recordings could not load. Try again." + reload link.
- Unauthorised: non-staff never reach the page (the os layout's existing `requireStaff` redirect); the download route answers 401/403 text.
- Connect a computer dialog: field "This computer's name" (e.g. "Nayu's MacBook"), Create; after create: the key once in a mono field + Copy + "You won't see this key again."; your active keys with Revoke.
- Delete dialog: "Delete "Weekly sync"? The audio and names files are removed from bruhaOS. Copies on the recorder's Desktop are not affected." Buttons Cancel / Delete.

**Reading order:** title → when / how long / who → downloads. "Uploading…" / "Upload incomplete" sit in the download slot of their own row, never above the list.
**Visibility rules:** Delete only for owner/admin; uploading/incomplete rows have no download buttons; a missing file kind (no captions → no VTT/JSONL) has no button and line 2 adds "no speaker names".
**State-change reflow:** Delete → confirm dialog naming the recording → Cancel closes it with nothing changed; Delete removes the row and the gap closes; nothing else moves. Creating a key swaps the form for the key panel inside the dialog; the key list below updates; Revoke removes that key row; closing returns focus to "Connect a computer". Tray: Pause/Resume swap in place; Stop replaces Recording items with Idle items and the title shows Uploading.
**Progress & liveness:** recording — tray title updates elapsed `mm:ss` every second (monotonic); upload — title shows `n of m` files and MB, updated per MB; terminal lines "Uploaded to bruhaOS Recordings." / "Upload failed …". `recorder-cli` prints `[mic] 00:05 1.2 MB` per second on a TTY, one plain line per second when piped, then `saved <path>`; `recorder-cli upload` prints one line per file and a final `ready <recordingId>` or `failed <reason>`.

---

## Design Context

**Target audience:** Bruha staff on laptops in Google Meet calls with clients; transcribers on the same team.
**Use case:** record a call without thinking about it; later find and download the right track.
**Aesthetic direction:** quiet utility that reads as part of bruhaOS (D9 lean).
**Existing UI:** bruhaOS os Drive page (`drive/page.tsx`, `DriveFileRow.tsx`, `library.module.css`), `PageColumn`, `PageHead`, shared `EmptyState`/`Button`.
**Design record:** `bruhaOS/web/DESIGN.md` exists — tokens apply (its sidebar list and phone More sheet gain the new row). Recorder app: no DESIGN.md yet — Task 13 establishes `DESIGN.md` at the recorder repo root, inheriting bruhaOS tokens.
**Library:** `node ~/.claude/reference/ui-library/_tools/find.mjs file list download table --surface app` (2026-12-01) → `paceui/file-manager-1` (paid — ideas only: per-file download actions), `astryx/table` (MIT — ideas only); the build reuses the repo's own `DriveFileRow` pattern (reuse before build); refs: none opened — no new page composition (existing os pattern).
**Style answer:** not given — D9 at the PLAN gate. Recordings page: not needed — it follows the existing bruhaOS DESIGN.md and the Drive page pattern.

## Visual Specification

See `bruhaOS/web/DESIGN.md` — all tokens apply to the Recordings page and (D9 lean) to the recorder window. Recorder window: 420×560 px, single column, 24 px padding, spacing from the DESIGN.md scale, one primary button.

**Component States (Recordings page):**
- Download button: default, hover, focus-visible ring, active press; disabled n/a; loading n/a (303 redirect); error = route text page.
- Connect dialog Create: default, hover, focus, active, disabled (empty name), loading (pending, label kept, `aria-busy`; a second click sends nothing), error (inline under field: "Give this computer a name." / "Sign in again to create a key."), success (key panel).
- Revoke: default/hover/focus/active, loading (pending), error (inline "Could not revoke. Try again."), success (key row removed).
- Delete: default/hover/focus/active, loading (pending), error (toast "Could not delete. Try again."), success (row removed).
- Data-fetch states: RSC page — loading = existing `os/(app)/loading.tsx`; error = the error UI above; empty = EmptyState above. No client query, so no `.data.` reads.

**Responsive:** bruhaOS breakpoints from DESIGN.md. At 375 px a row stacks: title, line 2, then download buttons wrapping as ≥ 44 px chips; ⋮ stays top-right.

## Visual Review

**Project manifest:** `web/playwright/ui-review.os-staff.json` (non-admin staff) and `web/playwright/ui-review.os.json` (admin), run per the os-staff `testAccountNote` copy procedure.
**Auth:** devBypass `DEV_AUTH_BYPASS_STAFF`.
**Consistency criteria:** the approved preview canvas is the reference; rows match the Drive page's row rhythm; download buttons fit one line at 1440.
**Preview-only states:** `recordings-empty` (the seeded stack always has rows; covered by `recordings.test.ts` render test), `recordings-error` (needs a DB outage).
**Interactions & expected outcomes:** (re-run `web/playwright/recordingsSeed.mjs` before each exercise round — delete-own and revoke-key change seeded rows)
- open-connect-dialog → key dialog visible.
- connect-name-empty (empty-required) → inline name error visible, no key shown.
- revoke-key → the seeded staff2 key leaves the list (key list empty). Runs before create-key-double-submit (amended 2026-12-02: the dialog content is not mounted while closed, so a count delta has no baseline, and two keys would leave two Revoke buttons).
- create-key-double-submit (double-submit) → one secret shown, exactly one key in the list.
- download-mic → download route answers 303.
- delete-cancel → dialog closes, row count unchanged.
- delete-own (staff2's seeded recording) → row count drops by one. The follow-up "download of the deleted file returns 404" is asserted in Task 18 step 4 (the exercise tier cannot address a row that is gone).
**Non-prod target:** local Supabase stack `127.0.0.1:55322` (os-staff manifest), seeded by `web/playwright/recordingsSeed.mjs` (2 recordings — one owned by `staff2@example.test`, marked `data-owner="self"` in its row for staff2 — objects in the local bucket, and one recorder key for staff2).

```ui-review
{
  "states": [
    { "name": "recordings-list", "route": "/recordings", "viewports": [375, 1440], "steps": [ { "waitFor": "[data-testid=\"recording-row\"]" } ] },
    { "name": "connect-dialog", "route": "/recordings", "viewports": [1440], "steps": [ { "click": "[data-testid=\"recordings-connect\"]" }, { "waitFor": "[data-testid=\"recorder-key-dialog\"]" } ] },
    { "name": "recordings-empty", "route": "/recordings", "note": "preview-only: seeded stack always has rows" },
    { "name": "recordings-error", "route": "/recordings", "note": "preview-only: needs a DB outage" }
  ],
  "previewOnly": ["recordings-empty", "recordings-error"],
  "interactions": [
    { "name": "open-connect-dialog", "route": "/recordings", "steps": [ { "click": "[data-testid=\"recordings-connect\"]" } ], "expect": [ { "visible": "[data-testid=\"recorder-key-dialog\"]" } ] },
    { "name": "connect-name-empty", "route": "/recordings", "edgeCase": "empty-required", "steps": [ { "click": "[data-testid=\"recordings-connect\"]" }, { "click": "[data-testid=\"recorder-key-create\"]" } ], "expect": [ { "visible": "[data-testid=\"recorder-key-name-error\"]" }, { "hidden": "[data-testid=\"recorder-key-secret\"]" } ] },
    { "name": "revoke-key", "route": "/recordings", "steps": [ { "click": "[data-testid=\"recordings-connect\"]" }, { "click": "[data-testid=\"recorder-key-revoke\"]" } ], "expect": [ { "count": ["[data-testid=\"recorder-key-item\"]", 0] } ] },
    { "name": "create-key-double-submit", "route": "/recordings", "edgeCase": "double-submit", "steps": [ { "click": "[data-testid=\"recordings-connect\"]" }, { "fill": ["[data-testid=\"recorder-key-name\"]", "E2E laptop"] }, { "doubleClick": "[data-testid=\"recorder-key-create\"]" } ], "expect": [ { "count": ["[data-testid=\"recorder-key-secret\"]", 1] }, { "count": ["[data-testid=\"recorder-key-item\"]", 1] } ] },
    { "name": "download-mic", "route": "/recordings", "steps": [ { "click": "[data-testid=\"download-mic\"]" } ], "expect": [ { "response": { "urlPattern": "/recording-files/[^/]+/[^/]+$", "status": 303 } } ] },
    { "name": "delete-cancel", "route": "/recordings", "steps": [ { "click": "[data-testid=\"recording-menu\"][data-owner=\"self\"]" }, { "click": "[data-testid=\"recording-delete\"]" }, { "click": "[data-testid=\"delete-cancel\"]" } ], "expect": [ { "hidden": "[data-testid=\"delete-dialog\"]" }, { "countDelta": ["[data-testid=\"recording-row\"]", 0] } ] },
    { "name": "delete-own", "route": "/recordings", "steps": [ { "click": "[data-testid=\"recording-menu\"][data-owner=\"self\"]" }, { "click": "[data-testid=\"recording-delete\"]" }, { "click": "[data-testid=\"delete-confirm\"]" } ], "expect": [ { "countDelta": ["[data-testid=\"recording-row\"]", -1] } ] }
  ]
}
```

---

## Wire-Tracing

| Field | Source | Hops | Sink | Status |
|-------|--------|------|------|--------|
| meeting title | Meet DOM (meeting name / `document.title`, else meet code) | `parse/title.ts` → `content.ts` → `background.ts` (`title`) → `native-host` stdin → local socket → `ipc.rs` → `engine.rs` → `state.rs` `TitleChanged` / `ActiveMeets.title` → `naming.rs` | Desktop folder name, `recording.json.title`, upload body `title` → `recordings.title` → page row | ✅ hops named in Tasks 2, 3, 7, 9, 13–16 |
| call start/end | Meet DOM (`call_end` control present/absent), tab close/navigate, host connection close | `parse/callState.ts` → `content.ts` → `background.ts` (`call_started`/`call_ended`, `tabs.onRemoved`/`onUpdated`; re-announce on reconnect) → host → socket → `ipc.rs` → `state.rs` `MeetStarted`/`MeetEnded`; socket close → `liveness.rs` (30 s grace) → `MeetEnded` | capture start/stop in `engine.rs` | ✅ auto-start gated by `meetAutoStart` + consent |
| speaker name (+ caption text if D13 B) | Meet captions region | `parse/captions.ts` → `content.ts` (one `speaker_changed` per change, one `caption_block` per finished block) → `background.ts` → host → socket → `ipc.rs` → `state::accept_speaker_event` (Recording state only, message session = bound session) → `clock.elapsed_ms(receipt)` | `sidecar.rs` → `speakers.jsonl`, `speakers.vtt` (not written at 0 events) | ✅ |
| clientRecordingId (UUID v4) | `engine.rs` at Start | `manifest.rs` → `upload.rs` queue item → POST body `clientRecordingId` | `recordings.client_recording_id` (unique with owner) | ✅ |
| file sizeBytes | fs metadata after Stop | `upload::create_body` (skips 0-byte files) `files[].sizeBytes` → `recordingOps` → `recording_files.size_bytes` | confirm compares `readHead().totalBytes` (`storage.ts:92`) | ✅ |
| recorder key | Recordings page Create (shown once) | user paste → settings/consent window → `keystore.rs` → `upload::WorkerSettings.key` → `Authorization: Bearer` | `recordings/auth.ts` → `hashRecorderKey` → `recorder_keys.key_hash` → owner | ✅ |
| owner staff_email | `recorder_keys.staff_email` | `authorizeRecorderKey` → `recordingOps` | `recordings.staff_email` → page "who" via `staffNameMap` + `firstName` | ✅ |
| storage path | server-built `<recordingId>/<fileId>` | `recordingOps` → `createUpload(path, RECORDINGS_BUCKET)` | Storage object; download route `signedDownload(path, 60, filename, RECORDINGS_BUCKET)`; delete → `remove` (or `removal_pending`) | ✅ |
| bruhaOS server URL | Settings window (unset by default) or CLI `--server` | `Settings.server_url` → `upload::WorkerSettings.server_url` → `upload::http_client()` (`.localhost` → 127.0.0.1) → `<server>/api/recordings…` | every create/confirm/complete request | ✅ unset → queue waits (Task 16) |
| manual-start title | `state::ActiveMeets::latest_title()` | `engine.rs` `manual_start` → `Event::ManualStart { title }` → `naming.rs` | folder name, manifest, upload body | ✅ fallback "Meeting" |
| consent flag | consent window → `ack_consent` | `Settings.consent_acknowledged` → `state::Settings.consent_acknowledged` | `state::step` refuses starts before consent | ✅ |
| extension ID | `extension/manifest.json` `key` | `native-host/install.rs` → `allowed_origins: ["chrome-extension://<id>/"]` | Chrome allows `connectNative` | ✅ ID computed in Task 14 |

Format transformations: title → filename-safe string (`naming.rs`, trailing dots stripped); monotonic ms → VTT `HH:MM:SS.mmm`; local wall time → `YYYY-MM-DD HH.MM` (dot, not colon, for Windows) and ISO-8601 with offset in manifest/API; audio blocks → 48 kHz samples at `captured_at` position (`align.rs`).
Multi-source check: `title` has two sources (Meet DOM; manual start = latest open-session title or "Meeting") — both strings through one sanitizer. `MeetEnded` has two sources (extension `call_ended`; liveness timeout) — same event, `auto_stops{reason}` counter distinguishes them.
Files-Touched reconciliation: every file in this table is in Files Touched.
Construction-site audit: no existing type is widened. `rg -l -F 'audit_log_action' web/src web/test-pg` (bruha-main worktree, 2026-12-01) → `web/src/app/(crm)/os/api/mcp/_lib/danger.test.ts` (mock error string at :120, unaffected), `web/test-pg/seedGuard.pg.test.ts` (constraint-presence query at :66, unaffected). Nav consumer sweep runs in Task 9 (`rg -n 'DRIVE_HREF' web/src`).

---

## Change Simulation

**Approach: the lean set (D1–D13 = A).**

Traced execution path (bruhaOS upload):
- Desktop `POST <os origin>/api/recordings` (external path; the client never sends `/os/...`, which `hosts.ts:34,167` fences) → host rewrite to internal `/os/api/recordings` (file `web/src/app/(crm)/os/api/recordings/route.ts`; MCP precedent) → `proxy()` adds request id + security headers, no auth gate on these routes (`proxy.ts:110-151` read) → `route.ts` POST → `recordingsEnabled` → `authorizeRecorderKey(headers, deps)` (new; mirrors `authorizeStaffKey` minus the IP list) → `hit("os-rec:<keyId>")` → zod parse → `createRecordingFor(owner, req, input)` → sweep (≤ 100 rows: abandoned `pending` → `failed` + remove; `removal_pending` → remove) → transaction inserts `recordings` + `recording_files` (pending), or on repeat: resets `failed` → `pending`, `readHead` each non-ready object → per file `createUpload(path, RECORDINGS_BUCKET)` (`storage.ts:46` takes a bucket id) → 201/200.
- Desktop PUT bytes to `signedUrl` → `POST <os origin>/api/recordings/{id}/files/{fileId}/confirm` (internal `os/api/recordings/[id]/files/[fileId]/confirm/route.ts`) → `readHead(path, RECORDINGS_BUCKET)` (`storage.ts:56`) → size compare → `ready`, or `failed` + `remove` + 409 → `POST <os origin>/api/recordings/{id}/complete` → all ready → `recordings.status = 'ready'`.
- Page: `/recordings` RSC → `requireStaff()` → `listRecordings({before})` → `RecordingRow` → link `/recording-files/<id>/<fileId>` (internal `os/recording-files/[id]/[fileId]/route.ts`, same pattern as `os/team-files/[id]/route.ts`) → `resolveStaffForRequest()` → `recordingFileById` → `signedDownload(path, 60, filename, RECORDINGS_BUCKET)` → 303.
Dependencies verified: `createUpload`, `readHead`, `signedDownload`, `remove` accept a bucket id (read); `hit` from `shared/db/rateLimit` (used by `team-files/[id]/route.ts`); `generateSecretToken`, `sha256Hex` from `shared/domain/token` (used by `mcp/staffKey.ts:1`); `signedInWithin` at `staff.ts:179` (returns `true` under the dev bypass, `:183`); `actLimit`, `isRecord`, `RequestMeta` from `opsShared` (used by `mcpKeyOps.ts:8`).
Importer regression check:
- Existing files changed: `bucket.ts` (adds `RECORDINGS_BUCKET` + `recordingsBucketConfig()`; existing exports untouched) — importers `storage.ts`, `libraryOps.ts`, `bucket.test.ts`, the team-files route; contract unchanged. `bucket-config.mjs` gains a branch for `meeting-recordings`; team-files and default branches unchanged. `local-stack.sh` adds one `ensure_bucket` call. `links.ts` + `OsShell.tsx` add constants / nav row. `schema.prisma`, `schema.pg.test.ts`, `DESIGN.md` append-only.
- Contract violations: none found.
Simulation results:
- ✅ Bearer route reachable without a session at the external path (MCP precedent; A4).
- ✅ Bytes never pass through bruhaOS.
- ✅ The download route lives in `os/recording-files/…`, so `recordings` exists as a segment only once (the page under `os/(app)/recordings`).
- ⚠️ `bucket-config.mjs:23-24` maps every non-`team-files` id to the client-upload limits and MIME list. Addressed: Task 5 step 5 adds an explicit branch.
- ⚠️ `listUnder()` hardcodes `DEAL_FILES_BUCKET` (`storage.ts:166`). Recordings never call it (delete and sweep use known paths from rows). No change.
- ⚠️ `team_files` keeps a size CHECK equal to its bucket limit (`0005_bookmarks_team_files.sql:37`). `recording_files.size_bytes` CHECK equals the bucket limit (52428800). Addressed in Task 5. A 0-byte sidecar would violate it — addressed by never producing or sending 0-byte files (Tasks 3, 16).
- ⚠️ `createUpload` has no upsert (A13) — a retry after a wrong-size upload would be refused. Addressed: confirm removes the object and marks `failed`; repeat create re-checks with `readHead` and mints a fresh URL (Task 7).
Persistence-contract: new tables only; written values: `size_bytes` 1..52428800, `kind` in `mic|meeting|speakers_vtt|speakers_jsonl|manifest`, `part` 1..20, `status` in `pending|ready|failed|removal_pending|removed`, `source` `meet|manual`, `duration_ms` ≥ 0, `title` 1..200 after trim. Each enforced by a CHECK in Task 5; test-pg inserts a violating row per CHECK.
Data-volume budget: see header field.
Failure-visibility: route errors log `[recordings] …` at error level; Storage signing failure → 503 + log (pattern from `libraryOps.ts:93-96`); delete's remove failure → log + `removal_pending`.
Data-fetch resilience: RSC, no client `.data.` reads → Task 9 runs `rg '\.data\.' "web/src/app/(crm)/os/(app)/recordings"` and expects exit 1.
Desktop side: greenfield, self-contained except the bruhaOS API contract (above) and Chrome's native messaging contract (A11).

---

## Plan-time evidence

| Item | Command | Result (2026-12-01) |
|---|---|---|
| PC3 toolchain | `command -v rustc cargo rustup node pnpm ffmpeg ffprobe google-chrome pactl pw-cli pkg-config` (script in tmp, deleted) and `command -v docker supabase psql` | rustc, cargo, rustup, pactl, pw-cli MISSING; node, pnpm, ffmpeg, ffprobe, google-chrome, pkg-config, docker, supabase, psql present; `DISPLAY` unset; `Linux 6.18.58.1-microsoft-standard-WSL2` |
| crate versions/licences | `curl https://crates.io/api/v1/crates/<name>` per crate | as listed in Tech Stack / Prior Art |
| bruhaOS migrations on main | `ls web/db/migrations` (bruha-main worktree) | last file `0030_mcp_keys.sql` |
| #1172 overlap | `git -C /Users/nayu/code/bruhaOS diff --name-only main...worktree-spoke-1172-client-hub` | overlaps this plan on `web/DESIGN.md`, `web/prisma/schema.prisma`, `web/test-pg/schema.pg.test.ts` |
| local Storage cap | `grep -n file_size_limit web/supabase/config.toml` | `49:file_size_limit = "500MiB"` |
| os staff manifest | `head -c 1500 web/playwright/ui-review.os-staff.json` | `auth.strategy: "devBypass"`, `DEV_AUTH_BYPASS_STAFF: staff2@example.test`, baseURL `http://os.localhost:3201` |
| /os fence | `grep -n "FENCE_RE =" web/src/shared/hosts.ts` | `34:const FENCE_RE = /^\/(brew|os|hub)(\/|$)/i;` (`decideRoute` → `notFound` at :167) |
| dev bypass rule | `grep -n "export function devBypassEmail" -B12 -A14 web/src/shared/auth/devBypass.ts` | bypass needs the variable set, not production, host ending `.localhost`, Supabase URL on the local stack |
| ui-review block valid | `node tmp/spec-check.mjs <this plan>` (calls `extractSpec` from `~/.claude/skills/ui-visual-review/scripts/lib/spec.mjs`; script deleted after) | `OK 4 states, 7 interactions` (re-run after the bob round-1 revision) |

---

## Task 1: Feasibility spike and toolchain

**Repo / branch:** `bruha-meeting-recorder` / `worktree-spoke-1175-meeting-recorder`
**Purpose:** Prove the risky pieces build and behave on PC3 before anything depends on them: Rust toolchain, libopus encode → valid Ogg/Opus, local socket round trip, Tauri Linux build deps, key storage choice, crate advisories.
**Preconditions:** repo has only the init commit; PC3 state per Plan-time evidence.
**Files:**
- Create: `.gitignore` — ignores `target/`, `node_modules/`, `tmp/`, `dist/`
- Create (scratch, deleted at task end): `tmp/spike/`
- Modify: `docs/plans/2026-12-01-meeting-recorder.md` — add `### Spike results` under this task
**Interfaces:**
- Consumes: none
- Produces: `### Spike results` facts used by Tasks 2, 11–14: known-good Opus/Ogg header layout, keystore decision (`keyring` or 0600 file), missing apt packages (if any)
**Steps:**
- [ ] 1. Install rustup user-level: download `rustup-init` into `tmp/spike/` (pipe-to-shell is blocked by `bash-protocols`) and run it with `-y --no-modify-path`. Record `rustc --version`.
- [ ] 2. Run `pkg-config --exists webkit2gtk-4.1 ayatana-appindicator3-0.1 libpulse librsvg-2.0` per package and `command -v cmake cc`; record yes/no each. If `cmake` or `cc` is missing → return `BLOCKED: apt_packages` with the exact `sudo apt-get install -y …` line now. If only Tauri/Pulse libs are missing → record the line, continue steps 3–7, and return BLOCKED at the end.
- [ ] 3. Scratch crate: encode 5 s of a 440 Hz sine (48 kHz mono f32) with `opus` 0.4.0 at 32 kbps into Ogg pages with `ogg` 0.9.2 (OpusHead + OpusTags per RFC 7845). Run `ffprobe -v error -show_entries stream=codec_name,sample_rate,channels:format=duration -of json <file>` → expect `opus`, 1 channel, duration 4.9–5.1 s; `ffmpeg -v error -i <file> -f null -` exits 0.
- [ ] 4. Copy the file truncated to 60% of its bytes; `ffmpeg -v error -i <truncated> -f null -` — record whether it decodes up to the cut (crash-safety evidence).
- [ ] 5. `interprocess` local socket: a two-thread scratch program sends 100 JSON lines and receives 100 acks; record the count and time.
- [ ] 6. `keyring`: `curl -s https://crates.io/api/v1/crates/keyring` → record licence/version/date; try store/read on PC3 (headless WSL likely has no Secret Service → expect failure). Decision: if it is permissive and maintained, use it on macOS/Windows with a 0600-file fallback when no backend exists; else 0600 file everywhere. Record the decision.
- [ ] 7. `cargo install cargo-audit`; run `cargo audit` on a scratch lockfile containing every Tech Stack crate, including `reqwest` 0.13.5 with the features named in Tech Stack. Record the advisories. Any critical/high → BLOCKED.
- [ ] 8. Write `### Spike results` (step, command, output excerpt, verdict) into this plan under Task 1. Delete `tmp/spike/` by exact path. Commit `.gitignore` + the plan.
**Verification:**
- [ ] proof: integration — steps 3–4 `ffprobe`/`ffmpeg` outputs pasted: codec opus, 1 channel, 4.9–5.1 s.
- [ ] proof: integration — step 5 shows 100/100 round trips.
- [ ] proof: manual-procedure — `### Spike results` lists every step with output; `git show --stat HEAD` lists `.gitignore` and the plan.
**Postconditions:** Rust works on PC3 (or BLOCKED with the package list); the Opus/Ogg approach is proven; the keystore decision is recorded.

### Spike results

Run 2026-12-02 on PC3 (WSL2, Linux 6.18). Scratch in `tmp/spike/` (deleted at task end). No sudo used.

**Step 1: rustup.** `rustup-init -y --no-modify-path --profile minimal` (downloaded from static.rust-lang.org into `tmp/spike/`). Output: `stable-x86_64-unknown-linux-gnu installed - rustc 1.100.1 (20ddd0171 2026-11-25)`; `cargo 1.100.1 (3acc79c0c 2026-11-05)`. Binaries at `~/.cargo/bin/` (not on PATH; call by absolute path). Verdict: A1 true.

**Step 2: build deps.** `pkg-config --exists <pkg>` per package: `webkit2gtk-4.1` NO, `ayatana-appindicator3-0.1` NO, `libpulse` NO, `librsvg-2.0` NO. `command -v`: `cmake` yes (`/usr/bin/cmake`), `cc` yes (`/usr/bin/cc`), `pkg-config` yes. Verdict: A2 false for the Tauri/Pulse dev libs (cmake and cc present, so the Opus build is unaffected, see step 3). PC3 has no passwordless sudo, so the install is the operator's. Opera approved amendment (2026-12-02): record, continue, do not return BLOCKED for it. Line escalated to the hub/operator:
`sudo apt-get update && sudo apt-get install -y libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libpulse-dev libxdo-dev libssl-dev pulseaudio pulseaudio-utils`
Until it is applied, Tasks that compile Tauri (`app/src-tauri`) or `libpulse-binding` on PC3 cannot build here; `recorder-core`, the CLI, the aligner and the extension are unaffected.

**Step 3: Opus 32 kbps to Ogg.** Scratch crate with `opus =0.4.0` + `ogg =0.9.2` (release build, 9.9 s). Encoder: 48 kHz mono, `Application::Audio`, `Bitrate::Bits(32000)`, 960-sample (20 ms) frames, 5 s 440 Hz sine, last frame zero-padded. Headers per RFC 7845: `OpusHead` = `"OpusHead"` + version 1 + channels 1 + pre-skip u16 LE + input rate u32 LE (48000) + gain i16 0 + mapping family 0 (19 bytes), written alone with `EndPage` and granule 0; `OpusTags` = `"OpusTags"` + vendor length u32 LE + vendor + comment count u32 LE 0, alone with `EndPage` and granule 0. Audio: one packet per frame, granule = samples written + pre-skip (pre-skip 312 from `Encoder::get_lookahead()`), `EndPage` every 50 packets (1 s per page), `EndStream` on the last. Output: `wrote sine.ogg: pre_skip=312 frames=250 samples=240000`, 20873 bytes (about 4.2 kB/s, consistent with 32 kbps).
`ffprobe -v error -show_entries stream=codec_name,sample_rate,channels:format=duration -of json sine.ogg` →
`"codec_name": "opus", "sample_rate": "48000", "channels": 1`, `"duration": "5.006500"` (4.9 to 5.1 s: PASS; the 6.5 ms over 5 s is the 312-sample pre-skip that ffprobe counts in the container duration).
`ffmpeg -v error -i sine.ogg -f null -` → no output, exit 0.
Verdict: PASS. Facts for Task 2/11: (a) `opus` 0.4.0 links `opusic-sys` 0.7.9, which builds libopus from source with cmake + cc (no system libopus needed); the plan text "via `audiopus_sys`" is wrong, the build requirement (cmake + cc) is unchanged. (b) A 1 s page cadence is what makes step 4 work. (c) Granule position must include pre-skip.

**Step 4: crash safety.** `head -c 12523 sine.ogg > sine-trunc.ogg` (60% of 20873). `ffmpeg -v error -i sine-trunc.ogg -f null -` → no output, exit 0. `ffprobe format=duration` → `2.006500`. Decoder log: `Duration: 00:00:02.01 ... audio:187KiB`. Verdict: a file cut mid-write decodes cleanly up to the last complete page (2 s of the 5 s file; the third 1 s page was incomplete). Loss on a crash is bounded by the page length (1 s). Keep `EndPage` flushes about every 1 s in the real writer.

**Step 5: `interprocess` local socket.** `interprocess =2.4.11`, `GenericNamespaced` name (abstract socket on Linux), `ListenerOptions::create_sync`, server thread accepts one connection and acks each JSON line, client thread sends 100 lines and reads 100 acks. Output: `sent=100 acks=100 server_received=100 elapsed_ms=5.42`. Verdict: PASS, 100/100 round trips. Only the Linux abstract-socket path was exercised; the macOS and Windows name mapping is UNVERIFIED on PC3. Note for Task 14: check `GenericNamespaced::is_supported()` at runtime and fall back to `GenericFilePath` in the app data dir where it is false, and keep the name stable.

**Step 6: `keyring`.** crates.io API: `keyring` 4.2.0, released 2026-08-29, licence `MIT OR Apache-2.0`, 44.9 M downloads, repo `open-source-cooperative/keyring-rs`, not yanked; maintained (4.1.4 to 4.2.0 within 2026-07-06 to 2026-08-29). Version 4 is a thin wrapper over `keyring-core` plus separate store crates; the default (v1) feature keeps the old `Entry` API. Store/read on PC3 (`Entry::new("bruha-spike-1175", "recorder-key")`) → `keyring Entry::new FAILED: NoDefaultStore` (headless WSL, no Secret Service/D-Bus: expected). Decision: **use `keyring` on macOS and Windows with a 0600 file fallback when no backend exists (always on Linux without a Secret Service, which includes PC3).** Prefer `keyring-core` + `apple-native-keyring-store` + `windows-native-keyring-store` (per-target dependencies) over the `keyring` v1 feature, so the Linux build does not pull `zbus`/`secret-service` for a path that falls back to the file anyway. The fallback file lives in the app config dir, mode 0600, created with that mode (not chmod after write), holds only the recorder key.

**Step 7: advisories.** `cargo install cargo-audit --locked` → cargo-audit 0.23.0 (1 m 10 s; this build also compiled `reqwest` 0.13.5 from source with its own TLS features). Scratch lockfile with every Tech Stack crate pinned exactly (`tauri` 2.13.0 + `tray-icon`, `tauri-plugin-single-instance` 2.5.5, `tauri-plugin-notification` 2.8.1, `cpal` 0.18.2, `cidre` 0.30.1, `libpulse-binding` 2.30.1, `opus` 0.4.0, `ogg` 0.9.2, `rubato` 5.1.0, `interprocess` 2.4.11, `dirs` 7.0.0, `reqwest` 0.13.5, `keyring` 4.2.0): 554 packages locked. First attempt failed: **`reqwest` 0.13.5 has no feature `rustls`** (`help: available features: ... blocking, json, rustls, rustls-no-provider, native-tls ...`). The lockfile resolved with `features = ["blocking", "rustls", "json"]`. `cargo audit --file Cargo.lock` against 1594 advisories (RustSec DB fetched 2026-12-02): **0 vulnerabilities, 0 critical/high.** 4 warnings, all "unmaintained", no fixed upgrade exists:
- `chrono` 0.4.45, RUSTSEC-2026-0543 (target-gated, not in the Linux dependency tree; reached on another OS target)
- `zbus_names` 4.3.5, RUSTSEC-2026-0371
- `zvariant` 5.15.1, RUSTSEC-2026-0370
- `zvariant_derive` 5.15.1, RUSTSEC-2026-0372

`cargo tree -i zvariant` shows the zbus 5 family comes in through `tauri-plugin-notification` 2.8.1 and `tauri-plugin-single-instance` 2.5.5 (and `keyring`'s Secret Service store), so dropping `keyring`'s Linux store does not remove them. Verdict: no BLOCKED. Unmaintained-only warnings are accepted and listed here; Task 19's `cargo audit` release-checklist step should expect these four IDs.

**Plan corrections found (for Opera, as PLAN_AMENDMENTs in the completion return):** (1) Tech Stack line 26: `reqwest` features must be `blocking`, `rustls`, `json` (not `rustls`); Task 16 affected. (2) Native Modules line 92: `opus` links `opusic-sys`, not `audiopus_sys`. (3) Task 1 step 6 decision recorded above (per-target store crates, file fallback on Linux).

**Verdicts by step:** 1 PASS · 2 deps missing (line recorded, amended no-BLOCK) · 3 PASS · 4 PASS · 5 PASS · 6 decided · 7 PASS (0 vulnerabilities).

## Task 2: Recorder core walking skeleton — encoder, naming, manifest, synthetic CLI

**Repo / branch:** `bruha-meeting-recorder` / `worktree-spoke-1175-meeting-recorder`
**Purpose:** First runnable slice: `recorder-cli record --synthetic 5 --out <dir> --title "Weekly sync"` writes the Desktop-style folder with two valid Ogg/Opus tracks and `recording.json`.
**Preconditions:** Task 1 succeeded (Rust + opus build).
**Files:**
- Create: `Cargo.toml` (workspace members `crates/*`, `app/src-tauri`)
- Create: `package.json`, `pnpm-workspace.yaml` (`app`, `extension`), `biome.json`
- Create: `crates/recorder-core/Cargo.toml`, `crates/recorder-core/src/lib.rs`, `crates/recorder-core/src/naming.rs`, `crates/recorder-core/src/encoder.rs`, `crates/recorder-core/src/manifest.rs`
- Create: `crates/recorder-core/tests/encoder_ffprobe.rs`
- Create: `crates/recorder-cli/Cargo.toml`, `crates/recorder-cli/src/main.rs`
**Interfaces:**
- Consumes: Task 1 spike results (Ogg header layout)
- Produces:
  - `naming::folder_name(start: chrono::DateTime<chrono::FixedOffset>, title: &str) -> String` → `"2026-12-01 14.30 Weekly sync"`
  - `naming::sanitize_title(raw: &str, fallback: &str) -> String` (strips `<>:"/\|?*` and control chars, collapses spaces, trims, strips trailing dots and spaces (Windows), max 80 chars, fallback when empty)
  - `naming::unique_dir(parent: &Path, name: &str) -> PathBuf` (appends ` (2)`, ` (3)` on collision)
  - `naming::track_file(base: &str, kind: TrackKind, part: u32) -> String` → `"<base> - mic.ogg"`; part ≥ 2 → `"<base> - mic part 2.ogg"`; `TrackKind = Mic | Meeting`
  - `encoder::OggOpusWriter::create(path: &Path, opts: EncoderOpts) -> Result<Self>`; `.write(samples: &[f32]) -> Result<()>`; `.finish() -> Result<FinishedFile>`; `FinishedFile { path: PathBuf, bytes: u64, duration_ms: u64 }`; `EncoderOpts { sample_rate: 48000, bitrate: 32000, flush_ms: 1000, part_cap_bytes: 41943040 }`
  - `encoder::PartRoller::new(dir: &Path, base: &str, kind: TrackKind, opts: EncoderOpts)`; `.write(&[f32])`; `.finish() -> Result<Vec<FinishedFile>>`
  - `manifest::RecordingManifest { schema_version: u32 (1), client_recording_id: Uuid, title: String, source: Source, meet_session: Option<String>, started_at: String, ended_at: Option<String>, duration_ms: u64, pauses: Vec<Pause>, tracks: Vec<TrackEntry>, speaker_source: SpeakerSource, warnings: Vec<String>, status: ManifestStatus }`; `Source = Meet | Manual`; `ManifestStatus = Recording | Complete | Interrupted`; `SpeakerSource = Captions | None`; `manifest::write_atomic(path: &Path, m: &RecordingManifest) -> Result<()>`
  - CLI: `recorder-cli record --synthetic <secs> --out <dir> [--title <t>]`
**Steps:**
- [ ] 1. Failing table tests for `naming` (plain title; title with `:/?*`; empty → fallback; 200-char title → 80; `"Q4 plan..."` → `"Q4 plan"`; collision → ` (2)`; formatting from a fixed `+08:00` offset). `cargo test -p recorder-core naming` → FAIL; implement; PASS.
- [ ] 2. Failing tests for `encoder`: synthetic 2 s sine → file exists, `duration_ms` 1950–2050; a `PartRoller` with `part_cap_bytes = 4096` over 3 s produces ≥ 2 parts. Implement (OpusHead/OpusTags pages, granule positions in 48 kHz samples, a page flush at least every `flush_ms`, EOS page on finish).
- [ ] 3. `tests/encoder_ffprobe.rs`: write a 3 s file under `target/`, run `ffprobe`, assert `opus`, 1 channel, 2.9–3.1 s. When `ffprobe` is absent, print `SKIPPED: ffprobe not found` (PC3 has it).
- [ ] 4. Manifest: written at start with `Recording`, rewritten atomically at finish with `Complete`; serde round-trip test.
- [ ] 5. CLI `record --synthetic`: two synthetic sources (mic 440 Hz, meeting 660 Hz) → two tracks + manifest in `unique_dir(out, folder_name(now, title))`; prints `[mic] 00:01 …` per second on a TTY, plain lines when piped, then `saved <dir>`.
- [ ] 6. Commit.
**Verification:**
- [ ] proof: unit — `cargo test -p recorder-core` passes; reported tests ≥ 10.
- [ ] proof: integration — `cargo run -p recorder-cli -- record --synthetic 5 --out target/demo --title "Weekly sync: Q4/plan"` → `ls target/demo/` shows one folder starting `2026-` and ending `Weekly sync Q4plan`; `ffprobe` on both `.ogg` → opus, 1 ch, 4.9–5.1 s; `recording.json` contains `"status":"Complete"` and 2 tracks.
- [ ] proof: integration — `cargo run -p recorder-cli -- record --synthetic 2 --out target/demo | cat` prints plain lines (no `\r`); last line starts `saved `.
**Postconditions:** a runnable CLI produces the exact Desktop folder shape the Output Artifact shows, with valid audio.

## Task 3: Clock, state machine, pause/resume, sidecar writers

**Repo / branch:** `bruha-meeting-recorder` / `worktree-spoke-1175-meeting-recorder`
**Purpose:** Pure logic for start/pause/resume/stop from Meet and manual sources, the consent gate, and the speaker sidecar files. Depends on decision: D13 (lean A — names only).
**Preconditions:** Task 2 committed.
**Files:**
- Create: `crates/recorder-core/src/clock.rs`, `crates/recorder-core/src/state.rs`, `crates/recorder-core/src/sidecar.rs`, `crates/recorder-core/src/messages.rs`
- Modify: `crates/recorder-core/src/lib.rs`, `crates/recorder-cli/src/main.rs` (adds `--pause-at <s> --resume-at <s>` and `--events <jsonl>`)
**Interfaces:**
- Consumes: `encoder::PartRoller`, `manifest::RecordingManifest`, `manifest::write_atomic` (Task 2)
- Produces:
  - `clock::RecordingClock::start(now: Instant) -> Self`; `.pause(now: Instant)`; `.resume(now: Instant)`; `.elapsed_ms(now: Instant) -> u64` (excludes paused time); `.pauses() -> Vec<Pause>`
  - `state::State = Idle | Recording { session: Session } | Paused { session: Session } | Stopping { session: Session }`; `Session { client_recording_id: Uuid, source: Source, meet_session: Option<String>, title: String }`; `state::Event = ManualStart { title: String } | MeetStarted { meet_session: String, title: String } | MeetEnded { meet_session: String } | Pause | Resume | Stop | TitleChanged { meet_session: String, title: String }`; `state::step(state: &State, event: Event, settings: &Settings) -> (State, Vec<Effect>)`; `Effect = StartCapture | PauseCapture | ResumeCapture | StopAndSave | Notify(NotifyKind) | Ignore(Reason) | BindSession(String)`; `NotifyKind` includes `Started`, `SecondCallIgnored`, `FinishSetup`; `Reason` includes `ConsentMissing`, `AutoStartOff`, `AlreadyRecording`, `AlreadyBound`; `state::Settings { meet_auto_start: bool, consent_acknowledged: bool }`. `Session.meet_session` is the **bound** Meet session: for a Meet-started recording it is that call; for a manual recording it is chosen by `ActiveMeets::bind_for_manual` at Start (may be `None`).
  - `state::ActiveMeets` (open meeting sessions as the extension reports them): `.started(meet_session: &str, title: Option<&str>, at: Instant)` (idempotent for a known session), `.title(meet_session: &str, title: &str, at: Instant)`, `.ended(meet_session: &str)`, `.latest_title() -> Option<String>` (title most recently reported by any open session), `.bind_for_manual() -> (Option<String>, Option<String>)` → (session, warning): exactly one open session → that one, no warning; several → the most recently started + warning `"several Meet calls open; speaker names taken from <code>"`; none → `(None, None)`
  - `state::accept_speaker_event(state: &State, msg_session: &str) -> bool` — true only when `state` is `Recording` (not Paused, Stopping or Idle) and `msg_session` equals the session's bound `meet_session`
  - `messages::ExtensionMessage { v: u8, kind: MsgKind, meet_session: String, title: Option<String>, name: Option<String>, text: Option<String>, duration_ms: Option<u32>, at: i64 }` (serde `deny_unknown_fields`); `MsgKind = CallStarted | CallEnded | SpeakerChanged | CaptionBlock | Title | DetectorHealth` (no `ActiveSpeaker` — nothing produces it); `messages::parse_line(line: &str) -> Result<ExtensionMessage, MsgError>` (max 65536 bytes, `v == 1`; under D13 A a non-null `text` is dropped and counted, never stored)
  - `sidecar::SpeakerLog::create(dir: &Path, base: &str) -> Self`; `.speaker_changed(t_ms: u64, name: &str)`; `.caption_block(t_end_ms: u64, duration_ms: u32, name: &str, text: Option<&str>)`; `.finish() -> Result<Option<SpeakerFiles>>` — **`None` and no files written when no event was pushed**; otherwise `<base> - speakers.jsonl` (`{t_ms,kind:"speaker_changed",name}` and `{t_start_ms,t_end_ms,kind:"caption_block",name}` lines) and `<base> - speakers.vtt` (one cue per caption block, `HH:MM:SS.mmm --> …`, payload `<v Name>Name</v>` under D13 A); the `.vtt` is written only when ≥ 1 caption block exists
**Steps:**
- [ ] 1. TDD `clock` with injected instants: start 0, pause at 10 s, resume at 25 s → elapsed at 40 s = 25000 ms.
- [ ] 2. TDD `state::step` table:
  - ManualStart with `consent_acknowledged=false` → Idle + Ignore(ConsentMissing) + Notify(FinishSetup); MeetStarted with `consent_acknowledged=false` (auto-start on) → same.
  - ManualStart in Idle (consented) → Recording + StartCapture + Notify(Started).
  - MeetStarted with `meet_auto_start=false` → Idle + Ignore(AutoStartOff); with true → Recording(meet).
  - MeetStarted for a different session while Recording → Ignore(AlreadyRecording) + Notify(SecondCallIgnored).
  - MeetStarted for the **already-bound** session (a re-announce after reconnect) → Ignore(AlreadyBound), no notification.
  - MeetStarted during a manual recording whose `meet_session` is `None` → `BindSession(code)`, no capture change, no notification.
  - MeetEnded matching the bound session while Recording or Paused, for a Meet-sourced recording → StopAndSave; for another session → Ignore; during a manual recording → Ignore (manual recordings stop only manually).
  - Pause/Resume/Stop transitions; Stop in Idle → Ignore; TitleChanged updates the session title only for the matching session.
- [ ] 3. TDD `ActiveMeets` and `accept_speaker_event`: `bind_for_manual` with 0 / 1 / 2 open sessions (2 → most recent + warning); `started` twice for one session keeps one entry; `latest_title` returns the newest reported title among open sessions and `None` after all have ended; `accept_speaker_event` is true only in Recording with a matching session, false in Paused, Stopping, Idle and for another session's events. Sidecar times are `clock.elapsed_ms(receipt)`, so events never land inside a paused span.
- [ ] 4. TDD `messages::parse_line`: each valid kind; `active_speaker` kind → error; unknown field → error; `v: 2` → error; 70 KiB line → error; missing `meet_session` → error; a `caption_block` with `text` → parsed, text dropped (D13 A).
- [ ] 5. TDD `sidecar`: two speaker changes + three caption blocks → JSONL 5 lines, VTT 3 cues with correct timestamps and `<v Name>Name</v>` payloads; speaker changes only → JSONL written, no VTT; **zero events → `finish()` returns `None` and neither file exists**; manifest `speaker_source` follows (`Captions` / `None`).
- [ ] 6. CLI synthetic: `--pause-at 2 --resume-at 4` on a 6 s run → each track 3.9–4.1 s; `--events <jsonl>` writes sidecars; no `--events` → no sidecar files.
- [ ] 7. Commit.
**Verification:**
- [ ] proof: unit — `cargo test -p recorder-core` passes; reported tests increase by ≥ 32 over Task 2's count (state table ≥ 13 cases, `ActiveMeets`/`accept_speaker_event` ≥ 9 cases, sidecar ≥ 4).
- [ ] proof: integration — paused synthetic run: `ffprobe` duration 3.9–4.1 s on both tracks; with `--events` the `.vtt` starts with `WEBVTT` and has 3 cues; without `--events`, `ls <dir>` shows no `speakers.*` file.
**Postconditions:** the whole recording lifecycle, consent gate and sidecar rules are pure, tested logic; the app only wires it to I/O.

## Task 4: Preview file for the tray UI and Recordings page

**Repo / branch:** `bruha-meeting-recorder` / none (file in git-ignored `tmp/`)
**Visual review:** n/a — task changes no rendered surface
**Purpose:** Produce the preview the user approves before any UI is built (UI Preview Gate). Depends on decision: D9 (lean A).
**Preconditions:** PLAN gate passed; D9 answered or lean accepted.
**Files:**
- Create: `tmp/preview/recorder-preview.html` (self-contained; tokens copied from `bruhaOS/web/DESIGN.md`)
**Interfaces:**
- Consumes: Output Artifact states; bruhaOS DESIGN.md tokens
- Produces: the preview file path; the main session/hub publishes it as a Design canvas and writes `Preview canvas: <link>` in Output Artifact
**Steps:**
- [ ] 1. Boards: tray menu in every Output Artifact state (setup, idle, recording, paused, uploading, waiting ×2, each error), macOS-style and Windows-style side by side; notifications; extension `OFF` badge; consent window; settings window; Desktop folder listing; Recordings page list at 1440 and 375 (including an "Uploading…" and an "Upload incomplete" row), empty, error, Connect dialog (form, key shown, key list with Revoke), delete confirm.
- [ ] 2. A note at the top quotes the dispatch GOAL line verbatim; a second note lists D4, D9, D13 and D3 (viewers) as the forks to react to.
- [ ] 3. Screenshot each board at target size with the ui-visual-review Playwright install (`/Users/nayu/.claude/skills/ui-visual-review/scripts/node_modules/playwright/index.mjs`) into `tmp/preview/shots/`; look at each; fix defects (no dead half in the page column at 1024×768 and 1440×900).
- [ ] 4. Return a note to the main session: "publish tmp/preview/recorder-preview.html as a Design canvas, then hold Tasks 9 and 13 for the user's go".
**Verification:**
- [ ] proof: manual-procedure — `ls tmp/preview/shots/*.png | wc -l` ≥ 20 and each was read.
**Postconditions:** a preview exists; Tasks 9 and 13 wait for the user's explicit go on it.

## Task 5: bruhaOS migration for recordings and recorder keys

**Repo / branch:** `bruhaOS` / new worktree: `git -C /Users/nayu/code/bruhaOS worktree add -b feat/1175-recordings /Users/nayu/code/bruhaOS/.claude/worktrees/1175-recordings main` (Depends on decision: D8 lean `main`)
**Purpose:** Schema for keys, recordings and their files; the local bucket.
**Preconditions:** `pnpm install` in the new worktree; env files copied per the repo's SETUP doc (locate with `rg -l 'test:pg' -g 'SETUP.md'`); local stack starts.
**Files:**
- Create: `web/db/migrations/00NN_meeting_recordings.sql`, `web/db/rollback/00NN_down.sql`, `web/db/verify/00NN_verify.sql`
- Create: `web/src/shared/domain/recordings.ts` (constants only here: `MAX_RECORDING_FILE_BYTES = 52428800`, `RECORDING_MIME_TYPES`, `RECORDING_FILE_KINDS`, `RECORDING_FILE_STATUSES`)
- Create: `web/test-pg/recordings.pg.test.ts`
- Modify: `web/prisma/schema.prisma` (append 3 models), `web/test-pg/schema.pg.test.ts` (TABLES += `recorder_keys`, `recordings`, `recording_files`), `web/src/shared/storage/bucket.ts`, `web/src/shared/storage/bucket.test.ts`, `web/scripts/bucket-config.mjs`, `web/scripts/local-stack.sh`
**Interfaces:**
- Consumes: none
- Produces:
  - `bruha.recorder_keys(id uuid pk default gen_random_uuid(), staff_email text not null fk staff_allowlist(email), name text 1..60, key_hash text ^[0-9a-f]{64}$ unique, key_prefix text len 12, created_by text, created_at timestamptz default now(), last_used_at timestamptz, revoked_at timestamptz, revoked_by text)`; grants: select, insert; update(name, last_used_at, revoked_at, revoked_by)
  - `bruha.recordings(id uuid pk, staff_email text not null fk, client_recording_id uuid not null, title text 1..200, source text in ('meet','manual'), meet_code text null ≤ 64, started_at timestamptz not null, ended_at timestamptz not null, duration_ms bigint ≥ 0, status text in ('uploading','ready') default 'uploading', created_at, deleted_at, deleted_by)`; unique `(staff_email, client_recording_id)`; index `recordings_live_idx (started_at desc, id desc) where deleted_at is null`; grants: select, insert; update(status, deleted_at, deleted_by)
  - `bruha.recording_files(id uuid pk, recording_id uuid not null fk recordings(id), kind text in ('mic','meeting','speakers_vtt','speakers_jsonl','manifest'), part int 1..20, filename text 1..255, content_type text in ('audio/ogg','text/vtt','application/x-ndjson','application/json'), size_bytes bigint 1..52428800, storage_path text unique, status text in ('pending','ready','failed','removal_pending','removed') default 'pending', created_at)`; unique `(recording_id, kind, part)`; partial index `recording_files_sweep_idx (status, created_at) where status in ('pending','removal_pending')`; grants: select, insert; update(status)
  - audit actions += `recorder_key_created`, `recorder_key_revoked`, `recording_deleted` (every value already in the newest CHECK on `main` and on #1172 kept)
  - RLS `bruha_app_all` on all three; revoke all from anon, authenticated, public; bruha_app has no DELETE on any of them
  - `bucket.ts`: `export const RECORDINGS_BUCKET = "meeting-recordings"`; `export function recordingsBucketConfig()` → `{ id: "meeting-recordings", name: "meeting-recordings", public: false, file_size_limit: 52428800, allowed_mime_types: ["audio/ogg","text/vtt","application/x-ndjson","application/json"] }` (values from `domain/recordings.ts`)
**Steps:**
- [ ] 1. `ls web/db/migrations/` in the new worktree and `git -C /Users/nayu/code/bruhaOS ls-tree --name-only worktree-spoke-1172-client-hub web/db/migrations/`; take the next number above both (expected 0032). Ignore `00NN` in this plan.
- [ ] 2. Read the newest audit CHECK list on both branches before writing: `rg -n "audit_log_action" web/db/migrations` in the new worktree, and `git -C /Users/nayu/code/bruhaOS grep -n "audit_log_action" worktree-spoke-1172-client-hub -- web/db/migrations`. Take the union of the newest list on each branch, add the three new values, and record both outputs in the completion. If #1172 added values, a merge-order note goes into the migration header ("apply after 0031; includes 0031's audit values").
- [ ] 3. Write the migration in the 0030 shape (header comment with apply order, `lock_timeout 3s`, `statement_timeout 30s`, one transaction, `not valid` + `validate`). Rollback drops the three tables and restores the previous list. Verify file: `to_regclass` per table; `pg_get_constraintdef` per CHECK; `has_table_privilege('bruha_app', '<table>', 'DELETE')` = false per table.
- [ ] 4. Echo the local `DATABASE_URL` host/db (expect `127.0.0.1:55322`), then apply the migration twice and run verify. The second apply must print no errors.
- [ ] 5. `bucket-config.mjs`: add an explicit `meeting-recordings` branch reading limit/MIME from `src/shared/domain/recordings.ts` (Node strips types on import, as the file's header says). `local-stack.sh`: add `ensure_bucket "$api_url" "$key" "meeting-recordings"` beside the two existing calls (anchor: `ensure_bucket "$api_url" "$key" "$TEAM_BUCKET"`).
- [ ] 6. `bucket.test.ts`: assert `recordingsBucketConfig()` shape. `recordings.pg.test.ts`: each CHECK rejects a bad row (title 201 chars; size 0; size 52428801; kind `video`; part 21; status `deleted`; duplicate `(staff_email, client_recording_id)`); bruha_app DELETE is denied.
- [ ] 7. Append Prisma models; `pnpm exec prisma generate`.
- [ ] 8. Commit on `feat/1175-recordings`.
**Verification:**
- [ ] proof: integration — verify SQL output pasted: 3 tables, constraints listed, DELETE privilege false ×3; second apply clean.
- [ ] proof: integration — `pnpm test:pg -- recordings schema` passes; reported test count includes ≥ 8 tests from `recordings.pg.test.ts`.
- [ ] proof: unit — `pnpm test -- bucket` passes.
- [ ] proof: integration — `bash web/scripts/local-stack.sh` output names `meeting-recordings`; a GET of `<local api>/storage/v1/bucket/meeting-recordings` with the local service key → `file_size_limit` 52428800.
**Affected Tests:**
- `web/test-pg/schema.pg.test.ts` — TABLES length (modified, verify pass)
- `web/test-pg/seedGuard.pg.test.ts` — constraint presence (run, verify pass)
- `web/src/shared/storage/bucket.test.ts` — modified (verify pass)
**Postconditions:** schema exists locally; prod apply is a deferred hub action (completion says "applied locally; prod not applied").

## Task 6: bruhaOS recorder keys and device auth

**Repo / branch:** `bruhaOS` / `feat/1175-recordings`
**Purpose:** Create/revoke per-staff recorder keys and authorize device requests by key. Depends on decision: D3 (uploader A).
**Preconditions:** Task 5 applied locally.
**Files:**
- Create: `web/src/shared/domain/recorderKey.ts`, `web/src/shared/domain/recorderKey.test.ts`
- Create: `web/src/shared/db/recorderKeys.ts`
- Create: `web/src/shared/recordings/auth.ts`, `web/src/shared/recordings/auth.test.ts`
- Create: `web/src/app/(crm)/os/(app)/recordingOps.ts`, `web/src/app/(crm)/os/(app)/recordingOps.test.ts`
- Modify: `web/test-pg/recordings.pg.test.ts`
**Interfaces:**
- Consumes: `generateSecretToken`, `sha256Hex` (`@/shared/domain/token`); `actLimit`, `isRecord`, `RequestMeta` (`os/(app)/opsShared`); `StaffIdentity`, `AllowlistEntry` (`@/shared/auth/staff`); `hit` (`@/shared/db/rateLimit`)
- Produces:
  - `generateRecorderKey(): string` (`bos_rec_` + 43 base64url); `isRecorderKeyShape(key: string): boolean`; `hashRecorderKey(key: string): string`; `recorderKeyPrefix(key: string): string`
  - `createRecorderKey(input: { actor: string; name: string; keyHash: string; keyPrefix: string; requestId: string }): Promise<{ status: "ok"; id: string } | { status: "limit_reached" }>` (max 10 active per staff; audit row in the same transaction); `revokeRecorderKey(input: { actor: string; id: string; requestId: string }): Promise<{ status: "ok" } | { status: "not_found" }>` (owner only; audit row); `listRecorderKeys(staffEmail: string): Promise<RecorderKeySummary[]>`; `findActiveRecorderKey(keyHash: string): Promise<ActiveRecorderKey | null>` where `ActiveRecorderKey = { keyId: string; entry: AllowlistEntry }` (updates `last_used_at` at most once per minute)
  - `authorizeRecorderKey(headers: { get(name: string): string | null }, deps: { findRecorderKey(hash: string): Promise<ActiveRecorderKey | null> }): Promise<{ ok: true; keyId: string; owner: AllowlistEntry } | { ok: false; status: 401 }>`; `recordingsEnabled(env: Record<string, string | undefined>): boolean` (`RECORDINGS_UPLOADS !== "0"`)
  - `createRecorderKeyFor(staff: StaffIdentity, request: RequestMeta, input: unknown, opts: { recentSignIn: boolean })` → `{ status: "ok"; key: string; id: string } | { status: "reauth_required" } | { status: "invalid" } | { status: "limit_reached" } | rate-limit outcome`; `revokeRecorderKeyFor(staff: StaffIdentity, request: RequestMeta, id: unknown)`
**Steps:**
- [ ] 1. The sign-in freshness helper is `signedInWithin` in `web/src/shared/auth/staff.ts:179` (read 2026-12-01 on `main`; returns `true` under the dev bypass, line 183). Confirm the export with `rg -n "export const signedInWithin" web/src/shared/auth/staff.ts` and find `SIGN_IN_FRESH_SECONDS` with `rg -n "SIGN_IN_FRESH_SECONDS =" web/src`; Task 9's actions import both.
- [ ] 2. TDD `recorderKey.ts` (shape regex, prefix length 12, hash = sha256 hex of the key).
- [ ] 3. TDD `auth.ts` with fake deps: no header → 401; non-Bearer → 401; wrong shape → 401 without calling deps; unknown hash → 401; inactive owner → 401; good → ok. One uniform 401 (`{"error":"unauthorized"}`). Logs never carry the key or hash, only the first 8 chars of the key id.
- [ ] 4. Data layer SQL with the owner predicate in every `where`; `recordingOps` key functions follow `mcpKeyOps.createMcpKeyFor`'s order (reauth first, then rate limit, then parse).
- [ ] 5. test-pg: create → find by hash → revoke → find null; staff A cannot revoke staff B's key; 11th active key → `limit_reached`; audit rows for create and revoke.
- [ ] 6. Commit.
**Verification:**
- [ ] proof: unit — `pnpm test -- recorderKey recordings/auth recordingOps` passes; ≥ 12 new tests in the reported count.
- [ ] proof: integration — `pnpm test:pg -- recordings` passes.
**Postconditions:** keys can be made and checked; nothing exposes them yet.

## Task 7: bruhaOS upload API routes

**Repo / branch:** `bruhaOS` / `feat/1175-recordings`
**Purpose:** The device-facing contract: create recording + signed URLs, confirm each file, complete; the sweep that keeps Storage and rows in step.
**Preconditions:** Task 6 committed.
**Files:**
- Modify: `web/src/shared/domain/recordings.ts` (zod input schema)
- Create: `web/src/shared/domain/recordings.test.ts`
- Create: `web/src/shared/db/recordings.ts`
- Modify: `web/src/app/(crm)/os/(app)/recordingOps.ts`, `web/src/app/(crm)/os/(app)/recordingOps.test.ts`
- Create: `web/src/app/(crm)/os/api/recordings/route.ts`, `web/src/app/(crm)/os/api/recordings/route.test.ts`
- Create: `web/src/app/(crm)/os/api/recordings/[id]/files/[fileId]/confirm/route.ts`
- Create: `web/src/app/(crm)/os/api/recordings/[id]/complete/route.ts`
- Create: `web/src/app/(crm)/os/api/recordings/[id]/routes.test.ts`
- Modify: `web/test-pg/recordings.pg.test.ts`
- Modify: `web/.env.example` (only if `ls web/.env.example` shows it exists: add `# RECORDINGS_UPLOADS=0 turns device uploads off`)
**Interfaces:**
- Consumes: `authorizeRecorderKey`, `recordingsEnabled`, `findActiveRecorderKey` (Task 6); `createUpload`, `readHead`, `remove` (`@/shared/storage/storage`); `RECORDINGS_BUCKET`, `MAX_RECORDING_FILE_BYTES`, `RECORDING_MIME_TYPES`, `RECORDING_FILE_KINDS` (Task 5); `hit`
- Produces (HTTP JSON, every response `Cache-Control: no-store`). **Device-facing paths are external os-origin paths**; the internal file path is given in brackets and is never what a client sends (`hosts.ts:34,167` fence `/os`):
  - `POST <os origin>/api/recordings` [file `web/src/app/(crm)/os/api/recordings/route.ts`] body `CreateRecordingInput = { clientRecordingId: uuid; title: string (1..200); source: "meet" | "manual"; meetCode?: string (≤ 64); startedAt: ISO-8601 with offset; endedAt: ISO-8601 with offset; durationMs: int ≥ 0; files: Array<{ kind; part: 1..20; filename: 1..255; sizeBytes: 1..52428800; contentType }> (1..45 items, unique (kind, part)) }` → `201 { recordingId, uploads: Array<{ fileId, kind, part, signedUrl }> }` (only files not `ready`). Same `clientRecordingId` again → `200` same shape: every file in status `failed` is reset to `pending`; every non-ready file's object is checked with `readHead` first — present at the declared size → marked `ready`, no URL; present at another size → removed, then a fresh URL. So a laptop offline for more than 24 h, whose files the sweep marked `failed`, can still finish, and a wrong-size upload is retried through a fresh URL (A13). **A recording whose `deleted_at` is set answers `410 { error: "deleted" }`. On create this check runs right after the `(staff_email, client_recording_id)` lookup and before any reset, `readHead` or URL minting, so no file status changes and no URL is issued.** Errors `400 { error: "invalid", field }`, `401 { error: "unauthorized" }`, `429 { error: "rate_limited" }` + `Retry-After`, `413 { error: "over_budget" }`, `503 { error: "disabled" | "storage_unavailable" }`
  - `POST <os origin>/api/recordings/{id}/files/{fileId}/confirm` [file `os/api/recordings/[id]/files/[fileId]/confirm/route.ts`] → `200 { status: "ready" }` | `404 { error: "not_found" }` | `409 { error: "missing" }` | `409 { error: "size_mismatch" }` (file marked `failed`, object removed first) | `410 { error: "deleted" }` (recording soft-deleted; checked before `readHead`, no status change; before answering, the route calls `remove([path], RECORDINGS_BUCKET)` once, best effort and logged on failure, so an object a late PUT wrote back through a URL minted before the delete is removed — idempotent, no status change) | `401` | `503`
  - `POST <os origin>/api/recordings/{id}/complete` [file `os/api/recordings/[id]/complete/route.ts`] → `200 { status: "ready" }` | `409 { error: "incomplete", missing: string[] }` | `410 { error: "deleted" }` | `404` | `401`
  - `db/recordings.ts`: `createRecording(owner: string, input: CreateRecordingInput, requestId: string)` → `{ status: "created" | "existing"; recording; files } | { status: "deleted" }` (`deleted` when the existing row has `deleted_at` set; nothing else runs); `resetFailedFiles(owner: string, recordingId: string): Promise<number>`; `recordingFileForOwner(owner: string, id: string, fileId: string)`; `markFileReady(fileId: string)`; `markFileFailed(fileId: string)`; `completeRecording(owner: string, id: string)`; `sweepAbandonedRecordingFiles(olderThanHours: number, limit: number): Promise<string[]>`; `removalPendingPaths(limit: number): Promise<string[]>`; `markFilesRemoved(paths: string[])`; `listRecordings(opts: { before?: RecordingsCursor; limit: number }): Promise<{ rows: RecordingListRow[]; nextCursor: string | null }>` (each row carries `rowState: "uploading" | "incomplete" | "ready"` — `incomplete` when status `uploading` and older than 24 h or any file `failed`); `recordingFileById(fileId: string)`; `deleteRecording(input: { actor: string; actorIsAdmin: boolean; id: string; requestId: string })` → `{ status: "ok"; paths: string[] } | { status: "not_found" }` (soft-deletes the recording, sets its files to `removal_pending`, audit row)
**Steps:**
- [ ] 1. TDD the zod schema in `domain/recordings.ts` (every limit above; `startedAt ≤ endedAt`; files unique by (kind, part); `sizeBytes` 0 rejected).
- [ ] 2. Route handlers: `recordingsEnabled(process.env)` → `authorizeRecorderKey` → `hit("os-rec:<keyId>", 60, 60)` → parse → ops. Daily budget 4 GiB per owner (sum of `size_bytes` created in the last 24 h). `createUpload` failure → log `[recordings] signing failed …` + 503 `storage_unavailable`.
- [ ] 3. Create runs the sweep first (≤ 100 rows each, best effort, failures logged and never blocking): files `pending` > 24 h → `failed` + `remove`; files `removal_pending` → `remove` → `removed` on success.
- [ ] 4. Storage path `<recordingId>/<fileId>` built server-side; the input filename is only a download name, sanitized (path separators and control chars stripped).
- [ ] 5. `route.test.ts` / `routes.test.ts` with injected deps: every status above at least once; a key for staff A cannot confirm staff B's file (404); repeat create returns 200 + only non-ready files; confirm size mismatch → 409 + file `failed` + `remove` called; unit case in `recordingOps.test.ts`: a repeat create whose `readHead` finds the object at the declared size marks it `ready` without a URL, and one at a wrong size calls `remove` before minting.
- [ ] 6. test-pg: create twice with the same client id → one row; sweep marks a 25 h-old pending file `failed` and returns its path; **offline-over-24 h case:** create → backdate one file's `created_at` by 25 h → sweep → create again with the same client id → that file is `pending` and appears in `uploads` with a URL, files already `ready` do not appear; `removal_pending` files are returned by `removalPendingPaths` and become `removed` after `markFilesRemoved`; `listRecordings` gives `incomplete` for a 25 h-old uploading recording. **Deleted-recording case (bob R2-B1):** create → `deleteRecording` → repeat create with the same client id → `{ status: "deleted" }`, no URL returned, and every file status equals its pre-call value (snapshot before, compare after); confirm and complete on that recording → `deleted`. Route unit cases in `routes.test.ts`: create/confirm/complete answer 410 `{"error":"deleted"}`, and the create path calls neither `readHead` nor `createUpload`; **confirm on a deleted recording calls `remove` exactly once with that file's storage path and `RECORDINGS_BUCKET`, then answers 410; a rejected `remove` still answers 410 and logs (bob F1).**
- [ ] 7. Commit.
**Verification:**
- [ ] proof: unit — `pnpm test -- recordings` passes; reported count up by ≥ 22.
- [ ] proof: integration — `pnpm test:pg -- recordings` passes.
- [ ] proof: app-level — dev server against the local stack (origin from `web/playwright/ui-review.os.json` `baseURL`): POST `<origin>/api/recordings` with no auth → 401; POST `<origin>/os/api/recordings` → 404 (the fence, A4); with a key made through `createRecorderKey` in a one-off `tmp/` script and a valid body → 201; PUT a 1 KB Ogg (from Task 2's CLI, copied over) to the returned URL → 200; confirm → `{"status":"ready"}`. Commands and outputs pasted.
- [ ] proof: unit — `pnpm typecheck` and `pnpm lint` exit 0.
**Affected Tests:** `web/src/app/(crm)/os/api/mcp/_lib/danger.test.ts` (run, verify pass).
**Postconditions:** a device with a key can upload a recording end-to-end against the local stack; retries after offline periods and wrong sizes have a path.

## Task 8: Security Audit — bruhaOS device auth and upload routes

**task_type:** security-audit
**Repo / branch:** `bruhaOS` / `feat/1175-recordings`
**Purpose:** Scoped sekyu audit of the new bearer-key surface and upload routes before the page builds on them.
**Audits:** `web/src/shared/recordings/auth.ts`, `web/src/shared/domain/recorderKey.ts`, `web/src/shared/domain/recordings.ts`, `web/src/shared/db/recorderKeys.ts`, `web/src/shared/db/recordings.ts`, `web/src/app/(crm)/os/(app)/recordingOps.ts`, `web/src/app/(crm)/os/api/recordings/route.ts`, `web/src/app/(crm)/os/api/recordings/[id]/files/[fileId]/confirm/route.ts`, `web/src/app/(crm)/os/api/recordings/[id]/complete/route.ts`, `web/db/migrations/00NN_meeting_recordings.sql`
**Verification:** SEKYU_COMPLETE received; findings triaged per the severity matrix in `opera-dispatch`. CRITICAL/HIGH block advancement until resolved.
**Postconditions:** no unresolved CRITICAL/HIGH on the device surface.

## Task 9: bruhaOS Recordings page, downloads, delete, Connect a computer

**Repo / branch:** `bruhaOS` / `feat/1175-recordings`
**Purpose:** The staff-only page. Depends on decision: D3 (viewers A). Starts only after the user's go on the Task 4 preview.
**Preconditions:** Tasks 7–8 done; preview approved.
**Files:**
- Create: `web/src/app/(crm)/os/(app)/recordings/page.tsx`, `RecordingRow.tsx`, `ConnectComputer.tsx`, `DeleteRecording.tsx`, `SaveRecordingsView.tsx`, `recordings.module.css`, `recordingsActions.ts`, `recordings.test.ts` (all under `web/src/app/(crm)/os/(app)/recordings/`)
- Create: `web/src/app/(crm)/os/recording-files/[id]/[fileId]/route.ts` (external `/recording-files/{id}/{fileId}`, same group as `os/team-files/[id]/route.ts`)
- Modify: `web/src/app/(crm)/os/(app)/links.ts` (`RECORDINGS_HREF = "/recordings"`, `recordingFileHref(id: string, fileId: string): string` → `/recording-files/${id}/${fileId}`), `web/src/app/(crm)/os/(app)/OsShell.tsx` (nav row beside Drive, lucide `Mic` icon; MAIN_PAGES, SEARCH_PAGES, `isCurrent`, phone More sheet), `web/DESIGN.md` (sidebar list, More sheet, short "Recordings" note)
- Create: `web/playwright/recordingsSeed.mjs`
**Interfaces:**
- Consumes: `listRecordings`, `recordingFileById`, `deleteRecording`, `markFilesRemoved` (Task 7); `createRecorderKeyFor`, `revokeRecorderKeyFor`, `listRecorderKeys` (Task 6); `requireStaff`, `resolveStaffForRequest`, `signedInWithin` (`staff.ts`); `signedDownload`, `remove`; `RECORDINGS_BUCKET`; `PageColumn`, `PageHead`, shared `EmptyState`/`Button`; `savedView.ts` helpers as used in `tracker/SaveTrackerView.tsx`
- Produces: route `/recordings`; route `/recording-files/{id}/{fileId}` → 303 to a 60 s signed link with the download filename | 401 | 403 | 404 (also 404 for files of a deleted recording); server actions `createRecorderKeyAction`, `revokeRecorderKeyAction`, `deleteRecordingAction` in `recordingsActions.ts` (not in `os/actions.ts`); `node web/playwright/recordingsSeed.mjs --contract` → stdout lines `BRUHA_E2E_KEY_A`…`BRUHA_E2E_KEY_E` (D revoked) and `BRUHA_E2E_DELETED_CLIENT_ID`; `--contract-status` → `kind:status` lines for that recording's files (Task 18 consumes both); test ids `recording-row`, `recording-menu` (with `data-owner="self"` on the viewer's own rows), `recording-delete`, `delete-dialog`, `delete-cancel`, `delete-confirm`, `recordings-connect`, `recorder-key-dialog`, `recorder-key-name`, `recorder-key-create`, `recorder-key-name-error`, `recorder-key-secret`, `recorder-key-item`, `recorder-key-revoke`, `download-mic`, `download-meeting`, `download-vtt`
**Steps:**
- [ ] 1. Read `drive/page.tsx`, `DriveFileRow.tsx`, `library.module.css`, `tracker/SaveTrackerView.tsx`, `tracker/SavedTrackerView.tsx`, `team-files/[id]/route.ts`, and `OsShell.tsx` around the anchor `{ label: "Drive", href: DRIVE_HREF }` before writing.
- [ ] 2. Page per Output Artifact (list/empty/error), keyset `?before=` cursor, 50 per page, newest first; uploader by first name (`staffNameMap`, `firstName`); row slot by `rowState`: `uploading` → "Uploading…", `incomplete` → "Upload incomplete" (muted, only the ⋮ menu), `ready` → download buttons.
- [ ] 3. Download route at `os/recording-files/[id]/[fileId]/route.ts`, mirroring `team-files/[id]/route.ts` (session check, `hit("os-rec-dl:<email>", 120, 60)`, only `ready` files of non-deleted recordings, 303).
- [ ] 4. Connect dialog (the repo's modal primitive / native `<dialog>`) with create and revoke; Create is guarded against double submit (pending ref + `aria-busy`, one request); secret shown once with Copy; reauth message on `reauth_required`.
- [ ] 5. Delete (owner/admin) with a confirm dialog naming the recording → `deleteRecording` (rows soft-deleted, files `removal_pending`) → `remove(paths, RECORDINGS_BUCKET)` → `markFilesRemoved(paths)` on success; on failure log `[recordings] remove failed …` and leave `removal_pending` for the create-time sweep → audit row.
- [ ] 6. Saved-first view via `savedView.ts`.
- [ ] 7. `recordings.test.ts`: empty state; row with and without VTT; uploading row has no buttons; incomplete row shows "Upload incomplete"; non-owner non-admin sees no Delete; Create double-click sends one action.
- [ ] 8. Nav sweep: `rg -n "DRIVE_HREF" web/src` — every list containing Drive (main pages, search pages, More sheet, `isCurrent`) gets a Recordings entry, or the completion names why not.
- [ ] 9. `recordingsSeed.mjs`: echoes the DB host and refuses unless it is `127.0.0.1`; resets and creates 2 recordings (one owned by `staff2@example.test`) with objects in the local bucket, and one recorder key for staff2. Its `--contract` mode (for Task 18's contract pass; bob R2-S2) adds the following for `staff2@example.test` and prints them as `KEY=value` lines on stdout:
  - five fresh recorder keys `BRUHA_E2E_KEY_A` … `BRUHA_E2E_KEY_E`, with key D revoked immediately;
  - one recording with a fixed client id, already soft-deleted with its files `removed`, printed as `BRUHA_E2E_DELETED_CLIENT_ID`.
  Its `--contract-status` mode prints only `kind:status` pairs for that deleted recording's files (Task 18 case e compares them before and after). It never prints any other secret. Checked in Task 18 step 5 by running it against the local stack and confirming exactly these six names are printed (`cut -d= -f1`).
- [ ] 10. Visual review per `## Visual Review` (2 rounds; seed re-run before each exercise round); record the first budget measurement in the plan's budget field.
- [ ] 11. Commit.
**Verification:**
- [ ] proof: unit — `pnpm test -- recordings` passes; `pnpm typecheck` and `pnpm lint` exit 0.
- [ ] proof: integration — `rg '\.data\.' "web/src/app/(crm)/os/(app)/recordings"` exits 1.
- [ ] proof: app-level — ui-visual-review shoot + exercise with the os-staff manifest: 7 interactions pass (dialog visible; empty-name error + secret hidden; double-submit → 1 secret, +1 key; revoke → −1 key; download-mic 303; delete-cancel → dialog hidden, 0 row change; delete-own → −1 row); round-2 index path recorded.
- [ ] proof: app-level — signed out: start a second dev server on port 3202 WITHOUT `DEV_AUTH_BYPASS_STAFF` (the bypass signs in every `.localhost` request, `devBypass.ts:27-43`, so a cookie-less request to the bypass server cannot show the 401), then `curl -s -o /dev/null -w '%{http_code}' http://os.localhost:3202/recording-files/<id>/<fileId>` → 401.
- [ ] proof: app-level — budget: the header curl line → 200, < 60 KB, TTFB < 800 ms median of 5.
- [ ] DESIGN.md: `npx @google/design.md lint web/DESIGN.md` exit 0 (if the file is not in that format, record the lint output and the reason it does not apply).
**Affected Tests:**
- `web/src/app/(crm)/os/(app)/searchResults.test.ts` — search pages list (run, verify pass)
- `web/src/app/(crm)/os/(app)/links.social.test.ts` — links module (run, verify pass)
**Postconditions:** staff see and download recordings; keys are made and revoked on this page; deletes never leave objects behind silently.

## Task 10: Security Audit — Recordings page actions and download route

**task_type:** security-audit
**Repo / branch:** `bruhaOS` / `feat/1175-recordings`
**Purpose:** Scoped sekyu audit of the staff-facing surface Task 9 adds: key creation/revocation, delete with Storage removal, the signed-download route, and the seed script that writes to a database.
**Audits:** `web/src/app/(crm)/os/(app)/recordings/recordingsActions.ts`, `web/src/app/(crm)/os/recording-files/[id]/[fileId]/route.ts`, `web/src/app/(crm)/os/(app)/recordings/DeleteRecording.tsx`, `web/src/app/(crm)/os/(app)/recordings/ConnectComputer.tsx`, `web/playwright/recordingsSeed.mjs`
**Verification:** SEKYU_COMPLETE received; findings triaged per the severity matrix in `opera-dispatch`. CRITICAL/HIGH block advancement until resolved.
**Postconditions:** no unresolved CRITICAL/HIGH on the page actions and download route.

## Task 11: Mic capture, Linux system capture, aligner

**Repo / branch:** `bruha-meeting-recorder` / `worktree-spoke-1175-meeting-recorder`
**Purpose:** Real audio sources behind one trait; Linux system audio via the PulseAudio monitor of the default sink; a per-track aligner that keeps each track wall-clock aligned. Depends on decision: D10 (lean A).
**Preconditions:** Task 3 committed; Docker available to `nayu` (E1). No host apt installs.
**Files:**
- Create: `docker/linux-build.Dockerfile`, `scripts/docker-run.sh` (per E1; `cargo test -p capture` and the step-6 loopback run through `scripts/docker-run.sh`)
- Create: `crates/capture/Cargo.toml`, `crates/capture/src/lib.rs`, `crates/capture/src/align.rs`, `crates/capture/src/mic.rs`, `crates/capture/src/linux.rs`, `crates/capture/src/silence.rs`
- Modify: `crates/recorder-cli/src/main.rs` (`record --mic --system --secs N`), `Cargo.toml`
**Interfaces:**
- Consumes: `encoder::PartRoller`, `clock::RecordingClock` (Tasks 2–3)
- Produces: `trait AudioSource { fn start(&mut self, sink: BlockSink) -> Result<()>; fn stop(&mut self) -> Result<()>; fn track(&self) -> TrackKind; }`; `BlockSink` = bounded `crossbeam_channel::Sender<AudioBlock>` (2 s of audio); `AudioBlock { samples: Vec<f32> /* 48 kHz mono */, captured_at: Instant }`; `mic::MicSource::default_device() -> Result<Self>`; `capture::default_system_source() -> Result<Box<dyn AudioSource>>` (cfg per OS); `align::TrackAligner::new(start: Instant)`; `.pause(now: Instant)`; `.resume(now: Instant)`; `.push(block: AudioBlock) -> Vec<f32>` (zeros prepended when the block starts > 20 ms after the expected sample position; overlap > 20 ms trimmed; blocks captured while paused dropped); `.finish(stop: Instant) -> Vec<f32>` (pads silence up to the stop time); `silence::SilenceDetector::new(threshold_dbfs: f32, window_ms: u64)`; `.feed(samples: &[f32]) -> Option<SilenceAlert>` (fires at most once per detector — one per recording); `capture::Counters { overruns: AtomicU64 }`
**Steps:**
- [ ] 1. Mic via cpal default input; downmix to mono; resample to 48 kHz with `rubato`; on stream error reopen the default device once and record a gap in the manifest; a second failure marks the track failed.
- [ ] 2. Linux: libpulse simple record on `<default sink>.monitor` (default sink name from introspection), 48 kHz mono f32.
- [ ] 3. Bounded channel; overflow drops the oldest block and increments `overruns`; the aligner fills the dropped span with silence.
- [ ] 4. TDD `align.rs` with synthetic blocks and injected instants: continuous blocks → output length = elapsed × 48000; **one block dropped mid-stream → same total duration as without the drop** (the gap becomes zeros); a 3 s period with no blocks (idle loopback) → 3 s of zeros at the next block; pause 2 s → paused span excluded; `finish` pads to stop time.
- [ ] 5. TDD `silence.rs` (31 s of zeros → one alert; 62 s of zeros → still one alert; −40 dBFS noise → none) and the downmix/resample helpers with synthetic buffers.
- [ ] 6. Loopback in the Docker image on PC3 (E1; PulseAudio daemon started inside the container): load `module-null-sink`, set it default, play a 660 Hz tone into it, run `recorder-cli record --system --secs 5`; `ffprobe` → 4.9–5.1 s; `ffmpeg -i <file> -af astats -f null -` mean level > −40 dB. If no audio server can run on PC3, write `UNVERIFIED — no PulseAudio on PC3` and keep the unit tests.
- [ ] 7. Commit.
**Verification:**
- [ ] proof: unit — `cargo test -p capture` passes (≥ 11 aligner/silence/resample tests).
- [ ] proof: integration — step 6 commands + outputs pasted, or the UNVERIFIED line.
**Postconditions:** Linux records real system audio (or is marked UNVERIFIED on PC3); mic works where a device exists; tracks stay aligned to the recording clock through drops and idle periods.

## Task 12: macOS and Windows system capture

**Repo / branch:** `bruha-meeting-recorder` / `worktree-spoke-1175-meeting-recorder`
**Purpose:** Build the other two capture paths. Depends on decisions: D7, D10, D11 (leans A).
**Preconditions:** Task 11 committed.
**Files:**
- Create: `crates/capture/src/macos.rs` (`cfg(target_os = "macos")`), `crates/capture/src/windows.rs` (`cfg(target_os = "windows")`)
- Create: `.github/workflows/build.yml` with ONE job, `test` (matrix macos-14, windows-latest, ubuntu-22.04): `cargo test -p recorder-core -p capture` plus `cargo audit`. The `bundle` job is added in Task 14, the task that lands the bundled host. — Depends on decision: D7 (A needs Nayu's yes to create the private repo + push; without it, skip the file and record why)
**Interfaces:**
- Consumes: `AudioSource`, `SilenceDetector`, `TrackAligner` (Task 11)
- Produces: `macos::ProcessTapSource` (global stereo mixdown tap excluding this app's PID → aggregate device → 48 kHz mono f32 blocks with `captured_at`); `windows::LoopbackSource` (cpal WASAPI default output used as input, per A9; fallback to the `wasapi` crate's loopback if cpal refuses; idle periods with no packets are filled by the aligner)
**Steps:**
- [ ] 1. macOS: `cidre` Core Audio tap (`CATapDescription` global, excluding self) → aggregate device containing the tap → IO proc → channel. Needs `NSAudioCaptureUsageDescription` in `app/src-tauri/Info.plist` (created in Task 13). Silence detector wired (A8).
- [ ] 2. Windows: cpal default output device → `build_input_stream` (loopback); fall back to `wasapi` loopback if cpal refuses; record which path works.
- [ ] 3. Compile proof: the CI `test` job (D7 A); without CI, `cargo check --target x86_64-pc-windows-gnu -p capture` in the Docker image (E1; add the target and `gcc-mingw-w64-x86-64` to the image, never to the host) and mark macOS compile UNVERIFIED until the Mac.
- [ ] 4. Smoke on each OS available: `recorder-cli record --system --secs 5` while audio plays (and once with 3 s of silence in the middle → duration still 4.9–5.1 s); otherwise write `UNVERIFIED — no <OS> machine` in the completion.
- [ ] 5. Commit.
**Verification:**
- [ ] proof: integration — CI run URL (or `cargo check` output) showing `capture` compiles for macOS and Windows targets.
- [ ] proof: manual-procedure — per-OS smoke result or the UNVERIFIED line.
**Postconditions:** all three capture paths exist; unverified ones are named.

## Task 13: Tauri tray app, consent, settings, recovery

**Repo / branch:** `bruha-meeting-recorder` / `worktree-spoke-1175-meeting-recorder`
**Purpose:** The app users run. Depends on decisions: D1, D4, D9 (leans A). Starts only after the user's go on the preview.
**Preconditions:** Tasks 3 and 11 committed; preview approved.
**Files:**
- Create: `app/package.json`, `app/index.html`, `app/consent.html`, `app/src/settings.ts`, `app/src/consent.ts`, `app/src/styles.css`
- Create: `app/src-tauri/Cargo.toml`, `app/src-tauri/tauri.conf.json`, `app/src-tauri/Info.plist`, `app/src-tauri/capabilities/default.json`, `app/src-tauri/src/main.rs`, `app/src-tauri/src/engine.rs`, `app/src-tauri/src/tray.rs`, `app/src-tauri/src/recovery.rs`, `app/src-tauri/src/keystore.rs`, `app/src-tauri/src/settings.rs`
- Create: `crates/recorder-core/src/usage.rs`
- Create: `DESIGN.md` (recorder repo root; tokens inherited from bruhaOS per D9 A)
**Interfaces:**
- Consumes: `state::step`, `state::Settings`, `state::ActiveMeets`, `state::accept_speaker_event`, `messages::ExtensionMessage`, `clock`, `encoder`, `sidecar`, `manifest`, `naming` (Tasks 2–3); `AudioSource`, `default_system_source`, `MicSource`, `SilenceDetector`, `TrackAligner` (Tasks 11–12)
- Produces: `engine::Engine::handle(&mut self, event: state::Event) -> Vec<state::Effect>` (returns the effects `state::step` produced, after applying them); `engine::Engine::manual_start(&mut self)` (builds `Event::ManualStart { title }` from `ActiveMeets::latest_title()`, else `"Meeting"`; no text entry); `engine::Engine::meets: state::ActiveMeets` (Task 14 feeds it); `engine::Engine::push_speaker(&mut self, msg: &ExtensionMessage, receipt: Instant)` (writes only when `accept_speaker_event` is true, at `clock.elapsed_ms(receipt)`); `engine::Engine::status(&self) -> TrayStatus` with `TrayStatus { state: StateLabel, elapsed_ms: u64, title: String, upload: Option<UploadProgress>, warning: Option<String> }`; `engine::Engine::on_stopped: Box<dyn Fn(PathBuf /* manifest path */) + Send>` (Task 16 sets it); Tauri commands `get_settings`, `save_settings(settings: Settings)`, `ack_consent()`, `set_key(key: String)`; `Settings { server_url: Option<String> (None — never a prod default; see Flags), meet_auto_start: bool (false), upload_enabled: bool (true), consent_acknowledged: bool (false) }` stored as JSON in the app config dir (atomic write) and mapped to `state::Settings`; `settings::validate_server_url(url: &str) -> Result<Url, UrlError>` (https for any host; http only for `localhost`, `127.0.0.1`, `*.localhost`); `keystore::store_key(key: &str) -> Result<()>`, `keystore::load_key() -> Result<Option<String>>`, `keystore::clear_key() -> Result<()>`; `recovery::scan(root: &Path) -> Vec<RecoveredRecording>`; `recovery::duration_from_ogg(paths: &[PathBuf]) -> Result<u64>` (ms; sum over a track's parts of `(last granule position − pre-skip) × 1000 / 48000`, read from the last page of each part); `usage::Usage::record(&mut self, counter: &str, n: u64)`
**Steps:**
- [ ] 1. Tauri v2 app with single-instance and notification plugins (no autostart plugin); no window on launch except the first-run consent window while `consent_acknowledged` is false. `tauri.conf.json` gets no `externalBin` yet; Task 14 adds it with the host binary it bundles.
- [ ] 2. Tray menu exactly per Output Artifact per state (including setup, waiting and every error line); every action in the menu (A10); title refresh every 1 s while recording.
- [ ] 3. Engine Start sequence, in this order: create the folder (`dirs::desktop_dir()` + `Meeting Recordings` → `unique_dir`) → write manifest `Recording`. If either write fails (e.g. macOS Desktop permission denied), refuse the start: state back to Idle, notification "Couldn't save to the Desktop. Recording did not start.", tray error "⚠ Can't save to the Desktop", error log — capture never starts. Only after both writes succeed: mic + system sources → aligners → encoders. Manual Start calls `manual_start`: the title is the most recently reported Meet title from an open meeting tab, else "Meeting"; the session binds via `ActiveMeets::bind_for_manual` and any warning goes into the manifest. Pause/Resume each rewrite the manifest atomically with the updated `pauses`. Stop → `aligner.finish(stop)` per track, finish encoders, `SpeakerLog::finish` (no files at 0 events), manifest `Complete` → `on_stopped`. Quit while recording → Stop path bounded to 5 s. Silence alert → one notification per recording + manifest warning.
- [ ] 4. Consent window per D4 A (checkbox required; `ack_consent` sets `consent_acknowledged`); settings window per Output Artifact; `Info.plist` with `NSAudioCaptureUsageDescription` = "Bruha Recorder records the meeting audio you hear so it can be saved and transcribed.", `NSMicrophoneUsageDescription` = "Bruha Recorder records your microphone as a separate track." and `NSDesktopFolderUsageDescription` = "Bruha Recorder saves your recordings to the Desktop."
- [ ] 5. Recovery scan on launch, for each manifest with `status: Recording`: `duration_ms` = `duration_from_ogg` of the mic track's parts (the meeting track if the mic track failed); `ended_at` = `started_at` + `duration_ms` + the sum of the recorded pauses (an open pause is closed at its start); write `ended_at`, `duration_ms`, `status: Interrupted` and warning `"recovered after a crash"` atomically; add an EOS page to a part that lacks one; only then call `on_stopped` to enqueue.
- [ ] 6. Keystore per Task 1's decision (amended 2026-12-02 from the spike): per-target deps `keyring-core` + `apple-native-keyring-store` (macOS) + `windows-native-keyring-store` (Windows); Linux and any `NoDefaultStore` → a 0600 file created with that mode. Do not use `keyring`'s v1 default feature (it pulls zbus on Linux).
- [ ] 7. `usage.rs`: 30 daily buckets, atomic `usage.json`, eviction inside `record()`.
- [ ] 8. Establish recorder `DESIGN.md`; `npx @google/design.md lint DESIGN.md`.
- [ ] 9. Rust tests:
  - `engine` with fake sources: start/pause/stop produce files; quit while recording saves; `manual_start` with one open session titled "Weekly sync" → folder ends `Weekly sync`, with none → `Meeting`; Start with an unwritable output root → Idle, no capture started, notification recorded; a manual recording with no speaker events → no `speakers.*` files.
  - `recovery` on a synthetic 6 s recording, truncated mid-page, with one 2 s pause in its manifest: `duration_ms` 3900–4100 and `ended_at − started_at` 5.9–6.1 s.
  - `validate_server_url`: https ok; `http://os.localhost:3201` ok; `http://example.com` refused.
  - `usage`: a 31-day-old bucket is dropped.
- [ ] 10. Commit.
**Verification:**
- [ ] proof: unit — `cargo test --workspace` passes; reported count up by ≥ 18.
- [ ] proof: integration — `pnpm --filter app tauri build --debug` exits 0 in the Docker image on PC3 (E1).
- [ ] proof: app-level — the consent and settings HTML pages served by `pnpm --filter app dev` (Vite) screenshotted at 420×560 with the ui-visual-review Playwright and read; the native tray itself is verified by the operator in Task 20 (PC3 has no display).
- [ ] proof: unit — `npx @google/design.md lint DESIGN.md` exit 0.
**Postconditions:** a runnable tray app records to the Desktop with manual control, refuses to start without consent or a writable Desktop, and recovers interrupted recordings.

## Task 14: Native Messaging host, local socket bridge, liveness, bundling

**Repo / branch:** `bruha-meeting-recorder` / `worktree-spoke-1175-meeting-recorder`
**Purpose:** Let the extension talk to the running app; stop a Meet-started recording when Chrome goes away; bundle the host with the app. Depends on decision: D6 (lean A).
**Preconditions:** Task 13 committed.
**Files:**
- Create: `crates/native-host/Cargo.toml`, `crates/native-host/src/main.rs`, `crates/native-host/src/install.rs`
- Create: `crates/recorder-core/src/liveness.rs`
- Create: `app/src-tauri/src/ipc.rs`
- Create: `scripts/build-host.mjs` (builds `bruha-recorder-host` for the current or given target and copies it to `app/src-tauri/binaries/bruha-recorder-host-<target-triple>[.exe]`)
- Modify: `app/src-tauri/src/main.rs` (start the IPC listener and liveness timer; run `install::ensure_host_manifest` on launch with the host path resolved at runtime)
- Modify: `app/src-tauri/tauri.conf.json` (`bundle.externalBin: ["binaries/bruha-recorder-host"]`; `build.beforeBuildCommand` runs `node ../scripts/build-host.mjs`)
- Modify: `.gitignore` (adds `app/src-tauri/binaries/`)
- Modify: `.github/workflows/build.yml` (adds the `bundle` job: per OS, `node scripts/build-host.mjs --target <triple>` then `pnpm --filter app tauri build`, upload installers + `extension/dist` zip as artifacts) — Depends on decision: D7
**Interfaces:**
- Consumes: `messages::parse_line`, `messages::ExtensionMessage`, `state::ActiveMeets`, `state::Effect` (Task 3); `engine::Engine::handle` (returns `Vec<state::Effect>`), `engine::Engine::meets`, `engine::Engine::push_speaker` (Task 13)
- Produces:
  - host binary `bruha-recorder-host` (stdin: 4-byte little-endian length + UTF-8 JSON per Chrome's spec; stdout replies `{"ok":true}` or `{"ok":false,"error":"<code>"}`; forwards each message as one line to the socket; app not running → `{"ok":false,"error":"app_not_running"}`); socket name `bruha-recorder-<username>` (Unix socket file mode 0600 in the user runtime dir; named pipe on Windows)
  - `install::ensure_host_manifest(extension_id: &str, host_path: &Path) -> Result<PathBuf>` writes `com.bruha.recorder.json` (`name`, `description`, `path`, `type: "stdio"`, `allowed_origins: ["chrome-extension://<id>/"]`) to: macOS `~/Library/Application Support/Google/Chrome/NativeMessagingHosts/`, Linux `~/.config/google-chrome/NativeMessagingHosts/`, Windows a manifest file + `HKCU\Software\Google\Chrome\NativeMessagingHosts\com.bruha.recorder` default value = its path; `install::extension_id_from_public_key(der: &[u8]) -> String`; `EXTENSION_ID: &str` constant; `install::host_path_beside(exe: &Path) -> PathBuf` (`exe.parent()/bruha-recorder-host`, `.exe` on Windows; Tauri strips the target triple when bundling an `externalBin`), called from `main.rs` with `std::env::current_exe()`
  - `liveness::HostLiveness::new(grace: Duration)` (30 s); `.announced(conn: u64, meet_session: &str)`; `.closed(conn: u64, now: Instant) -> Vec<String>` (sessions that connection had announced — the caller ends them in `ActiveMeets`); `.reannounced(meet_session: &str)` (cancels a pending timeout); `.due(now: Instant) -> Vec<String>` (sessions whose grace ran out without a re-announce)
**Steps:**
- [ ] 1. TDD the framing codec (length prefix both ways; replies over 1 MiB refused; inbound over 64 KiB refused, matching `parse_line`).
- [ ] 2. Socket server in the app: one connection per host process (numbered `conn`). Each line → `parse_line` → `Instant::now()` receipt → mapping: `CallStarted` → `liveness.announced` + `liveness.reannounced` + `meets.started` + `MeetStarted` (a re-announce of the bound session is a silent no-op in `state::step`); `CallEnded` → `meets.ended` + `MeetEnded`; `Title` → `meets.title` + `TitleChanged`; `SpeakerChanged`/`CaptionBlock` → `engine.push_speaker(msg, receipt)` (Recording state only, bound session only, at `clock.elapsed_ms(receipt)`; a manual recording takes events from the single open Meet session it bound to — rule in Task 3); `DetectorHealth` → tray warning; invalid lines logged and dropped with a counter.
- [ ] 3. Liveness: on connection close → for each session from `liveness.closed` → `meets.ended(session)`; a 1 s timer polls `liveness.due(now)` → for each due session call `engine.handle(MeetEnded { meet_session })`. **Only when the returned effects contain `StopAndSave`** (a Meet-sourced recording bound to that session) send the notification "Chrome closed — recording stopped and saved." and increment `auto_stops{reason=host_gone}`; for any other result (manual recording, unbound session, Idle) send nothing (bob R2-N1). TDD `liveness.rs`: close → due after 30 s; close then re-announce at 10 s → never due; two connections, one closes → only its sessions. IPC test with a fake engine: a due session with `StopAndSave` → one notification + counter 1; a due session answered with `Ignore` → no notification, counter 0.
- [ ] 4. Fixed extension ID: generate an RSA key pair once (`openssl genrsa`), keep the private key OUT of the repo (path recorded in README for whoever packs the extension), put the base64 DER public key in `extension/manifest.json` `key` (Task 15), compute the ID (SHA-256 of the DER public key, first 32 hex digits mapped 0–f → a–p) and set `EXTENSION_ID`; unit-test the mapping with a known key/ID pair from the Chrome docs or computed by Chrome in Task 20.
- [ ] 5. Bundling: write `scripts/build-host.mjs`; add `bundle.externalBin` and `beforeBuildCommand` to `tauri.conf.json`; in `main.rs` resolve the host path with `install::host_path_beside(current_exe())` before `ensure_host_manifest`; add the `bundle` job to `build.yml` (D7 A; skipped with a recorded reason if the repo was not approved).
- [ ] 6. Integration test: spawn the host binary, write a framed `call_started` message to its stdin with a test socket server listening → the server receives the line; close stdin → the host exits and the server sees the connection close.
- [ ] 7. Commit.
**Verification:**
- [ ] proof: unit — `cargo test -p native-host` passes (codec, ID mapping, manifest JSON and path per OS, `host_path_beside` for a Unix and a Windows path); `cargo test -p recorder-core liveness` passes (≥ 3 cases).
- [ ] proof: integration — the step-6 test passes.
- [ ] proof: integration — on PC3 `bruha-recorder-host --install` writes the Linux manifest; `jq .allowed_origins ~/.config/google-chrome/NativeMessagingHosts/com.bruha.recorder.json` shows exactly one origin.
- [ ] proof: integration — `pnpm --filter app tauri build --debug` in the Docker image on PC3 (E1) exits 0 and the built app directory contains `bruha-recorder-host` beside the app executable (`ls` output pasted); after launching that build once in the image under `xvfb-run`, the manifest's `path` equals that file (`jq -r .path …`).
- [ ] proof: integration — `build.yml` bundle job green on all three OSes (run URL), or the D7 skip reason recorded.
**Postconditions:** an extension with the fixed ID drives the app; a Meet-started recording cannot outlive Chrome by more than 30 s; installers carry the host.

## Task 15: Chrome extension — call detection, title, caption speakers

**Repo / branch:** `bruha-meeting-recorder` / `worktree-spoke-1175-meeting-recorder`
**Purpose:** Detect Meet call start/end, the title and caption speaker names; send them to the host; tell the user when the app is not running. Depends on decision: D13 (lean A — names only).
**Preconditions:** Task 14 committed (ID and host name fixed).
**Files:**
- Create: `extension/package.json`, `extension/manifest.json` (MV3, `key`, `permissions: ["nativeMessaging", "tabs"]`, `action` (badge only, no popup), `host_permissions: ["https://meet.google.com/*"]`, content script on `https://meet.google.com/*`), `extension/vite.config.ts`, `extension/src/content.ts`, `extension/src/background.ts`, `extension/src/background.test.ts`, `extension/src/parse/callState.ts`, `extension/src/parse/title.ts`, `extension/src/parse/captions.ts`, `extension/src/parse/callState.test.ts`, `extension/src/parse/title.test.ts`, `extension/src/parse/captions.test.ts`, `extension/fixtures/README.md`, `extension/fixtures/meet-*.html`, `extension/fixtures/sample-events.jsonl`
**Interfaces:**
- Consumes: message schema `ExtensionMessage` v1 with `MsgKind = CallStarted | CallEnded | SpeakerChanged | CaptionBlock | Title | DetectorHealth` (Task 3); host name `com.bruha.recorder`, `EXTENSION_ID` (Task 14)
- Produces: `parseCallState(doc: Document): "in_call" | "not_in_call" | "unknown"`; `parseTitle(doc: Document, url: string): string | null` (meeting name, else meet code); `parseCaptions(region: Element): Array<{ name: string; text: string }>`; `meetSessionFromUrl(url: string): string | null` (`abc-defg-hij`); `CaptionTracker` (pure): `.update(blocks: Array<{ name: string; text: string }>, now: number) -> Array<Emit>` — emits `speaker_changed` when the newest block's speaker differs from the last emitted speaker, and one `caption_block` (name, `duration_ms`, and under D13 B the final text) when a block finishes (its speaker changes, it leaves the region, or 4 s pass with no change) — never one per mutation; background: one native port per browser session, reconnect with backoff 1 s → 30 s, queue ≤ 200 messages while disconnected, **re-announce** `call_started` (+ `title`) on each (re)connect **only for meeting tabs whose last content-script call state was `in_call`** (the background keeps `lastState` per tab; a lobby or `unknown` tab is never re-announced, so a reconnect cannot start a recording from the Meet lobby), badge `OFF` + tooltip while a meeting tab is open and the app does not answer (`app_not_running` reply or port closed), cleared when the app answers or no meeting tab remains; `extension/fixtures/sample-events.jsonl` (≥ 6 lines in `ExtensionMessage` v1 shape, used by Task 18)
**Steps:**
- [ ] 1. Fixtures: start with synthetic HTML built from TranscripTonic's documented selectors (marked `synthetic` in `fixtures/README.md`). README "How to capture a real fixture": in a Meet call with captions on, DevTools console `copy(document.documentElement.outerHTML)`, save as `meet-incall-captions-<date>.html`, remove participant emails. Nayu supplies ≥ 3 real fixtures (lobby, in call with captions, call ended) before Task 20; tests run against every fixture present.
- [ ] 2. TDD the parsers with vitest + jsdom on the fixtures; parsers never throw on missing elements (return `unknown` / `null` / `[]`).
- [ ] 3. TDD `CaptionTracker` with a scripted sequence of 30 caption mutations across 3 speakers and 5 blocks → exactly 3 `speaker_changed` and 5 `caption_block` emits; under D13 A no emit carries text.
- [ ] 4. Content script: MutationObserver on body (throttled 250 ms) → state transitions → `call_started` / `call_ended` / `title`; captions observer → `CaptionTracker`; `detector_health` when a meeting URL keeps `unknown` call state for 60 s; never writes to the Meet DOM (D4 A).
- [ ] 5. Background: `chrome.runtime.connectNative("com.bruha.recorder")`; `tabs.onRemoved` / `tabs.onUpdated` leaving a meeting URL → `call_ended` for that session; re-announce on connect; badge logic. `background.test.ts` with a mocked `chrome` API: reconnect re-announces two in-call sessions; **one lobby tab (last state `not_in_call`) and one in-call tab → only the in-call tab is re-announced**; `app_not_running` reply during a call sets the badge; call end clears it.
- [ ] 6. `pnpm --filter extension build` → `extension/dist/` loadable unpacked; Biome clean.
- [ ] 7. Commit.
**Verification:**
- [ ] proof: unit — `pnpm --filter extension test` passes; reported test count ≥ 16 and includes one case per fixture file present.
- [ ] proof: integration — `pnpm --filter extension build` exits 0; `jq -r .key extension/dist/manifest.json` is non-empty and the ID computed from it equals `EXTENSION_ID`.
**Postconditions:** the extension drives auto-start/stop, fills the sidecar when captions are on (one event per speaker change and per finished block), recovers sessions after reconnects, and shows when the app is not recording; real-Meet behaviour is verified in Task 20.

## Task 16: Desktop upload worker

**Repo / branch:** `bruha-meeting-recorder` / `worktree-spoke-1175-meeting-recorder`
**Purpose:** Upload finished recordings to bruhaOS with retries, persisted across restarts, from one worker shared by the app and the CLI. Depends on decisions: D2, D3 (leans A).
**Preconditions:** Tasks 7 and 13 committed; the bruhaOS local stack is up (step 1 measures a real Storage response).
**Files:**
- Create: `crates/recorder-core/src/upload.rs` (queue, classify, backoff, body builder and the HTTP worker)
- Modify: `crates/recorder-core/Cargo.toml` (adds `reqwest` 0.13.5, `default-features = false`, features `blocking`, `rustls`, `json` — the version Task 1's `cargo audit` covered; and `[features] contract-test = []`, off by default)
- Create: `app/src-tauri/src/uploader.rs` (thin wrapper: a background thread that calls the core worker and maps progress to the tray)
- Modify: `app/src-tauri/src/engine.rs` (set `on_stopped` → enqueue)
**Interfaces:**
- Consumes: the Task 7 HTTP contract at the external paths `<server>/api/recordings`, `<server>/api/recordings/{id}/files/{fileId}/confirm`, `<server>/api/recordings/{id}/complete` (never `/os/...`), including repeat create resetting `failed` files and confirm's `409 size_mismatch`; `keystore::load_key`, `Settings.server_url` (Task 13); `manifest::RecordingManifest` with `ended_at` and `duration_ms` set (Task 2; Task 13 recovery fills them for interrupted recordings); `engine::Engine::on_stopped` (Task 13)
- Produces:
  - `upload::UploadQueue::load(path: &Path) -> Result<Self>`, `.enqueue(manifest_path: PathBuf)`, `.next_due(now: SystemTime) -> Option<QueueItem>`, `.mark(id: Uuid, state: ItemState)`, `.save() -> Result<()>`; `ItemState = Queued | Uploading | Failed { attempts: u32, last_error: String, next_at: Option<SystemTime> } | Dropped { reason: String } | Done` (`next_at: None` = needs a manual retry; `Dropped` is terminal: never retried, not counted as a waiting upload, excluded from "Retry upload")
  - `upload::backoff(attempt: u32, base_ms: u64, rng: &mut impl Rng) -> Duration` (base-2, exponent capped at 7, full jitter)
  - `upload::classify(op: Op, status: u16, body: &str) -> Outcome`; `Op = Create | Put | Confirm | Complete`; `Outcome = Retry | Permanent(String) | Reauth | RefreshUrls | Gone(String) | Done`. Any op: 410 `deleted` → `Gone("Deleted on bruhaOS — not uploaded again")` → item `Dropped`. Put: 403 → RefreshUrls; 400 whose body contains `jwt`, `exp` or `signature` (case-insensitive) → RefreshUrls; other 400 / 413 → Permanent. Create: 413 → `Permanent("Daily upload limit reached — use Retry upload tomorrow")`; 400 → Permanent. Confirm: 409 `size_mismatch` → RefreshUrls (repeat create; the server removed the object). Any op: 401 → Reauth; 429 / 5xx → Retry.
  - `upload::create_body(m: &RecordingManifest, files: &[FileOnDisk]) -> serde_json::Value` — **skips 0-byte files** and lists only files present on disk; `upload::files_on_disk(dir: &Path, m: &RecordingManifest) -> Result<Vec<FileOnDisk>, MissingFile>` (a track part named in the manifest but missing on disk → `MissingFile`)
  - `upload::http_client(timeouts: Timeouts) -> reqwest::blocking::Client` (rustls; hosts ending in `.localhost` resolve to `127.0.0.1` through the builder's `resolve` override, for D12 A)
  - `upload::WorkerSettings { server_url: Option<String>, key: Option<String> }`; `upload::UploadProgress { recording: Uuid, file_index: usize, file_count: usize, bytes_sent: u64, bytes_total: u64 }`; `upload::run_once(queue: &mut UploadQueue, client: &reqwest::blocking::Client, settings: &WorkerSettings, now: SystemTime, progress: &mut dyn FnMut(UploadProgress)) -> RunOutcome`; `RunOutcome = Idle | WaitingForServer | WaitingForKey | Uploaded(Uuid) | Failed(Uuid, String) | Dropped(Uuid, String)`
  - **Test-only hook, behind the cargo feature `contract-test` (off by default, never enabled by the app or CLI builds):** `upload::PutTransform` = `Box<dyn FnMut(&mut PutRequest) + Send>` with `PutRequest { url: String, body: Vec<u8>, attempt: u32 }`; `upload::run_once_with(queue, client, settings, now, progress, transform: Option<&mut PutTransform>) -> RunOutcome`. `run_once` calls `run_once_with(…, None)`. The hook can rewrite the URL (token tamper) or truncate the body before a PUT. `rg -n "contract-test" crates/recorder-cli app/src-tauri` must exit 1.
**Steps:**
- [x] 1. Measure the real expired/invalid-URL response before `classify` is final. On the local stack, mint a signed upload URL (a one-off `tmp/` script calling `<origin>/api/recordings`). (a) PUT to it with one character of the `token` query value changed → record status + body. (b) If a URL minted at task start is now ≥ 2 h old, PUT to it and record status + body; otherwise write `UNMEASURED — true expiry needs a 2 h wait; covered by the 400-with-jwt/exp/signature rule and re-checked in Task 18 if a URL ≥ 2 h old is at hand`. Paste both results into this task. If (a)'s body contains none of `jwt`, `exp`, `signature`, add the token it does contain to the rule and record why. Delete the script by exact path.
  **Step 1 results (measured 2026-12-03, local stack `127.0.0.1:55321`, bucket `meeting-recordings`, signed URL minted through Storage's own `POST /storage/v1/object/upload/sign/…` with the local service key, so the bruhaOS app was not needed):**
  - (a) one character of `token` changed → `400 {"statusCode":"400","error":"InvalidJWT","message":"signature verification failed","code":"InvalidJWT"}` (contains `jwt` and `signature`: the existing rule holds, no token added).
  - Also measured: `token=not-a-jwt` → `400 {"statusCode":"400","error":"InvalidJWT","message":"Invalid Compact JWS","code":"InvalidJWT"}` (contains `jwt`). A valid raw `PUT` (no multipart, `Content-Type: audio/ogg`) → `200 {"Key":"meeting-recordings/<path>"}`. A second `PUT` to the same URL → `400 {"statusCode":"409","error":"Duplicate","message":"The resource already exists","code":"KeyAlreadyExists"}` (contains none of `jwt`/`exp`/`signature`: it classifies Permanent, and the worker never sends it because every retry goes through a repeat create, A13). The test object was deleted.
  - (b) `UNMEASURED — true expiry needs a 2 h wait; covered by the 400-with-jwt/exp/signature rule and re-checked in Task 18 if a URL ≥ 2 h old is at hand`.
- [x] 2. TDD:
  - `backoff`: attempt 0..7 bounds; attempt 9 uses the 2^7 cap.
  - `classify` table: Put 403 → RefreshUrls; Put 400 with step 1's real body → RefreshUrls; Put 400 `{"error":"invalid mime type"}` → Permanent; Create 401 → Reauth; Create 413 → Permanent with the daily-limit text; Confirm 409 `size_mismatch` → RefreshUrls; Confirm 409 `missing` → RefreshUrls.
  - **`create_body` for a manual recording with no speaker events → the body lists mic + meeting + manifest only, no `speakers_jsonl` / `speakers_vtt` entry**; a 0-byte file present on disk is skipped.
  - `files_on_disk` with a manifest track part deleted from disk → `MissingFile`.
  - 410 `{"error":"deleted"}` on Create, Confirm and Complete → `Gone` → item `Dropped` with "Deleted on bruhaOS — not uploaded again"; a second `run_once` makes no request for it; the Desktop folder is untouched.
  - Built with `--features contract-test`: a `PutTransform` that truncates the body is applied exactly to the PUT it targets.
  - Attempt counting: three RefreshUrls cycles + five Retry outcomes → the item is `Failed` with `attempts = 8` (RefreshUrls and size-mismatch re-creates count toward the cap).
  - Queue persistence round-trip; `Retry-After` honoured; `run_once` with `server_url: None` → `WaitingForServer` and no network call; the `.localhost` resolve override sends `os.localhost` to 127.0.0.1.
- [x] 3. Worker in `recorder-core`, serial: `files_on_disk` (MissingFile → `Failed { last_error: "file moved or deleted", next_at: None }`) → create → PUT each listed file to `signedUrl` (Content-Type by kind, 10 min timeout) → confirm → complete. RefreshUrls (from a PUT or a size-mismatch confirm) → repeat create for fresh URLs, counted as an attempt; never a second PUT to the same URL (A13). Create 413 → `Failed { next_at: None }` with the daily-limit text. Any 410 → `Dropped` + info log + the "Not uploaded" tray line; never retried. A manifest without `ended_at` → `Failed` loudly (error log). `app/src-tauri/src/uploader.rs` only runs `run_once` on a thread every 5 s (and on "Retry upload"), and maps `UploadProgress` / `RunOutcome` to the tray per the Output Artifact (progress, waiting ×2, every failure line), notifications, and `usage` counters.
- [x] 4. Integration test against a local fake HTTP server (Rust test server, driving `run_once` directly): 201 → PUT → confirm → complete; a 503 then success; a 401 (no retry; tray text "Key not accepted — replace it in Settings"); a Put 400 with the step 1 body → second create → success; a confirm 409 `size_mismatch` → second create → second PUT to the NEW URL → success.
- [x] 5. Commit (6906974).
**Verification:**
- [x] proof: integration — step 1 status + body pasted, or the UNMEASURED line for (b).
- [x] proof: unit — `cargo test -p recorder-core upload` passes (≥ 22 tests: 20 unit + 21 integration = 41), and `cargo test -p recorder-core --features contract-test upload` passes (20 + 22 = 42).
- [x] proof: unit — `rg -n "contract-test" crates/recorder-cli app/src-tauri` exits 1 (the hook never ships).
- [x] proof: integration — the fake-server test passes; the queue file shows `Done`.
- [x] proof: unit — `rg -n "reqwest" app/src-tauri/src/uploader.rs` exits 1 (the app wrapper holds no HTTP code).
**Postconditions:** Stop leads to an upload that survives restarts, never sends empty files, waits safely while no server is set, and fails loudly with a reason the user can act on. The CLI (Task 18) and the app share one worker.

## Task 17: Security Audit — native host, key storage, uploader

**task_type:** security-audit
**Repo / branch:** `bruha-meeting-recorder` / `worktree-spoke-1175-meeting-recorder`
**Purpose:** Audit the local attack surface (socket, host manifest, message parsing, liveness) and secret handling.
**Audits:** `crates/native-host/src/main.rs`, `crates/native-host/src/install.rs`, `app/src-tauri/src/ipc.rs`, `crates/recorder-core/src/messages.rs`, `crates/recorder-core/src/liveness.rs`, `app/src-tauri/src/keystore.rs`, `app/src-tauri/src/settings.rs`, `scripts/build-host.mjs`, `app/src-tauri/tauri.conf.json`, `app/src-tauri/src/uploader.rs`, `crates/recorder-core/src/upload.rs`, `app/src-tauri/capabilities/default.json`, `extension/manifest.json`, `extension/src/background.ts`
**Verification:** SEKYU_COMPLETE received; findings triaged per the severity matrix in `opera-dispatch`. CRITICAL/HIGH block advancement until resolved.
**Postconditions:** no unresolved CRITICAL/HIGH on the desktop surface.

## Task 18: Local end-to-end and contract pass on PC3

**Repo / branch:** `bruha-meeting-recorder` / `worktree-spoke-1175-meeting-recorder` (scripts and tests); bruhaOS local stack (no bruhaOS commit)
**Build note (E1):** if `recorder-cli` links `libpulse-binding` on Linux, run its `record`/`upload` commands and the `contract_local` test via `scripts/docker-run.sh` with `--network host` (only this task may use host networking); the Playwright script and the bruhaOS stack stay on the host.
**Purpose:** Prove recorder → upload → Recordings page → download on the local stack, with authorisation, and drive the shared worker through the retry contract against the real stack, without a live Meet.
**Preconditions:** Tasks 9, 10, 16, 17 done; local stack up; two bruhaOS dev servers: the staff bypass server on 3201 per the os-staff manifest, and a server on 3202 started WITHOUT `DEV_AUTH_BYPASS_STAFF` (for the signed-out check — the bypass signs in every `.localhost` request, `devBypass.ts:27-43`).
**Files:**
- Create: `e2e/recordings-flow.mjs` (Playwright from the ui-visual-review install; refuses to run unless the bruhaOS `DATABASE_URL` host is `127.0.0.1`)
- Modify: `crates/recorder-core/Cargo.toml` (adds `[[test]] name = "contract_local"` with `required-features = ["contract-test"]`, so a plain `cargo test -p recorder-core` skips the file instead of failing to compile it — bob F2)
- Create: `crates/recorder-core/tests/contract_local.rs` (compiled only with `--features contract-test`; `#[ignore]` tests that run only when `BRUHA_E2E_SERVER` and `BRUHA_E2E_ENV_FILE` are set, reading `BRUHA_E2E_KEY_A`…`_E` and `BRUHA_E2E_DELETED_CLIENT_ID` from that file; refuses a server whose host is not `os.localhost`/`127.0.0.1`; each case uses its own key and its own client id, so the cases are independent and run in parallel)
- Modify: `crates/recorder-cli/src/main.rs` (`upload <dir> --server <url> --key <key>`: enqueues the folder's manifest in a queue file inside `<dir>` and loops `upload::run_once` until `Uploaded` or `Failed`, printing one line per file and a final `ready <id>` / `failed <reason>` — the same worker as the app)
**Interfaces:**
- Consumes: Task 7 API at the external paths (including 410 `deleted`); Task 9 test ids, the `/recording-files/{id}/{fileId}` route and `recordingsSeed.mjs --contract`; `upload::UploadQueue`, `upload::run_once`, `upload::run_once_with`, `upload::PutTransform`, `upload::http_client`, `upload::WorkerSettings`, `upload::create_body` (Task 16); `extension/fixtures/sample-events.jsonl` (Task 15)
- Produces: `node e2e/recordings-flow.mjs` → exit 0 on success; `cargo test -p recorder-core --test contract_local -- --ignored` → all pass
**Steps:**
- [ ] 1. As staff2 on the bypass server (3201), open `/recordings`, create a recorder key in the dialog, and read the secret from `[data-testid="recorder-key-secret"]`. This works under the dev bypass: the create action's recent-sign-in check `signedInWithin` returns `true` when the bypass applies (`web/src/shared/auth/staff.ts:179-183`, read 2026-12-01).
- [ ] 2. `recorder-cli record --synthetic 6 --pause-at 2 --resume-at 3 --events extension/fixtures/sample-events.jsonl --title "E2E sync"`, then `recorder-cli upload <dir> --server http://os.localhost:3201 --key <secret>` → `ready <id>`.
- [ ] 3. **No-events recording:** `recorder-cli record --synthetic 3 --title "E2E manual"` (no `--events`) → `ls <dir>` shows no `speakers.*` file → `recorder-cli upload <dir> …` → `ready <id>`; the page row has Mic and Meeting buttons and "no speaker names".
- [ ] 4. Reload `/recordings` → a row "E2E sync" with Mic, Meeting and Names (VTT); click Mic → 303 → downloaded byte count equals the local file size. Authorisation and delete: no cookie, against the no-bypass server, `http://os.localhost:3202/recording-files/<id>/<fileId>` → 401; staff2 sees no Delete on the other staff member's seeded recording; staff2 deletes "E2E manual" → its row leaves and `http://os.localhost:3201/recording-files/<thatId>/<micFileId>` → 404; after revoking the key, `recorder-cli upload` on a new folder → `failed Key not accepted — replace it in Settings`.
- [ ] 5. **Contract pass.** Keys and hooks are fixed in advance (bob R2-S2), so the Rust test never calls TypeScript. In the bruhaOS worktree run `node web/playwright/recordingsSeed.mjs --contract > <recorder worktree>/tmp/contract.env`, then confirm `cut -d= -f1 tmp/contract.env` prints exactly the six names (`BRUHA_E2E_KEY_A`…`_E`, `BRUHA_E2E_DELETED_CLIENT_ID`). Each case in `contract_local.rs` builds one fresh synthetic folder, uses its own key, drives `run_once_with` until a terminal state, and asserts that state. Hooks use `PutTransform` (`--features contract-test`).
  - (a) key A, no events → final `Uploaded`; server row `ready`; no sidecar file rows.
  - (b) key B, forced RefreshUrls: a `PutTransform` changes one character of the `token` in the first PUT URL → PUT rejected → classify RefreshUrls → repeat create → PUT to the new URL → final `Uploaded`; `attempts` = 1.
  - (c) key C, size mismatch: a `PutTransform` truncates the first PUT body by 1 KB → confirm 409 `size_mismatch` → repeat create (server removed the object) → full PUT → final `Uploaded`; server file `ready` with the full size.
  - (d) key D (revoked by the seed) → final `Failed` with "Key not accepted — replace it in Settings"; no server row created.
  - (e) key E, a manifest whose `client_recording_id` = `BRUHA_E2E_DELETED_CLIENT_ID` → create answers 410 → final `Dropped("Deleted on bruhaOS — not uploaded again")`, no PUT sent (counted by a `PutTransform` that records calls), and the deleted recording's file statuses unchanged: `recordingsSeed.mjs --contract-status` output saved to `tmp/status-before.txt` before the case and `tmp/status-after.txt` after, then `diff` of the two files is empty.
  - `tmp/status-before.txt` is written before `cargo test` runs and `tmp/status-after.txt` after it. Delete `tmp/contract.env` (it holds keys) and both status files by exact path after the run.
- [ ] 6. If a signed upload URL minted ≥ 2 h earlier (Task 16 step 1) is at hand, PUT to it and record status + body; otherwise keep Task 16's UNMEASURED line.
- [ ] 7. Teardown: `supabase stop` if this task started the stack.
- [ ] 8. Commit the scripts and tests.
**Verification:**
- [ ] proof: e2e — `node e2e/recordings-flow.mjs` prints each step and `E2E PASS`, exit 0; output pasted (covers steps 1–4).
- [ ] proof: unit — plain `cargo test -p recorder-core` (no features) still compiles and passes after `contract_local.rs` lands; its output does not list `contract_local`.
- [ ] proof: integration — `BRUHA_E2E_SERVER=http://os.localhost:3201 BRUHA_E2E_ENV_FILE=<recorder worktree>/tmp/contract.env cargo test -p recorder-core --features contract-test --test contract_local -- --ignored` → 5 passed; output pasted (key values never echoed). The test reads the keys and the deleted client id from the file at `BRUHA_E2E_ENV_FILE`, so no shell sourcing is needed.
**Postconditions:** the whole pipeline and its retry contract work against the real local stack, apart from live capture and Meet.

## Task 19: DESIGN.md reconcile, README and install docs

**Repo / branch:** both — recorder `worktree-spoke-1175-meeting-recorder`; bruhaOS `feat/1175-recordings`
**Purpose:** Reconcile design records with what shipped; write install/run docs for the live check.
**Preconditions:** Task 18 passed.
**Files:**
- Modify: `DESIGN.md` (recorder), `web/DESIGN.md` (bruhaOS)
- Create: `README.md` (recorder): build per OS; unsigned install steps (D5 A); load the extension unpacked; first run (consent, address, key); permissions — macOS "System Audio Recording", Microphone, and Desktop folder access (System Settings › Privacy & Security › Files and Folders) — with what fails without each; turning on Meet captions for names (and what the sidecar contains under D13); where files go and the Desktop cloud-sync note; setting the bruhaOS address (empty by default); a "Live check against PC3" section for D12 A (start the local stack and both dev servers on PC3; on the Mac run `ssh -p 2222 -N -L 55321:127.0.0.1:55321 -L 3201:127.0.0.1:3201 nayu@100.68.143.122` (amended 2026-12-03: the shared stack's Storage API is on 55321 and there is no 3202 server); set the app's address to `http://os.localhost:3201`; check Mac ports 55321/3201 are free first with `lsof -iTCP:<port> -sTCP:LISTEN`); release checklist (`cargo audit`, `pnpm audit`).
**Interfaces:**
- Consumes: everything shipped
- Produces: docs
**Steps:**
- [ ] 1. Reconcile both DESIGN.md files against shipped tokens/components; lint each.
- [ ] 2. Write the README; check every binary it names with `command -v` on PC3 where that binary should exist there (`ssh` and `lsof` run on the Mac and are named as Mac commands).
- [ ] 3. Commit in both repos.
**Verification:**
- [ ] proof: unit — `npx @google/design.md lint DESIGN.md` exit 0 (recorder); bruhaOS per Task 9's rule.
- [ ] proof: manual-procedure — `rg -n '^## ' README.md` lists Build, Install, First run, Permissions, Captions, Files, Live check against PC3, Release checklist.
**Postconditions:** docs match the build.

## Task 20: Runtime Verification (operator) — live Meet recording

**task_type:** operator-verification
**Purpose:** The operator confirms DONE WHEN on the D7 machine (lean: Nayu's Mac, macOS ≥ 14.2). Produces no commit.
**Verification:** Operator confirms at the Post-Plan Smoke Test:
1. With consent given, Meet auto-start ON and captions ON, joining a Meet call starts a recording within 5 s (tray shows ● Recording; start notification shown).
2. Pause then Resume from the tray changes the tray state; the saved tracks are shorter than wall time by the paused span.
3. Leaving the call stops and saves; the Desktop folder holds `- mic.ogg` (your voice), `- meeting.ogg` (the other side), `- speakers.vtt` with real participant names, and `- recording.json`.
4. (Depends on decision: D12, lean A.) With the SSH tunnel from the README running (ports 55321 and 3201; amended 2026-12-03, the shared stack's Storage API is on 55321 and Next allows one dev server per folder, so there is no 3202) and the app's bruhaOS address set to `http://os.localhost:3201`, the upload completes; the recording appears at `http://os.localhost:3201/recordings` in the Mac's Chrome (signed in as staff2 through the dev bypass), and `curl -s -o /dev/null -w '%{http_code}' -H 'Host: os.bruha.test' http://127.0.0.1:3201/recording-files/<id>/<fileId>` on the Mac prints 401. If no D12 option was approved or the target cannot be reached, this step is reported **not met** with the reason.
5. ≥ 3 real Meet HTML fixtures are saved into `extension/fixtures/` and `pnpm --filter extension test` passes with them.
**Postconditions:** live path observed; Opera stamps this row `done` with `n/a — operator-verified YYYY-MM-DD`.

---

## Builder Check Disposition

Task numbers below are post-revision (Revision B2 inserted Task 10; former Tasks 10–19 are now 11–20).

| # | Question | Disposition |
|---|---|---|
| Q1 | Which bruhaOS does Task 20's Mac upload to and view? (prod has no tables; the local stack signs `127.0.0.1:54321` URLs) | moved to PLAN gate: **D12** (lean A: SSH tunnel Mac → PC3 over the tailnet, no config change, dev bypass keeps working per `devBypass.ts:27-43`). Also decided and recorded: `server_url` defaults to unset, never a prod URL (Flags; Task 13 `Settings`, `validate_server_url`); with no target, Task 20 step 4 is reported not met (Outcome Reality, Task 20). Ruled-Out: clear |
| Q2 | Create resets `failed` files to `pending` with fresh URLs (offline > 24 h) | decided: repeat create resets `failed` → `pending`, re-checks each non-ready object with `readHead` (right size → `ready`, wrong size → removed), returns URLs for the rest — recorded in Task 7 (Produces + step 6 test-pg case + step 5 unit case) and Task 16 (step 3, Consumes). Ruled-Out: clear (no TUS; same single-PUT parts) |
| Q3 | What an expired signed upload PUT returns; classify it | decided: Task 16 step 1 measures a tampered-token PUT on the local stack (true 2 h expiry UNMEASURED unless an old URL is at hand, rechecked in Task 18 step 6); `classify` treats Put 403, and Put 400 with `jwt`/`exp`/`signature` in the body, as RefreshUrls, with test cases — recorded in Task 16 (Produces, steps 1–2, 4); Resilience & Retry line (b) updated. Ruled-Out: clear |
| Q4 | Bundle the host through `bundle.externalBin`, resolve `host_path` at runtime, finish build.yml's bundle step in the task that lands it | decided: Task 14 adds `externalBin`, `scripts/build-host.mjs` (target-triple names), `install::host_path_beside(current_exe())`, the `bundle` job in `build.yml`, and `.gitignore` for `app/src-tauri/binaries/`, all in its Files with verification. Ruled-Out: clear |
| Q5 | HTTP worker in recorder-core behind a progress callback; app wrapper thin; CLI uses the same worker; pin and audit the HTTP crate | decided: `upload::run_once(…, progress)` + `http_client` in `recorder-core`, `reqwest` 0.13.5 (`default-features = false`, `blocking`, `rustls`, `json`; MIT OR Apache-2.0 per crates.io 2026-12-01), app `uploader.rs` only threads + maps to the tray (`rg reqwest uploader.rs` must exit 1) — recorded in Task 16 and Task 18 (CLI `upload` uses `run_once`). Ruled-Out: clear |
| Q6 | Interrupted recordings: duration from last Ogg granule; ended_at = started_at + duration + pauses; write both before enqueue | decided: `recovery::duration_from_ogg`, `ended_at` formula with an open pause closed at its start, manifest written `Interrupted` before `on_stopped` — recorded in Task 13 (Produces, step 5, step 9 test) and Task 16 (worker refuses a manifest without `ended_at`). Ruled-Out: clear |
| Q7 | Sidecar events only in Recording, at `clock.elapsed_ms`, only from the recorded session; manual recording uses the single active Meet session | decided: `state::accept_speaker_event` + `ActiveMeets::bind_for_manual` — recorded in Task 3 (Produces, steps 2–3) and Task 14 (step 2 mapping). Ruled-Out: clear |
| Q8 | Manual-start title = latest Meet title from an open meeting tab, else "Meeting"; no text entry | decided: `engine::Engine::manual_start` uses `ActiveMeets::latest_title()` — recorded in Task 13 (Produces, step 3, step 9 test). Ruled-Out: clear |
| Q9 | Can the Task 18 e2e create a recorder key under devBypass? | answered from: `bruhaOS/web/src/shared/auth/staff.ts:179-183` (`signedInWithin` returns `true` when `bypassIdentity` applies) — written into Task 18 step 1 |
| R1 | Ripple of Q9: Task 6 step 1 was a "locate the helper" step | answered from: `staff.ts:179` — Task 6 step 1 names the module and keeps one `rg` confirmation |
| R2 | Ripple of Q1/D12: the dev bypass signs in every `.localhost` request | decided: signed-out checks run against a second dev server on 3202 without `DEV_AUTH_BYPASS_STAFF` — Task 9 (Verification), Task 18 (Preconditions, step 4), Task 20 (step 4) |
| R3 | Ripple of Q1/D12: the Mac's resolver may not resolve `*.localhost` for the Rust client (inferred) | decided: `upload::http_client` resolves `.localhost` hosts to 127.0.0.1 — Task 16 (Produces, step 2 test) |
| R4 | Ripple of Q4: build.yml's tauri build step could not bundle the host yet | decided: Task 12's `build.yml` has only the `test` job; Task 14 adds the `bundle` job |
| R5 | Ripple of Q4: Task 13 creates `tauri.conf.json` | decided: Task 13 step 1 states no `externalBin` until Task 14 |
| R6 | Ripple of Q6: pauses must survive a crash | decided: the engine rewrites the manifest atomically on every Pause/Resume — Task 13 step 3 |
| R7 | Ripple of Q5: the new HTTP crate must be covered by the advisory check | decided: Task 1 step 7 names `reqwest` 0.13.5; Tech Stack lists it |
| R8 | Ripple of Q1: `settings.rs` (URL validation) is new | decided: in Task 13 Files, Files Touched and Task 17 Audits (with `build-host.mjs`, `tauri.conf.json`) |
| R9 | Ripple of Q1/D12: README needs the live-check runbook | decided: Task 19 README "Live check against PC3" + its Verification |
| R10 | Ripple of Q1: app pointed at an empty prod | decided: Pre-Mortem line, mitigated by the unset default (Tasks 13, 16) |
| R11 | Ripple of Q7/Q8: wire-tracing rows | decided: speaker row reads `accept_speaker_event` → `clock.elapsed_ms(receipt)`; rows for server URL and manual-start title |
| R12 | Ripple of Q1/D12: External Verification Resources and Outcome Reality | decided: D12 target resource added; Outcome Reality item 3 names D12 and the not-met rule |

---

## Revision Disposition

Revision after bob REVISION_NEEDED (round 1), with bob's suggestions and nits folded in. Task renumbering: new Task 10 inserted; former Tasks 10–19 are now 11–20 (every cross-reference updated).

| # | Finding | Disposition |
|---|---|---|
| B1 | A recording with no caption events never uploads (0-byte `speakers.jsonl` → 400 invalid → Permanent) | what changed: Task 3 Produces — `SpeakerLog::finish` returns `None` and writes no file at 0 events; Task 3 step 5 test "zero events → neither file exists", step 6 CLI without `--events` writes no sidecar; Task 16 Produces — `create_body` skips 0-byte files; Task 16 step 2 unit case "manual recording, no events → body has no jsonl"; Task 18 step 3 `record --synthetic 3` with no `--events` → upload `ready` on the real stack, plus contract case (a); Task 13 step 9 engine test; Output Artifact Desktop folder note; Pre-Mortem row. Ruled-Out: clear |
| B2 | No security-audit task covers Task 9's sensitive files | what changed: new `## Task 10: Security Audit — Recordings page actions and download route` (`task_type: security-audit`) auditing `recordingsActions.ts`, the download route, `DeleteRecording.tsx`, `ConnectComputer.tsx`, `recordingsSeed.mjs`; inserted after Task 9 (writing-plans forbids letter suffixes) with Tasks 10–19 renumbered to 11–20; Status table now 20 rows; Task 18 Preconditions include Task 10. Ruled-Out: clear |
| S1 | Real-stack contract pass for `run_once` | what changed: Task 18 step 5 + new file `crates/recorder-core/tests/contract_local.rs` (cases a no events, b forced RefreshUrls via tampered token, c size mismatch then recovery, d revoked key, each asserting the final state); Task 18 Verification runs it; Files Touched updated. Ruled-Out: clear |
| S2 | Device paths must be external os-origin paths; `/os/...` is fenced | what changed: Task 7 Produces lists `<os origin>/api/recordings…` with the internal file path in brackets; Task 7 Verification asserts `/os/api/recordings` → 404; Task 16 Consumes uses the external paths; A4 rewritten with `hosts.ts:34,167`; Change Simulation and Architecture updated; Ruled-Out entry "Device paths under `/os/...`". Evidence: `hosts.ts:34` `FENCE_RE = /^\/(brew|os|hub)(\/|$)/i`. Ruled-Out: clear |
| S3 | Retry-contract gaps | what changed: confirm 409 `size_mismatch` marks `failed` + removes the object (Task 7 Produces, step 5 test) and the worker treats it as RefreshUrls → repeat create, never a second PUT to the same URL (Task 16 Produces/step 3/step 4; A13; Ruled-Out entry); RefreshUrls and size-mismatch re-creates count toward the 8-attempt cap (Resilience & Retry; Task 16 step 2 test); Create 413 → Permanent with tray text (Task 16 classify + Output Artifact error line); missing local file → `Failed "file moved or deleted"` via `files_on_disk` (Task 16 Produces/step 3 + test; Output Artifact line). Ruled-Out: clear — the size-mismatch path uses repeat create, not the ruled-out re-PUT |
| S4 | Auto-stop liveness when Chrome/host goes away | what changed: new `crates/recorder-core/src/liveness.rs` + Task 14 step 3 (connection close ends that connection's sessions; `MeetEnded` after 30 s without a re-announce; tests); Task 3 step 2 "MeetStarted for the already-bound session → Ignore(AlreadyBound), silent"; Task 15 background re-announces open sessions on reconnect and shows an `OFF` badge on `app_not_running` (Produces, step 5, `background.test.ts`); Output Artifact badge + notification; Pre-Mortem row; Wire-Tracing call start/end row; `tauri-plugin-autostart` removed from Tech Stack, launch-at-login added to Out of Scope. Ruled-Out: clear |
| S5 | Gap-fill with silence so tracks stay aligned | what changed: new `crates/capture/src/align.rs` `TrackAligner` (Task 11 Produces; step 4 tests incl. "one dropped block → same total duration", idle 3 s, pause, finish padding); Task 13 step 3 wires aligners and `finish(stop)`; Task 12 smoke adds a silent middle; A9 note; Fundamentals Backpressure; Pre-Mortem row. Ruled-Out: clear |
| S6 | Names-only vs names+caption text as a decision; emit per change/block, not per mutation | moved to PLAN gate: **D13** (lean A names only; B names + text) with options and "If not lean"; Tasks 3 and 15 tagged `Depends on decision: D13`. what changed regardless of D13: `MsgKind` now `SpeakerChanged | CaptionBlock` (Task 3), `CaptionTracker` emits once per speaker change and once per finished block (Task 15 Produces, step 3 test: 30 mutations → 3 + 5 emits); `parse_line` drops text under D13 A. Ruled-Out: clear |
| S7 | Delete: keep a removal-pending marker and retry removal | what changed: `recording_files.status` adds `removal_pending` and `removed` (Task 5 Produces, CHECK test, sweep index); `deleteRecording` sets `removal_pending`, Task 9 step 5 marks `removed` on success and leaves `removal_pending` on failure; Task 7 step 3 create-time sweep retries `remove` for `removal_pending`; db functions `removalPendingPaths`, `markFilesRemoved`; Fundamentals Atomicity/Retention, Data Safety, Pre-Mortem row. Ruled-Out: clear |
| S8 | macOS Desktop TCC | what changed: `NSDesktopFolderUsageDescription` in Task 13 step 4; Task 13 step 3 refuses the start (Idle, notification, tray error, log) when the folder or manifest write fails, with an engine test; README permissions line (Task 19); Output Artifact tray error + notification; Pre-Mortem row. Ruled-Out: clear |
| S9 | Enforce consent in the state machine | what changed: `state::Settings { meet_auto_start, consent_acknowledged }`; Task 3 step 2 table cases (ManualStart / MeetStarted before consent → Ignore(ConsentMissing) + Notify(FinishSetup)); Task 13 maps app `Settings` into `state::Settings`; Output Artifact "setup not finished" tray state; Wire-Tracing consent row. Ruled-Out: clear |
| S10 | More Visual Review interactions | what changed: `ui-review` block adds `create-key-double-submit` (edgeCase double-submit), `revoke-key`, `delete-cancel`, `delete-own`; prose list updated; seed adds a staff2 key and `data-owner="self"`, and is re-run before each exercise round; the "download returns 404 after delete" half is asserted in Task 18 step 4 (the exercise tier cannot address a removed row); Task 9 test ids and Verification (7 interactions) updated; block re-validated with `extractSpec` (Plan-time evidence). Ruled-Out: clear |
| N1 | Quote the dispatch exactly ("user's start", not "manual Start") | what changed: Flags, Locked Decisions and Intent Boundaries now quote dispatch.md line 16 verbatim: "Never record without the user's start or the Meet auto-start they turned on." Ruled-Out: clear |
| N2 | Tray mock states for waiting/key errors | what changed: Output Artifact adds "Set the bruhaOS address in Settings", "Add a recorder key in Settings" (waiting) and "Key not accepted — replace it in Settings" (error); Task 4 boards include them. Ruled-Out: clear |
| N3 | Task 5 step 2 must read the audit CHECK list on #1172 | what changed: Task 5 step 2 runs `git -C /Users/nayu/code/bruhaOS grep -n "audit_log_action" worktree-spoke-1172-client-hub -- web/db/migrations` as well as the local `rg`, unions the newest lists, and adds a merge-order note. Ruled-Out: clear |
| N4 | Download route at `os/recording-files/[id]/[fileId]` | what changed: Task 9 Files/Produces/step 3, `links.ts` `recordingFileHref` → `/recording-files/…`, Files Touched, Change Simulation, Wire-Tracing, `ui-review` `download-mic` urlPattern `/recording-files/[^/]+/[^/]+$`, Task 10 Audits, Tasks 18 and 20 curl paths. Ruled-Out: clear |
| N5 | Silence alert once per recording | what changed: `SilenceDetector::feed` fires at most once per detector (Task 11 Produces; step 5 test "62 s of zeros → still one alert"); Task 13 step 3 and Output Artifact notification say once per recording. Ruled-Out: clear |
| N6 | `sanitize_title` strips trailing dots | what changed: Task 2 Produces (trailing dots and spaces stripped) + step 1 test `"Q4 plan..."` → `"Q4 plan"`. Ruled-Out: clear |
| N7 | "Upload incomplete" after the 24 h sweep | what changed: `listRecordings` rows carry `rowState` (`incomplete` when uploading > 24 h or any file `failed`) in Task 7 Produces + step 6 test; Task 9 step 2 renders it, step 7 test; Output Artifact list state. Ruled-Out: clear |
| N8 | `MsgKind::ActiveSpeaker` has no producer | what changed: removed from `MsgKind` (Task 3 Produces); `parse_line` rejects `active_speaker` (Task 3 step 4 test); the extension produces only the six kinds (Task 15 Consumes). Ruled-Out: clear |

### Round 2 (bob REVISION_NEEDED, round 2 — all round-1 rows verified)

| # | Finding | Disposition |
|---|---|---|
| R2-B1 | A recording deleted on bruhaOS can be re-uploaded without cleanup (create/confirm/complete never check `deleted_at`) | what changed: Task 7 Produces — create, confirm and complete answer `410 {error:"deleted"}` when `deleted_at` is set; create checks right after the client-id lookup and before any reset, `readHead` or URL minting; `createRecording` returns `{status:"deleted"}`. Task 7 step 6 — test-pg "create → delete → repeat create → deleted, no URL, file statuses equal to a pre-call snapshot", plus route unit cases (410 on all three; create calls neither `readHead` nor `createUpload`). Task 16 — `Outcome::Gone`, `ItemState::Dropped`, `RunOutcome::Dropped`: any 410 → terminal "Deleted on bruhaOS — not uploaded again", never retried, excluded from Retry upload, Desktop copy kept; tests in step 2. Output Artifact tray line "Not uploaded — …"; Resilience & Retry "Not retried"; Fundamentals Retention; Pre-Mortem row. Task 18 contract case (e) with a seed-made deleted recording. Ruled-Out: clear |
| R2-S1 | Reconnect re-announce can start a recording from the Meet lobby | what changed: Task 15 Produces — the background keeps `lastState` per tab and re-announces only tabs whose last content-script state was `in_call`; Task 15 step 5 `background.test.ts` case "one lobby tab + one in-call tab → only the in-call tab re-announced". Ruled-Out: clear |
| R2-S2 | Task 18 contract test relied on undefined hooks and keys | decided (picked the seed-minted keys option; `--test-threads=1` not needed because each case has its own key and client id): Task 16 Produces — test-only `upload::PutTransform` + `run_once_with`, behind cargo feature `contract-test` (off by default; `rg contract-test` in CLI/app must exit 1; Cargo.toml `[features]`); Task 9 step 9 — `recordingsSeed.mjs --contract` prints `BRUHA_E2E_KEY_A`…`_E` (D revoked) and `BRUHA_E2E_DELETED_CLIENT_ID`, and `--contract-status` prints `kind:status` pairs; Task 18 Files/step 5/Verification — keys read from `BRUHA_E2E_ENV_FILE` (no shell sourcing), cases a–e mapped to keys A–E, hooks via `PutTransform`, temp files deleted after. The Rust test never calls TypeScript. Ruled-Out: clear |
| R2-N1 | "Chrome closed" notification and `auto_stops{host_gone}` fire for every due session | what changed: Task 13 Produces — `Engine::handle` returns `Vec<state::Effect>`; Task 14 step 3 sends the notification and counter only when the returned effects contain `StopAndSave`, with an IPC test (StopAndSave → 1 notification, counter 1; Ignore → none); Task 14 Consumes updated to the new signature. Ruled-Out: clear |

---

## Findings Disposition

Fold-in after bob DESIGN_APPROVED (confidence high).

| # | Finding | Disposition |
|---|---|---|
| F1 | (SUGGESTION, Task 7) A PUT through a URL minted before a delete can write the object back after the delete's remove; confirm answers 410, the row stays `removed`, and the sweep never sees it | incorporated: Task 7, Produces (confirm route): on the 410 path the route calls `remove([path], RECORDINGS_BUCKET)` once before answering — best effort, logged on failure, idempotent, no status change. Task 7 step 6: `routes.test.ts` case "confirm on a deleted recording → `remove` called once with that path and `RECORDINGS_BUCKET` → 410", plus "rejected `remove` still answers 410 and logs". No ripple: `remove` was already in Task 7 Consumes, and the confirm route was already in Task 8 Audits. Ruled-Out: clear |
| F2 | (nit, Task 18 + `crates/recorder-core/Cargo.toml`) without a `required-features` test entry, a plain `cargo test -p recorder-core` stops compiling once `contract_local.rs` lands | incorporated: Task 18, Files: Modify `crates/recorder-core/Cargo.toml` adding `[[test]] name = "contract_local"` with `required-features = ["contract-test"]` (the same task that creates `contract_local.rs`). Task 18 Verification: plain `cargo test -p recorder-core` compiles and passes without listing `contract_local`. Ripple: Task 18 now lists a file Task 16 also modifies — `Cargo.toml` was already in Files Touched, and Task 16 runs first, so no overlap or ordering change. Ruled-Out: clear |
