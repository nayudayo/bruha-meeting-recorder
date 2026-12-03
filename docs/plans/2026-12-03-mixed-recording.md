---
plan_type: full
---

# Mixed recording upload and default address (follow-up to 2026-12-01-meeting-recorder)

**Files Touched:**
- Recorder repo: `crates/recorder-core/src/mix.rs` (new), `crates/recorder-core/src/lib.rs`, `crates/recorder-core/src/naming.rs`, `crates/recorder-core/src/upload.rs`, `crates/recorder-core/src/manifest.rs`, `crates/recorder-core/tests/upload_worker.rs`, `crates/recorder-core/tests/contract_local.rs`, `app/src-tauri/src/uploader.rs`, `app/src-tauri/src/engine.rs`, `app/src-tauri/src/recovery.rs`, `app/src-tauri/src/settings.rs`, `app/src/` (settings view), `crates/recorder-cli/src/main.rs`, `e2e/recordings-flow.mjs`, `README.md`, `DESIGN.md`, this plan.
- bruhaOS repo (worktree `/Users/nayu/code/bruhaOS/.claude/worktrees/1175-mixed-recording`): `web/db/migrations/0034_recording_mixed_kind.sql` (new), `web/db/rollback/0034_down.sql` (new), `web/src/shared/domain/recordings.ts`, the recordings upload API routes, `web/src/app/(crm)/os/(app)/recordings/recordingItems.ts`, `web/src/app/(crm)/os/(app)/recordings/RecordingRow.tsx`, `web/playwright/recordingsSeed.mjs`, `web/DESIGN.md`, plus their tests.

**Intent / Optimizing-for:** outcome = bruhaOS holds one listenable audio file per meeting plus the speaker timeline; optimizing for the smallest change that delivers that and never loses a recording (two-track fallback) > extra features. Boundaries: no prod writes, no bruhaOS main commits, old rows keep working.
**Bedrock constraint & framing verdict:** staff listening in bruhaOS need both sides of the conversation in one file; the request targets exactly that (Direct).
**Symptom vs. Generator:** N/A — not a bug fix (a product change after the first live uploads).
**Reproduction grounding:** N/A — not a bug fix.

**Review note:** no bob round and no PLAN gate (hub-confirmed 2026-12-03: "no PLAN gate needed — go with the 4 tasks as written"). Each task gets isolated spec + code review.

**Request (hub dispatch, 2026-12-03, Nayu verbatim):** "why is it separate? and then the meeting audio doesn't have the audio from the mic? if its uploaded to the bruhaos, it should just include the single audio file + the timestamps for the speakers etc no?" Nayu's pick: "One mixed file + speakers". Also: preset the default bruhaOS address to `https://os.bruhaos.com` (field still editable); Nayu hit the empty-address trap.

**Hub confirmations (2026-12-03):** no PLAN gate; go with the 4 tasks below as written, including the two-track fallback when mixing fails and migration 0034 applied to the local DB only.

## Outcome Contract

