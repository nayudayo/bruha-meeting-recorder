---
plan_type: full
---

# Standalone app window, local Taglish transcription, live transcript, Chrome Web Store package (#1188)

**Request (hub dispatch 2026-12-03, Nayu verbatim):** "make it so that it won't be just the taskbar menu. it will be a really standalone application where you can see the meeting files (and make it so that the personal's also contain that mixed one) and then they will be able to transcribe it in their computer, they just need to download the specific engine for it that will be able to transcribe taglish perfectly. i think its a whisper model? ... they will be able to start the record on that app itself. so there will be support for mac, windows, and linux and then make it so that we will be having a live transcription of the current call directly but i think that needs a different local model itself etc just present the user possible engines/models to install etc that are free and used locally in their computer. have it plan but have the plan be executed all tier 1 for the extension we are going to be publishing that to chrome web store"

**Settled by Nayu (interaction model, via hub):**
- Entry point: a standalone app window. The tray stays as a second way in.
- Recording starts from the app.
- The library lists this computer's meeting folders and always includes the mixed file.
- Transcription runs locally, both for finished files and live.
- The user picks a free local engine and model, and the app downloads it. Nothing installs silently.
- The extension is packaged for the Chrome Web Store. Publishing it is Nayu's step.
- Execution: no PLAN gate and no bob review. Each task gets isolated spec and code review.
- Fork B (2026-12-03): finished-file transcripts also upload to bruhaOS. This needs migration 0035 (`transcript` kind), an append endpoint with the same recorder-key auth and owner check, and a client queue change. Each transcript also saves locally. The hub applies 0035 to prod before the deploy.

**Files Touched:**
- Recorder repo:
  - `crates/recorder-core/src/{library.rs (new), lib.rs, upload.rs, manifest.rs, naming.rs}`
  - `crates/transcribe/` (new crate)
  - `crates/capture/src/*` (live tap, only if needed)
  - `crates/recorder-cli/src/main.rs`
  - `app/src-tauri/src/{engine.rs, uploader.rs, lib.rs, tray.rs, settings.rs, models.rs (new), transcriber.rs (new), live.rs (new), library.rs (new)}`
  - `app/src-tauri/{tauri.conf.json, capabilities/*.json, Cargo.toml}`
  - `app/{index.html, main.html (new)}`, `app/src/*` (new views)
  - `extension/{manifest.json, package.json, vite.config.ts}`
  - `scripts/{build-store-extension.mjs (new), build-host.mjs, fetch-test-models.mjs (new, Task 2: fetches and SHA256-checks the test models)}`
  - `crates/native-host/src/install.rs`
  - `store/` (new: listing text, privacy policy, justifications, assets)
  - `e2e/*`, `.github/workflows/build.yml`, `docker/linux-build.Dockerfile`, `README.md`, `DESIGN.md`, this plan
- bruhaOS repo (worktree `/Users/nayu/code/bruhaOS/.claude/worktrees/1188-transcripts`, branch `feat/1188-recording-transcripts` off main @ be68c33):
  - `web/db/{migrations,rollback,verify}/0035_*`
  - `web/src/shared/domain/recordings.ts`
  - `web/src/shared/db/recordings.ts`
  - `web/src/app/(crm)/os/api/recordings/[id]/files/route.ts` (new)
  - `web/src/app/(crm)/os/(app)/recordings/*`
  - `web/test-pg/recordings.pg.test.ts`
  - `web/playwright/recordingsSeed.mjs`
  - `web/DESIGN.md`
  - their tests

**Intent / Optimizing-for:**
- Outcome: staff open one app to record, browse their meetings, and get a usable Taglish transcript, while the call runs and afterwards. Nothing leaves the computer except the recording upload and its transcript.
- Optimizing for: working end to end on all three OSes with free local models, plus honest speed and quality labels. That beats extra engines or features.
- Boundaries:
  - No paid or cloud engines.
  - No silent installs.
  - No prod writes.
  - No bruhaOS main commits.
  - No new host toolchains on PC3; Linux builds and tests run in Docker.

**Bedrock constraint & framing verdict:** staff need searchable meeting text in Taglish without sending audio to a third party. The request targets exactly that (Direct).

**Symptom vs. Generator:** N/A, not a bug fix.

**Reproduction grounding:** N/A, not a bug fix.

**Review note:** no bob round and no PLAN gate (hub-settled). Every task gets isolated spec and code review. UI tasks keep their screenshots as the preview.

## Outcome Contract

- **OBSERVABLE:** the app opens a window with four views:
  - **Library:** every meeting on this computer, with the mixed audio playable and its transcript status.
  - **Record:** start, pause and stop, plus an optional live transcript.
  - **Engines:** the model list with size, speed, quality and license, plus Download and Delete.
  - **Transcript view:** text with times and speaker names.

  Transcribe writes `<base> - transcript.txt/.vtt/.json` beside the recording and uploads the VTT to bruhaOS, where it shows under More. The Chrome Web Store zip and its listing assets sit in `store/`.
- **DOES NOT:**
  - Re-transcribe old recordings on its own; the user starts each one.
  - Ship model files in the installer.
  - Translate.
  - Publish the extension.
  - Use paid or cloud services.
- **EXISTING vs GOING-FORWARD:**
  - Existing local recordings appear in the Library and can be transcribed on demand.
  - An existing recording with no mixed file gets one when the user opens it or transcribes it; recordings are not mixed on scan.
  - Transcripts reach bruhaOS only for recordings already uploaded by this app (needs the server recording id).
- **TAKES EFFECT WHEN:**
  - The hub applies 0035 to prod, then deploys the bruhaOS branch.
  - Staff install the new builds.
  - Each user downloads a model.
  - Nayu publishes the extension and gives back the store item ID, then a rebuild adds that ID to the native host's `allowed_origins`.
- **VERIFIED:**
  - Unit tests.
  - A Docker run that transcribes a real Tagalog/English clip with a real small model.
  - The local e2e with a transcript append.
  - Green CI on 3 OSes.
  - Rendered UI screenshots.
  - UNVERIFIED-LIVE: Metal speed on a real Mac, a real Meet call with live transcript, Windows and macOS runtime of the window.

## Engine and model shortlist (from research 2026-12-03)

Engine: **whisper.cpp via `whisper-rs` 0.16** (Unlicense crate, MIT whisper.cpp). GPU builds:
- macOS Apple Silicon: `metal`.
- Intel Mac: CPU.
- Windows and Linux: CPU in v1. Vulkan/CUDA would be a later opt-in build.

Excluded engines:
- Vosk: its Tagalog model is CC-BY-NC-SA.
- sherpa-onnx streaming: no Tagalog model.
- faster-whisper: needs Python.

Models are downloaded from `https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-<name>.bin` and pinned by SHA256 (the HF LFS oid). All model weights are MIT.

| Catalogue id | Use | Size | Tagalog WER (FLEURS) | Default |
|---|---|---|---|---|
| `large-v3-turbo-q8_0` | Finished files | 874 MB | 11.1 (fp16) | default for files |
| `large-v3` | Finished files, best | 3.10 GB (≈3.9 GB RAM) | 10.6 | — |
| `medium-q5_0` | Low-RAM files | 539 MB | 16.5 | — |
| `large-v3-turbo-q5_0` | Live on Apple Silicon / GPU | 574 MB | ~11 (unquantized figure) | default for live with Metal |
| `small-q8_0` | Live on CPU-only | 264 MB | 25.6 | default for live on CPU |
| `silero-v6.2.0` (VAD) | Required by every model | 885 KB | — | downloads with the first model, after the user says yes |

Speed labels show measured real-time factors only. Until a Mac and Windows measurement exists, the UI says "speed: measured on first use". On first use, the app times the transcription and stores the measured real-time factor per model on this computer. It never shows an invented number.

## Locked Decisions

1. Mixing always runs after Stop, whether or not upload is on, so the personal folder always has `<base> - recording.ogg`. The uploader reuses the finished mix (`mix::complete_parts`). The one-mix-per-folder lock (`.mix.lock`) is shared.
2. Transcript outputs sit beside the recording and are written atomically:
   - `<base> - transcript.txt`: lines of `[hh:mm:ss] Speaker: text`, speaker taken from the D13 speakers sidecar by time overlap, otherwise no name.
   - `<base> - transcript.vtt`.
   - `<base> - transcript.json`: segments, model id, language `tl`, created_at, measured RTF.
   - `<base> - live transcript.vtt`: the live draft, local only.