- OBSERVABLE: after Stop, bruhaOS receives one audio file per recording (`<base> - recording.ogg`, mic + meeting mixed) plus the speaker timeline (`speakers.jsonl`, `speakers.vtt`) and `recording.json`. The Recordings row shows one "Download" for that audio; the speaker files sit under More. A fresh install already points at `https://os.bruhaos.com`.
- DOES NOT: re-mix recordings already uploaded (they keep their Mic and Meeting pills); change what lands on the Desktop (mic and meeting tracks stay there, plus the new mixed file); add transcription.
- EXISTING vs GOING-FORWARD: going forward only. Old rows still render with their existing buttons.
- TAKES EFFECT WHEN: the hub applies migration 0034 to prod (after Nayu's yes), deploys bruhaOS `feat/1175-mixed-recording`, and staff install the new builds from the GitHub Actions run.
- VERIFIED: unit tests for the mixer and the upload set; local e2e on PC3's shared stack; CI green. A real Meet call on Nayu's Mac is UNVERIFIED-LIVE.

## Locked Decisions

- One mixed mono Opus/Ogg file, 48 kHz, 32 kbps (the existing `EncoderOpts`), split into 40 MiB parts like the other tracks. Name: `<base> - recording.ogg`, part 2+ follow `naming.rs`.
- Upload set: `mixed` + `speakers_jsonl` + `speakers_vtt` + `manifest`. `mic` and `meeting` are not uploaded when the mix succeeds.
- Fallback (hub-confirmed): if mixing fails, upload `mic` + `meeting` as before, write the error to the log, and show a desktop notice. A recording is never lost because of the mixer.
- Default `server_url` = `https://os.bruhaos.com` when the settings file has no value (absent or null). The field stays editable; validation rules are unchanged.
- bruhaOS work goes on `feat/1175-mixed-recording` off `main` @ aa81dbe, worktree `/Users/nayu/code/bruhaOS/.claude/worktrees/1175-mixed-recording`. Never commit to bruhaOS main. Never write to prod.
- Migration `0034` widens `recording_files_kind_values` to add `'mixed'`. Additive, with a rollback per repo convention. Applied to the shared local DB (`127.0.0.1:55322/bruha_e2e`) only; the hub applies it to prod.
- Linux build/test runs in Docker (`scripts/docker-run.sh`), as in plan E1. Nothing is installed on PC3.

## Status

| # | Task | Status | Commit | Date |
|---|------|--------|--------|------|
| 1 | Mixer in recorder-core | done | 3a73caf | 2026-12-03 |
| 2 | Upload set, fallback, recovery, CLI and default address | done | 4106093 | 2026-12-03 |
| 3 | bruhaOS: migration 0034, `mixed` kind, single Download | done (0034 applied to the shared local DB only; prod apply is the hub's, before deploy) | bruhaOS be68c33 (53bbee5 + subtitle) | 2026-12-03 |
| 4 | e2e on the new set, CI and installers | done (E2E PASS, contract 5 passed, CI run 47049283257 green x6) | 543240c | 2026-12-03 |

## Task 1: Mixer in recorder-core

**Repo / branch:** recorder `worktree-spoke-1175-meeting-recorder`
**Purpose:** Turn the mic and meeting tracks of a finished recording into one mixed Opus/Ogg file.
**Files:**
- Create: `crates/recorder-core/src/mix.rs` (+ `pub mod mix` in `lib.rs`)
- Modify: this plan's header (Opera's commit, not sdd's; the header carries plan_type and Files Touched)
- Modify: `crates/recorder-core/src/naming.rs` only if a helper for the mixed file name is needed
- Test: unit tests in `mix.rs`; an integration test under `crates/recorder-core/tests/` if the ffprobe check from `encoder_ffprobe.rs` is reused
**Interfaces:**
- Produces: `mix::mix_tracks(mic_parts: &[PathBuf], meeting_parts: &[PathBuf], out_dir: &Path, base: &str) -> Result<MixOutcome, MixError>` with `MixOutcome { parts: Vec<PathBuf> /* written part paths in order */, leftover_work_dir: Option<PathBuf> /* work folder that could not be removed after a successful publish; the caller logs it */ }`. Either input list may be empty; both empty → `MixError::NoInput`. `mix::mix_tracks_with_opts(...)` is the same with a test-settable part cap.
- Produces (completion protocol, amended 2026-12-03 by Opera after review R1-C2): publishing writes a marker `naming::mixed_marker_file(base)` = `<base> - recording.mixed-complete` LAST, listing each part and its byte size. `mix::complete_parts(out_dir, base) -> Option<Vec<PathBuf>>` and `mix::is_complete(out_dir, base) -> bool` report a set as complete only when the marker is valid and every listed part exists at its recorded size. A set without a valid marker is incomplete and is remixed. Each mix clears stale `.mix-*` work folders in `out_dir` before it starts, so callers must never run two mixes into the same folder at once (Task 2 serializes).
- Consumes: the existing `ogg` + `opus` workspace deps and `encoder.rs` (`EncoderOpts`, the part-splitting writer). Reuse them; add no new dependency unless the existing ones cannot decode.
**Behaviour:**
- Decode each track's parts in order (Ogg pages → Opus packets → 48 kHz mono PCM), honouring pre-skip.
- Align both tracks from sample 0 of the recording (both tracks start at the recording clock's zero; verify in `capture`'s `TrackAligner` and say so in the return). Output length = the longer track; the shorter track is padded with silence.
- Mix: sum the two signals with fixed headroom and a peak limiter so the result never clips and neither source is attenuated to inaudibility. No per-file normalisation that could amplify noise.
- Encode with the same encoder settings and 40 MiB part limit; write atomically (temp file + rename) so a crash never leaves a half file under the final name.
- Streaming: decode, mix and encode in blocks; never hold a whole 2-hour recording in memory.
**Steps:**
- [ ] 1. Tests first: two synthetic tracks (440 Hz in mic, 1000 Hz in meeting, different lengths) → output decodes; length = longer input within one Opus frame; both tones present (Goertzel or FFT bin energy above a threshold in the overlap); no sample at or above full scale after decoding.
- [ ] 2. Tests: mic only; meeting only; meeting starts with silence; multi-part input; output spanning more than one part (lower the part limit in the test); corrupt part → error naming the file.
- [ ] 3. Implement `mix.rs`.
- [ ] 4. Run the suite in Docker.
**Verification:** `scripts/docker-run.sh -- cargo test -p recorder-core` passes, including the new mixer tests; `ffprobe` (in the image) reads the mixed file as Opus, mono, 48 kHz.

## Task 2: Upload set, fallback, recovery, CLI and default address

**Repo / branch:** recorder `worktree-spoke-1175-meeting-recorder`
**Purpose:** Upload only the mixed file and the speaker timeline; keep the separate tracks local; preset the address.
**Preconditions:** Task 1 passed.
**Files:**
- Modify: `crates/recorder-core/src/upload.rs` (new `mixed` kind; build the upload set), `crates/recorder-core/src/manifest.rs` (record the mixed track), `app/src-tauri/src/uploader.rs`, `app/src-tauri/src/engine.rs` (notice for the fallback), `app/src-tauri/src/recovery.rs` (a recovered recording is mixed before upload), `crates/recorder-cli/src/main.rs` (`upload` command uses the same path), `app/src-tauri/src/settings.rs` (default address), `app/src/` settings view if it shows "not set" text, `app/src-tauri/src/lib.rs` (`save_settings` stores the default for an empty box), `app/index.html` and `app/consent.html` (address placeholder and hint), `README.md`, `DESIGN.md`
- Test: alongside each file, plus `crates/recorder-core/tests/upload_worker.rs`
**Behaviour:**
- After Stop (and for a recovered recording), mix before upload, off the engine lock (the tray must stay responsive; see the Task 13 deadlock fix).
- Success → upload `mixed` + speakers + manifest. Failure → upload `mic` + `meeting` + speakers + manifest, log the error, show one notice ("Couldn't mix the audio; uploaded the two tracks instead." or close to it).
- If a mixed file already exists from an earlier attempt (retry, restart), reuse it only when `mix::complete_parts` returns `Some`; otherwise remix. Never decide by the presence of `<base> - recording.ogg` alone. The marker file is never uploaded.
- At most one mix per recording folder at a time (the uploader, a retry and recovery must not mix the same folder concurrently; `mix_tracks` clears other `.mix-*` work folders when it starts). Log `MixOutcome.leftover_work_dir` when it is `Some`.
- `upload_enabled = false` → no mixing for upload (the mixed file can still be written locally if that is simpler; say which in the return).
- `Settings::default().server_url = Some("https://os.bruhaos.com")`; a stored `null` reads as that default. Update the settings comment, the tests, the README ("First run") and DESIGN.md where they say the address starts empty.
**Steps:**
- [ ] 1. Tests: upload set on success; upload set on mixer failure; reuse of an existing mixed file; recovery path mixes; default address; stored null → default; an explicit user value is kept.
- [ ] 2. Implement.
- [ ] 3. Run the workspace suite in Docker; build the deb in Docker as before.
**Verification:** `scripts/docker-run.sh -- cargo test --workspace --features capture/mic,capture/system` passes.

## Task 3: bruhaOS: migration 0034, `mixed` kind, single Download

**Repo / branch:** bruhaOS `feat/1175-mixed-recording` (worktree `/Users/nayu/code/bruhaOS/.claude/worktrees/1175-mixed-recording`), off main @ aa81dbe
**Purpose:** Accept and show the mixed file; keep old rows working.
**ui_task:** yes (Recordings row). Load `frontend-design`, `web/DESIGN.md`, `ui-visual-review`.
**Files:**
- Create: `web/db/migrations/0034_recording_mixed_kind.sql`, `web/db/rollback/0034_down.sql` (match the repo's existing migration/rollback/verify convention exactly; read 0032 and its rollback first)
- Modify: the shared recordings domain (`web/src/shared/domain/recordings.ts` kind list, content types, download extension map), the upload API routes that validate kinds, `web/src/app/(crm)/os/(app)/recordings/recordingItems.ts` and `RecordingRow.tsx`, `web/DESIGN.md`, `playwright/recordingsSeed.mjs` if it seeds kinds
- Test: the existing recordings tests next to each file
**Behaviour:**
- `mixed` = `audio/ogg`, parts 1–20, download extension `.ogg`.
- Row with a `mixed` file: one pill labelled "Download" (with size, like Mic/Meeting today) for the mixed audio; `speakers_vtt`, `speakers_jsonl`, `manifest` under More. Multi-part mixed audio: follow how multi-part Mic/Meeting render today.
- Row without `mixed` (old rows): unchanged — Mic and Meeting pills as now.
- A row with both (a fallback upload never has both, but be safe): show Download for the mixed file and keep Mic/Meeting under More.
**Steps:**
- [ ] 1. Migration + rollback; apply 0034 to the shared local DB only (`127.0.0.1:55322/bruha_e2e`; confirm host and database before writing; never stop or reset the shared stack). Never touch prod.
- [ ] 2. Tests first for the kind list, the download extension, and the row items for: mixed-only, legacy mic+meeting, both.
- [ ] 3. Implement; `web/DESIGN.md` records the single Download pill.
- [ ] 4. Visual + functional review with `ui-visual-review` on the local dev server; keep the screenshots (they are the PREVIEW the hub asked for).
**Verification:** `pnpm test` in `web/` passes except the known `staticRoutes.test.ts` failure already on main; typecheck and lint per the repo; the visual review shows one Download on a mixed row and Mic/Meeting on a legacy row.

## Task 4: e2e on the new set, CI and installers

**Repo / branch:** recorder (e2e + CI); bruhaOS untouched unless the seed needs it
**Preconditions:** Tasks 2 and 3 passed.
**Files:**
- Modify: `e2e/recordings-flow.mjs` (expects `mixed` + speakers + manifest; asserts no `mic`/`meeting` row was created; downloads the mixed file and checks it is Ogg), `crates/recorder-core/tests/contract_local.rs` if it names kinds, `README.md` (live check text)
**Steps:**
- [ ] 1. Run the 3201 dev server from the bruhaOS `1175-mixed-recording` worktree (stop it afterwards), seed default mode, run the flow, then the contract test (contract after the flow; see README).
- [ ] 2. Push the recorder branch; confirm the `build.yml` run is green on all 6 jobs and the installer artifacts exist.
**Verification:** `node e2e/recordings-flow.mjs` → `E2E PASS`; `contract_local` passes; CI run id green ×6.

## Prior Art

- Mixing two PCM streams with headroom and a limiter is a few dozen lines on top of the existing `ogg` + `opus` decode/encode path; no new library. ffmpeg's `amix` is the reference behaviour, but the app must not depend on ffmpeg at run time.