3. Transcription runs in one worker at a time, with a queue, progress and cancel. Language is forced to `tl` (Whisper's Tagalog code handles Taglish best per prior art). Silero VAD is on. An optional prompt carries speaker names from the sidecar to bias spellings.
4. Downloads:
   - Only the catalogue above, over HTTPS to `huggingface.co`. Redirects are allowed only to https hosts ending in `.hf.co` or `huggingface.co`.
   - Streamed to `<app_data_dir>/models/<id>.bin.part`, resumable with Range, SHA256-checked before rename.
   - Free disk is checked before start. Cancel and Delete are available.
   - Nothing downloads without a click.
5. Live transcription is opt-in per recording (a toggle in Record, default Off):
   - The meeting and mic PCM are mixed, resampled to 16 kHz and VAD-gated into chunks of up to 15 s, then run with the live model.
   - If the worker falls more than 30 s behind, it drops the backlog and shows "Live transcript is behind; the full transcript after Stop will be complete."
   - Live text is a draft. Finishing a recording offers "Transcribe now" with the file model.
6. Upload: the transcript VTT uploads as file kind `transcript` (content type `text/vtt`, already in the bucket allowlist, so the bucket config does not change).
   - The recording's server id is saved in `recording.json` or the upload queue when the first create succeeds.
   - The transcript then goes through the append endpoint once the recording is ready.
   - A re-transcribe replaces the server transcript (amended 2026-12-03 after Task 5: each append takes the next free part of kind `transcript`; the row shows only the newest confirmed one).
   - "Upload after recording" Off also skips transcript upload.
7. Append endpoint `POST /os/api/recordings/{id}/files`:
   - Recorder key auth. Only the recording's owner may append.
   - Kinds allowed: `transcript` only.
   - The same size cap, MIME check and daily budget as create.
   - Returns signed upload targets. Confirm uses the existing confirm route.
   - Replacing an existing ready transcript marks the old object for removal after the new one is confirmed.
   - Amended 2026-12-03 after Task 5, because `bruha_app` may update only `status`/`pending_since` and the (recording, kind, part) key stays unique:
     - A replace inserts the next free part (N+1) instead of rewriting part 1.
     - A recording holds at most 20 transcript versions over its life; after that append answers 409 `too_many_versions`.
     - The create call refuses `transcript` (`RECORDING_CREATE_KINDS`), so transcripts arrive only through append.
     - The request-body reader is shared by both routes in `_lib/http.ts`.
   - Tests cover signed-out, other-owner, wrong kind, too large, and missing recording.
8. Window: one main window `main` (vanilla TS + vite like the existing windows, bruhaOS os look per D9 and DESIGN.md).
   - Library is the default view.
   - The tray gets "Open Bruha Recorder" and opens the window.
   - Closing the window keeps the app in the tray while a recording runs; otherwise it closes the window only.
   - Audio playback uses Tauri's asset protocol, scoped to the recordings root only.
9. Chrome Web Store:
   - A store build drops `key` from the manifest.
   - The native host's `allowed_origins` lists the dev ID plus an optional store ID from a build-time setting (`BRUHA_STORE_EXTENSION_ID`, read by `build-host.mjs` and the install code). Empty means dev only.
   - Nayu uploads a draft, reads the item ID, and the hub or spoke rebuilds with it.
   - The listing text, privacy policy and permission justifications (`nativeMessaging`, `tabs`, host `meet.google.com`) live in `store/`.
10. No new host toolchains on PC3. whisper-rs builds in the Docker image (add clang/libclang to the image only if bindgen needs it) and in CI on all three OSes.

## Status

| # | Task | Status | Commit | Date |
|---|------|--------|--------|------|
| 1 | Always mix after Stop; local library index | done | c1a4cd3 | 2026-12-03 |
| 2 | Transcription crate (whisper-rs) and CLI | done | 754e6e5 | 2026-12-03 |
| 3 | Model catalogue and downloader | done | b86fe55 | 2026-12-03 |
| 4 | Live transcription pipeline | done | 1c35803 | 2026-12-04 |
| 5 | bruhaOS: migration 0035, transcript kind, append endpoint | done (0035 applied to the shared local DB only; prod apply is the hub's, before deploy) | bruhaOS 1869708 | 2026-12-03 |
| 6 | Client: transcript upload via append | done | e2c8842 | 2026-12-04 |
| 7 | App window: Library, Record, Engines, Transcript, Live views | done (window runtime on macOS, Windows and Linux UNVERIFIED by operator decision) | de340b2 | 2026-12-04 |
| 8 | Security Audit: downloader, asset scope, IPC, append endpoint | done (0 critical/high; 1 MEDIUM fixed in bruhaOS: retired transcript upload URLs bypassed the daily budget → budget counts live-URL rows at the cap, delayed finalise + re-remove, transcript cap 5 MB, sweep orders finalisable first; local only, never pushed. Hardening not fixed: model load checks size not SHA; no per-window command scoping) | bruhaOS 8fc7da6, b1eb260 | 2026-12-04 |
| 9 | Chrome Web Store package and listing | done (Publishing, the privacy policy page and the store item ID are Nayu's; placeholders listed in `store/`) | 8f9270f | 2026-12-04 |
| 10 | e2e, docs, CI installers, screenshots | code done; CI installers BLOCKED (GitHub billing, run 47192338945) | d8dcbb1 | 2026-12-04 |
| 11 | Mic failure and mic-switch recovery (added 2026-12-03; runs after Task 3, before Task 4) | done | 9f401a0 | 2026-12-04 |
| 12 | In-app updates (added 2026-12-04) | done (release path verified by Opera on the v0.2.0 tag run) | a21c0ca | 2026-12-05 |
| 13 | Fix two flaky CI tests (added 2026-12-05) | done | ef90b35 | 2026-12-05 |
| 14 | Fix the engine test timing flakes (added 2026-12-05) | done | 21d8858 | 2026-12-05 |

## Task 1: Always mix after Stop; local library index
**Repo:** recorder.
**Files:**
- `crates/recorder-core/src/library.rs` (new, plus `lib.rs`)
- `app/src-tauri/src/engine.rs`, `uploader.rs` (mix trigger)
- `app/src-tauri/src/library.rs` (new commands)
- tests
**Produces:**
- `library::scan(root: &Path, queue: &UploadQueue) -> Vec<LibraryEntry>` (amended after review: the scan reads queue state through a parameter). `LibraryEntry { folder, base, title, started_at, duration_ms, source, status: ManifestStatus, mixed: Option<Vec<PathBuf>>, tracks, speakers: bool, transcript: TranscriptState, live_transcript: bool, upload: UploadState }`.
- The scan reads `recording.json`, `mix::complete_parts`, transcript files and the upload queue. It never mixes or writes.
- A post-Stop step that mixes under the folder lock, whether or not upload is on.
- A command `ensure_mixed(folder)` for older recordings, run when the user plays or transcribes one.
- Tauri commands `library_list` and `library_reveal(folder)` (opens in Finder/Explorer).
**Tests:**
- Scan over fixture folders: complete, interrupted, no mix, mix with no marker, transcript present.
- Upload Off still produces a mix after Stop.
- The uploader reuses the post-Stop mix (no second mix).

## Task 2: Transcription crate and CLI
**Repo:** recorder.
**Files:**
- `crates/transcribe/` (new: `lib.rs`, `decode.rs`, `vad.rs`, `writers.rs`, `speakers.rs`)
- `Cargo.toml` workspace
- `crates/recorder-cli/src/main.rs` (`transcribe` subcommand)
- `docker/linux-build.Dockerfile` (only if libclang is needed)
- `.github/workflows/build.yml` (test features)
**Produces:**
- `transcribe::transcribe_file(audio_parts: &[PathBuf], speakers: Option<&Path>, model: &Path, vad: &Path, opts: &TranscribeOpts, progress: &dyn Fn(f32), cancel: &AtomicBool) -> Result<Transcript, TranscribeError>`.
- `Transcript { segments: Vec<Segment{start_ms,end_ms,text,speaker:Option<String>}>, model_id, language, rtf }`.
- `transcribe::write_outputs(dir, base, &Transcript) -> Result<Outputs>`, atomic.
- `TranscribeOpts { language: "tl", threads, use_gpu, initial_prompt: Option<String>, model_id }` (amended after review: `model_id` added so the transcript records it; `Transcript` also carries `created_at` for the JSON, and `recorder-core` exposes `mix::PartsDecoder` + `mix::SAMPLE_RATE` so the decode path is shared, not copied).
- Decoding reuses recorder-core's Ogg/Opus decoder (the `mix.rs` decode path), resampled 48 kHz → 16 kHz.
- whisper-rs 0.16, with the `metal` feature on macOS targets only.
**Tests:**
- Decode and resample length.
- Speaker overlap merge.
- Writers (VTT format validity, TXT lines, JSON schema).
- Cancel stops within one segment.
- An `#[ignore]` integration test, run in Docker with `ggml-small-q8_0.bin` and silero downloaded to `tmp/` at test time (env `BRUHA_TEST_MODEL_DIR`). It transcribes a short spoken clip and asserts non-empty text and monotonic times. Use a public-domain or self-made clip; never use real meeting audio.
- CI builds the crate on all three OSes.

## Task 3: Model catalogue and downloader
**Repo:** recorder.
**Files:** `app/src-tauri/src/models.rs` (new), `app/src-tauri/src/lib.rs` (commands), `Cargo.toml` (only an already-used HTTP client, i.e. reqwest rustls, plus sha2; amended after review: also `fs4` pinned for portable free-disk space, since std has none), tests.
**Produces:**
- A static catalogue. Each entry has: id, label, use, url, sha256 (full value, fetched from the HF API at task time and pinned), size bytes, license, Tagalog WER and its source, and `needs: [silero]`.
- Commands: `models_list` (catalogue + installed + measured RTF), `model_download(id)` (with progress events), `model_cancel(id)`, `model_delete(id)`, `model_set_default(use, id)`.
- Storage: `<app_data_dir>/models/`.
- The rules in Locked Decision 4: host allowlist on every redirect hop, Range resume, SHA256 verify then rename, free-space check.
**Tests (against a local fake server):**
- Resume after a cut.
- A SHA mismatch deletes the part file and errors.
- A redirect to a host outside the allowlist is refused.
- Cancel.
- Delete.
- The free-space refusal.

## Task 4: Live transcription pipeline
**Repo:** recorder.
**Files:**
- `app/src-tauri/src/live.rs` (new)
- `engine.rs` (tap and toggle)
- `crates/transcribe/src/stream.rs` (VAD chunker)
- `crates/capture` (only if a PCM tap point is missing)
- tests
- Amended 2026-12-04 while building it, none of them a scope change:
  - The tap needed no `crates/capture` change: it sits in the engine's per-track writer, after the aligner.
  - `crates/transcribe/src/{whisper.rs, decode.rs, writers.rs, lib.rs}`: the file run and the live run share one parameter builder; the resampler hands out its output as it goes; `write_live_vtt`.
  - `crates/transcribe/tests/live_real.rs` (ignored, real model).
  - `crates/recorder-core/src/mix.rs`: `MIX_GAIN` and `limit` are public, so live mixes the way the finished mix does.
  - `app/src-tauri/src/{lib.rs, settings.rs}` and `Cargo.toml`: commands `live_get`, `live_set`, `live_set_default`; the `live_transcript` setting; the `transcribe` dependency.
**Produces:**
- `transcribe::stream::Chunker`: feeds 16 kHz f32 and yields speech chunks of up to 15 s, using whisper-rs VAD or energy fallback if VAD streaming is unavailable in whisper-rs 0.16. Say which in the return.
- A live worker thread with a bounded queue. Events `live_segment{start_ms,end_ms,text}` and `live_status{behind_ms}`.
- On Stop, the live text is written to `<base> - live transcript.vtt`.
- The toggle lives in settings (`live_transcript: bool`, default false) plus a per-recording override from the Record view.
- The rules in Locked Decision 5.
**Tests:**
- The chunker on synthetic speech/silence.
- The backlog drop at 30 s.
- The live VTT is written on Stop.
- Recording stays unaffected when the live worker errors: the recording continues and a notice shows.

## Task 5: bruhaOS: migration 0035, transcript kind, append endpoint
**Repo:** bruhaOS worktree `1188-transcripts` (off main be68c33). Local only, never pushed.
**Files:** the bruhaOS files listed under Files Touched.
**Produces:**
- Migration 0035 adds `'transcript'` to `recording_files_kind_values`, with rollback and verify like 0034.
- The domain kind `transcript`: `text/vtt`, `.vtt` download extension, label "Transcript".
- The append route, per Locked Decision 7.
- The row shows "Transcript" in More, above the names files.
- The seed gets one row with a transcript.
- Apply 0035 to the shared local DB only. Confirm host and DB first.
**Tests:**
- Unit tests for the route: signed-out 401, other-owner 403/404 (match house pattern), wrong kind 400, too large 400/413, missing recording 404, success returns targets.
- Replace flow.
- pg test that the CHECK accepts `transcript`.
- Row items.
- Visual review screenshots of a row with a transcript.

## Task 6: Client: transcript upload via append
**Repo:** recorder.
**Preconditions:** Tasks 2 and 5 passed.
**Files:** `crates/recorder-core/src/upload.rs`, `manifest.rs` (server id), `app/src-tauri/src/uploader.rs`, `app/src-tauri/src/transcriber.rs` (new: queue + worker that calls Task 2 and then enqueues the upload), tests, README.
**Produces:**
- The server recording id is saved after the first create succeeds. Older recordings without an id skip transcript upload and show "Transcript saved on this computer" in the Library.
- An `Append` queue item that runs append → PUT → confirm, with the same retry and backoff rules.
- A re-transcribe re-uploads and replaces.
**Tests:**
- Fake-server append success.
- Retry.
- Signed-out and other-owner errors map to clear messages.
- A missing server id skips with a reason.
- Upload Off skips.

## Task 7: App window: Library, Record, Engines, Transcript, Live
**Repo:** recorder.
**ui_task:** yes. Load `frontend-design`, the recorder `DESIGN.md` and `ui-visual-review`.
**Files:**
- `app/main.html` (new), `app/src/{main.ts, views/*.ts}` (new), `app/src/api.ts` (commands + dev mock for every new command), `app/src/styles.css`
- `app/src-tauri/src/{lib.rs, tray.rs}`, `tauri.conf.json` (main window, asset protocol scope = recordings root), `capabilities/main.json`
- `DESIGN.md`
- Amended 2026-12-04 (review round 1, accepted): also `app/src-tauri/src/window.rs` (new: the thin window commands), `app/src/{dom,format,player,sentences,services,store,mock}.ts` and `format.test.ts`, `sentences.test.ts` (new), `app/src/window.css` (window styles, instead of `styles.css`), `app/vite.config.ts`, `app/tsconfig.json`, the `test` script in `app/package.json`, `app/src-tauri/Cargo.toml` and `Cargo.lock` (`protocol-asset` feature).
**Produces:**
- **Library:** list, search box, per-row play/pause of the mixed file, transcript status, Transcribe button, Open folder.
- **Transcript view:** segments with times and speakers, Copy, Open file.
- **Record:** Start/Pause/Stop, title, elapsed, live toggle, live transcript panel.
- **Engines:** catalogue cards with size, use, license, Tagalog WER, measured speed; Download with progress, Cancel, Delete, Set default.
- **Settings:** the existing settings embedded as a view or linked.
- Empty and error states for every view.
- Keyboard focus order.
- The tray "Open Bruha Recorder" item.
**Verification:**
- Visual review at 1100×720 and 800×600, light and dark if the app supports it, using the dev mock.
- Functional checks: start/stop, download progress and cancel, transcribe progress.
- Keep the screenshots for the DONE.

## Task 8: Security Audit (`task_type: security-audit`)
**Scope:**
- The downloader (TLS, redirects, path, SHA).
- Asset-protocol scope.
- New Tauri commands (path traversal in `library_reveal`/`ensure_mixed`/transcribe: the folder must sit under the recordings root).
- Model files as untrusted input to whisper.cpp (only pinned SHA files load).
- Live worker resource limits.
- The bruhaOS append endpoint (auth, owner, budget, replace race).
- Store zip contents (no key, no secrets).

Fix MEDIUM and above through an sdd fix task, as before.

## Task 9: Chrome Web Store package and listing
**Repo:** recorder.
**Files:**
- `scripts/build-store-extension.mjs` (new): builds `extension/dist`, writes the manifest without `key`, zips to `store/bruha-recorder-extension-<version>.zip`.
- `crates/native-host/src/install.rs` and `scripts/build-host.mjs`: `allowed_origins` = dev ID + optional `BRUHA_STORE_EXTENSION_ID`.
- `store/`: `listing.md` (name, summary ≤132 chars, description), `privacy-policy.md`, `permissions.md` (single purpose, one justification each for nativeMessaging, tabs and the meet.google.com host access; no remote code; data use), `assets/` (icon 128, screenshots 1280×800 ×3 rendered from Meet fixtures plus the app window, small promo tile 440×280).
- `README.md` "Publish to Chrome Web Store" steps for Nayu.
- Amended 2026-12-04 (support files the task needed, found in spec review): `scripts/lib/store-package.mjs` and `.d.mts` (package rules, zip writer, store ID check), `extension/icons/icon-{16,32,48,128}.png` (the store reads the 128 icon from the zip, so the manifest now names icons), `extension/manifest.json` and `extension/vite.config.ts` (icons), `extension/src/store-package.test.ts` (the tests below), `crates/native-host/tests/host_binary.rs`, and a `store/*.zip` line in `.gitignore`.
**Tests:**
- The store manifest has no `key` and keeps the permissions.
- `allowed_origins` contains both IDs when set and only the dev ID when unset.
- The zip contains only `dist` files.

## Task 10: e2e, docs, CI installers, screenshots
**Repo:** recorder (bruhaOS worktree only as the dev server, from `1188-transcripts`).
**Steps:**
1. Extend `e2e/recordings-flow.mjs`: after the mixed upload, append a transcript VTT, confirm it shows under More, download it, and check the signed-out and other-owner append cases. Point every run at the local server explicitly.
2. Run the Docker transcription integration test with small-q8_0 on a self-made clip.
3. Update README (Engines, Transcription, Live, Store, operator steps) and DESIGN.md.
4. Push. CI must be green on 6 jobs, with installers for 3 OSes plus `chrome-extension` and a new `chrome-web-store` artifact (the store zip and assets).
5. Collect the app-window screenshots from Task 7 for the DONE.

## Task 11: Mic failure and mic-switch recovery

**Added:** 2026-12-03 by hub dispatch. Nayu, verbatim: "add an error management for this in the meeting recorder: if i change mics/the current mic is failing, it should properly fix the shit when the mic returns from my side because the json says taht the shit failed because of the mic failing".
**Repo:** recorder. Runs after Task 3 and before Task 4, because both touch the capture and engine path.
**Files:**
- `crates/capture/src/*`: the mic source, the per-OS device-change handling, `align.rs`.
- `crates/recorder-core/src/{manifest.rs, state.rs}`.
- `app/src-tauri/src/{engine.rs, tray.rs, recovery.rs}`.
- `crates/recorder-cli/src/*`: only if it shares the failing path (amended: `main.rs` and `live.rs` record `mic_gaps`).
- `crates/recorder-core/src/{mix.rs, library.rs, upload.rs}` and `app/src-tauri/src/{library.rs, uploader.rs, recovery.rs}` (amended: the mixer's damaged-mic tolerance and the new manifest field and mixer event have to compile through these).
- `crates/capture/src/recover.rs` (new: the mic reopen supervisor).
- `README.md`, `DESIGN.md`.
- Tests.

**Behaviour:**
1. **Find the cause first.** Locate the code that marks a whole recording failed or interrupted when the mic stream errors, or when the device disappears or changes. Quote the warning or status text it writes into `recording.json`.
2. **A mic error never fails the recording.** The meeting track keeps recording. The mic source:
   - re-opens with backoff, either on the same device when it returns or on the current default input;
   - fills the gap with silence through the aligner, so both tracks stay on one clock and the mix stays aligned.
3. **Manifest.** `recording.json` records each mic gap as `{start_ms, end_ms, from_device, to_device, reason}`. It keeps status `Complete`, not failed. A gap still open at Stop closes at the stop time.
4. **Notices.** Show one plain notice per gap, for example "Mic disconnected. Recording continues." and later "Mic back (<device>) at 12:04". The tray line shows the gap while it is open. Never show one notice per retry.
5. **Device-change sources differ per OS:**
   - macOS: the CoreAudio default-device / device-alive listeners.
   - Windows: WASAPI `IMMNotificationClient` (default device changed, device removed).
   - Linux: PulseAudio server/source events, or stream failure.
   - Where a native listener is not practical, a stream-error-triggered reopen with periodic default-device polling is acceptable. Name which one each OS uses.
6. **Recordings already marked failed by a mic error.** Check what such a folder holds: are the parts readable, and is the meeting track whole? If the files are usable, `ensure_mixed` and the upload path must accept them. Any status check that blocks them is relaxed for this reason only. The Library will show them as interrupted, with Transcribe and Upload available. Report what you found either way.

**Tests:**
- A simulated mic source that errors mid-stream, then returns. The recording completes, the gap is in the manifest, the mic track has silence for the gap, and the mixed length equals the meeting length.
- A device change mid-stream reopens on the new default.
- No mic back before Stop. The recording completes with an open gap closed at Stop.
- Notice dedupe: one notice per gap.
- An old manifest with a mic-failure status is accepted by mix and upload.
- Per-OS listener code compiles in CI on all three OSes. Runtime device switching on real hardware is UNVERIFIED-LIVE (Nayu).

## Task 12: In-app updates (added 2026-12-04)

**Added:** 2026-12-04 by hub dispatch. Nayu, verbatim: "auto updated on the app itself so that they won't have to redownload ... they can just click on a button to auto-update".
**Repo:** recorder. UI task (`ui_task: true`).
**Files:**
- `app/src-tauri/src/updates.rs` (new), `lib.rs`, `Cargo.toml`, `tauri.conf.json`, `Cargo.lock`.
- `app/src-tauri/tests/fixtures/updater/*` (new: a throwaway test key's public half, a signed fixture file and its signature; the secret half was deleted).
- `app/{main.html}`, `app/src/{updates.ts (new), api.ts, services.ts, mock.ts, main.ts, dom.ts, sentences.ts, sentences.test.ts, window.css}`.
- `scripts/{make-release-feed.mjs, lib/release-feed.mjs, release-feed.test.mjs}` (new), `.github/workflows/build.yml`.
- `.gitattributes` (new: keeps the signed fixture byte-exact on a Windows checkout).
- `README.md`, `DESIGN.md`, this plan.

**Behaviour:**
1. The Tauri updater plugin (`tauri-plugin-updater` 2.14.1, pinned) with a Rust-side command set. The window gets no `updater:*` permission.
2. Endpoint `https://github.com/nayudayo/bruha-meeting-recorder/releases/latest/download/latest.json`. The committed public key is in `tauri.conf.json`. `bundle.createUpdaterArtifacts` is `true`. Windows `installMode` is `passive`.
3. The app checks once at launch, silently. The sidebar has a "Check for updates" row. A newer version shows "Update available (vX.Y.Z)" and an Update button. Nothing installs until the user presses it. The window shows progress, then the app restarts into the new version.
4. No download-install or restart while a recording is running, paused or being saved. The button is off with "Finish the recording to update." The install command refuses too, before the download and again right before the install.
5. Errors are one plain sentence. The raw error goes to the log.
6. The dev mock (`app/src/mock.ts`) covers up to date, update available, downloading, recording blocks the update, and error.
7. The release workflow, on a pushed tag `v*`: the `bundle` legs build and sign (the two repository secrets), a `release` job (the only one with `contents: write`) publishes one Release with the installers, the signed updater artifacts and `latest.json` (`darwin-aarch64` app.tar.gz, `windows-x86_64` NSIS setup .exe, `linux-x86_64` AppImage). `latest.json` is built by `scripts/make-release-feed.mjs`, not by `tauri-action`.
8. Version 0.2.0 in `tauri.conf.json` and the app `Cargo.toml` (a test keeps them equal).
9. README "Updates": how staff update, never during a recording, how to cut a release, and that the first install still shows the unsigned-app warning.

**Must not:** auto-install without a click; update during a recording; generate a key or handle a secret beyond naming the two secrets in the workflow; push a `v*` tag; change bruhaOS.

**Verification:**
- Rust (Docker): the recording guard (refused while recording, paused or saving; no download started), a recording that starts mid-download stops the install, config sanity (public key is a well-formed minisign key, endpoint, `createUpdaterArtifacts`, version equals `Cargo.toml`, the window has no updater permission).
- Signature: a file signed with a throwaway key verifies through the plugin's own `Update::download` and `Update::verify`; the same file with one byte changed is refused; the real public key refuses the throwaway signature.
- Older build sees 0.2.0: a mock app at 0.1.0 checks a local HTTP feed serving a 0.2.0 `latest.json` and is offered 0.2.0; equal and older feeds offer nothing. No GitHub involved.
- Window: every state rendered from the dev mock, light and dark, at 1100 and 800 wide (`ui-visual-review`, two rounds).
- CI: build.yml green on the branch; no `v*` tag is pushed by this task.

**Known limit (accepted in review):** the second recording check and the install are not one atomic step, so a recording that starts in the few milliseconds between them is not stopped.

## Task 13: Fix two flaky CI tests (added 2026-12-05)

**Added:** 2026-12-05 by hub dispatch. Two tests failed on CI runs of the v0.2.0 tag and passed on rerun.
**Repo:** recorder. Test-only, no feature change, no tag work.
**Files:** `app/src-tauri/src/live.rs`, `crates/native-host/tests/host_binary.rs`, `crates/native-host/Cargo.toml` (a test-only second bin target), this plan.

**Causes (both confirmed by observation, not by reading):**
1. `live::tests::finish_with_a_busy_model_saves_what_is_ready_cancels_the_model_and_lets_it_go` failed on Windows at `remove_dir_all` (os error 145, directory not empty). `LiveSession::finish` gives up on a busy model, sets `abandoned` and writes the draft itself. The abandoned recognizer thread then ended its loop, dropped the model and ran `inner.write_vtt()` anyway, a second temp-file-then-rename write into the folder the test was deleting. It was also a product bug: a late write could bring back a draft the engine had removed. Fix: `run_recognizer` writes nothing once `abandoned` is set. The test parks the thread in the model's `Drop`, deletes the draft, lets the thread go, waits until both session threads have ended (the test becomes the only owner of `events`), and asserts the draft did not come back. Without the fix it fails 3 of 3 runs.
2. `crates/native-host/tests/host_binary.rs` (`a_framed_message_reaches_the_socket...`, `an_oversized_frame_is_refused...`, `a_message_with_a_line_break_is_refused`) failed on Windows and twice on Ubuntu with `app_not_running`. The tests were not sharing an endpoint, and the listener was bound before the host spawned. The host under test was sometimes the wrong binary. `CARGO_BIN_EXE_bruha-recorder-host` is `target/debug/bruha-recorder-host`, and `tauri-build` (the app crate's build script) copies the release host there as the app's sidecar. Whichever write lands last wins. A release host ignores `BRUHA_RECORDER_SOCKET` on purpose (`socket::override_value` honours it only under `debug_assertions`), so it connected to the per-user pipe or socket (`bruha-recorder-<user>`), which does not exist, and answered `app_not_running`. Observed on a failing Windows CI run: the host's interprocess name was `NamedPipe("\\.\pipe\bruha-recorder-runneradmin")` although `BRUHA_RECORDER_SOCKET` was set, and a plain open of the test's own pipe succeeded at the same instant. This also explains why it failed per run, and all three listener tests together. Fix: the tests run a second bin target of the same program, `bruha-recorder-host-test`, a name nothing else writes. Production code is unchanged.

Two earlier theories were measured and rejected: a CPU-starved accept thread (a `WaitNamedPipeW` readiness wait did not change the failure rate: 3 of 5 runs still failed) and a transient pipe-visibility delay.

**Verification:** `host_binary` and the live test repeated in Docker; full `cargo test -p bruha-recorder` and `-p native-host`; CI build.yml run on the branch, Windows job repeated.

## Task 14: Fix the engine test timing flakes (added 2026-12-05)

**Added:** 2026-12-05 by hub dispatch. Three engine tests failed on slower CI runners (macOS runs 47401521051 and 47411890324, Windows run 47410413156).
**Repo:** recorder. Test-only, no feature change, no tag work.
**Files:** `app/src-tauri/src/engine.rs` (the `tests` module only), this plan.

**Causes (no product bug; all three tests assumed the wall clock they sleep on is the clock the engine records on):**
1. macOS, `a_mic_that_fails_and_returns_keeps_the_recording_complete_and_the_gap_is_silence`, `engine.rs:2146` "the mic before the gap is sound". The test ticked a fixed 500 ms, then failed the mic, then checked `rms(100 .. gap.start - 100)`. The aligner places each block at its `captured_at`, so a first block that arrives late leaves leading silence, and that window held mostly silence. Reproduced by delaying the fake mic's first block by 450 ms: 5 of 5 runs failed with the same message. Fix: the fake mic counts the tone it delivered; the test waits for 500 ms of delivered audio before failing the mic (and 500 ms after it returns), and checks the 300 ms ending 100 ms before the gap.
2. Windows, `start_pause_resume_stop_write_both_tracks_and_a_complete_manifest` (`engine.rs:1603`, `[Pause { start_ms: 413, end_ms: 3269 }]` for a 300 ms sleep) and `live_hears_the_recording_on_the_files_clock...` (`engine.rs:2736`, 4320 ms recorded for 2 s of recording). `handle(Pause)` and `handle(Resume)` take their clock reading first and then rewrite the manifest (`rewrite_manifest`, a write plus `sync_all` plus rename). Any stall there or in a sleep, about 2.4 s on that runner, lands inside the pause window (Pause) or inside recorded time (Resume), and the tests had fixed absolute upper bounds (pause at most 1000 ms, recorded at most 3000 ms). The engine measured correctly: the pause is the real time between the two calls, and recorded time is wall time minus the pause. Reproduced by a 2.4 s stall in `rewrite_manifest`: 3 of 3 runs failed with `[Pause { start_ms: 404, end_ms: 3106 }]` and "4408 ms". The stall's own source on the Windows runner (most likely `sync_all` under parallel disk load) was not observed. Fix: assertions are relative to what the test itself measured. The pause lies between the sleep and the span measured around the two calls; recorded time plus the pause is at most the measured wall time; the live test requires recorded time at least 1.5 s short of the measured wall time.

**Verification:** the three tests 20 of 20 under 48 CPU burners (Docker); with each injected stall the fixed tests pass 5 of 5; full `cargo test -p bruha-recorder`; CI build.yml on the branch.
