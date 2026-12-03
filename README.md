# Bruha Recorder

A small tray app that records your Google Meet calls on your own computer and sends the audio to bruhaOS. It saves two tracks on your computer, your mic and everything else you hear. bruhaOS gets one mixed file of both, plus a log of who spoke when. It doesn't transcribe anything. A person or another tool does that later, from the files.

It has three parts:

- **The app** (Tauri, Rust): the tray icon, the two small windows, the recorder and the uploader.
- **The Chrome extension**: sees you join or leave a Meet call and reads speaker names from Meet's captions.
- **The native host** (`bruha-recorder-host`): a tiny helper Chrome starts so the extension can talk to the app. It ships inside the app.

The bruhaOS side (Recordings page, recorder keys, upload API) lives in the bruhaOS repo, branches `feat/1175-recordings` and, for the mixed file, `feat/1175-mixed-recording`.

## Build

The installers come from GitHub Actions, not from your machine. The repo is private: https://github.com/nayudayo/bruha-meeting-recorder

Every push runs `.github/workflows/build.yml`. It has two jobs, `test` and `bundle`, and each runs on macos-15, windows-latest and ubuntu-22.04. That's six jobs. When they're green, the run has these artifacts:

| Artifact | What's in it |
|---|---|
| `installers-macos-15` | `.dmg` |
| `installers-windows-latest` | `.msi` and an NSIS `.exe` |
| `installers-ubuntu-22.04` | `.deb`, `.rpm` and an `.AppImage` |
| `chrome-extension` | the built extension (the `extension/dist` folder) |

macos-15 is the CI image, not the minimum. The app needs macOS 14.2 or newer to run. GitHub no longer offers a macos-14 runner.

**Linux build and tests on a dev box.** Nothing gets installed on the host. Everything runs in a Docker image (`bruha-recorder-build`) that mounts only this folder:

```
scripts/docker-run.sh -- cargo test -p recorder-core
scripts/docker-run.sh --audio -- cargo test -p capture --features mic,system
```

`--audio` starts a PulseAudio null sink first, for the capture tests. The first run builds the image, which takes a while.

**The transcription test with a real model.** `cargo test -p transcribe` runs the unit tests only. The test that transcribes a spoken clip with a real model is `#[ignore]`d because it needs two downloaded files. Fetch them first. The script checks each file against its pinned SHA256, skips a file that is already there with the right hash, and exits 1 on a mismatch:

```
node scripts/fetch-test-models.mjs tmp/models
scripts/docker-run.sh -- env BRUHA_TEST_MODEL_DIR=/work/tmp/models cargo test -p transcribe --release --test real_model -- --ignored --nocapture --test-threads=1
```

The models are `ggml-small-q8_0.bin` (264 MB) and `ggml-silero-v6.2.0.bin` (885 KB). The clip is made at test time with espeak-ng and ffmpeg, which the Docker image has. No real meeting audio is used.

The extension builds on the host with `pnpm`: `pnpm install`, then `pnpm --filter extension build` and `pnpm --filter extension test`.

## Install

The installers are unsigned (decision D5 A), so each OS warns you once.

**macOS.** Open the `.dmg` and drag the app to Applications. Then open it. macOS refuses. Go to System Settings › Privacy & Security, find the line saying Bruha Recorder was blocked, and click Open Anyway. Expect the permission prompts to come back after every new build, because an unsigned app has no stable identity.

**Windows.** Run the `.msi` or the `.exe`. SmartScreen says it protected your PC: click More info, then Run anyway.

**Linux.** Install the `.deb` or `.rpm`, or make the `.AppImage` executable and run it. The AppImage copies its Chrome host to `<data_local_dir>/com.bruha.recorder/bin/bruha-recorder-host` and registers that copy, so the host still works after you move or delete the AppImage.

**The Chrome extension.**

1. Download the `chrome-extension` artifact and unzip it. (Or use `extension/dist` after `pnpm --filter extension build`.)
2. Open `chrome://extensions` and turn on Developer mode.
3. Click Load unpacked and pick that folder.

The extension ID is fixed: `hhjceofonkobgnihicmianokbnddcgcf`. The manifest carries a public key that pins it, and the host only talks to that ID. If Chrome shows a different ID, something is wrong with the folder you loaded. (The Chrome Web Store build has no key and gets its own ID. A build made with `BRUHA_STORE_EXTENSION_ID` set lets the host talk to that one too: see Publish to Chrome Web Store.)

The private signing key lives on PC3 at `/Users/nayu/.config/bruha-recorder/extension-key.pem` (mode 0600). It's not in the repo and never will be. You only need it to pack a `.crx`. Loading unpacked doesn't.

The app writes the Chrome native host manifest every time it starts, so there's no separate step. It goes to:

- macOS: `~/Library/Application Support/Google/Chrome/NativeMessagingHosts/com.bruha.recorder.json`
- Linux: `~/.config/google-chrome/NativeMessagingHosts/com.bruha.recorder.json`
- Windows: a file under `%LOCALAPPDATA%\com.bruha.recorder\NativeMessagingHosts`, registered in `HKCU\Software\Google\Chrome\NativeMessagingHosts\com.bruha.recorder`

After the first launch, restart Chrome. Chrome only reads host manifests when it starts.

## First run

The first time the app opens, you get one window, "Before you record".

1. Tick "I will tell participants before recording". It's required. Until it's ticked, the app refuses to start any recording. You're responsible for telling everyone in the call. Under the Data Privacy Act, recordings of people's voices are personal data.
2. Choose Meet auto-start, Off or On. It's Off by default. On means a recording starts when you join a Meet call. Off means you start it from the tray menu.
3. Fill in the recorder key. The bruhaOS address is already `https://os.bruhaos.com`, so you can leave it. Both are optional here. Until a key is set, recordings stay on your computer and wait.
4. Click Continue.

**The address.** It starts as `https://os.bruhaos.com` and you can change it. Empty the box and save to go back to that. It must be `https://`. `http://` is accepted only for `localhost`, `127.0.0.1` and hosts ending in `.localhost`.

The first build had no default address on purpose, because production had no recordings tables yet. That is reversed: Nayu hit the empty-address trap on 2026-12-03 and asked for the preset. A settings file from an older build that stored no address reads as the default too.

**The key.** Open the Recordings page in bruhaOS, click Connect a computer, give the computer a name and click Create. The key (it starts with `bos_rec_`) is shown once. Copy it into the app. You can't see it again, but you can revoke it from the same dialog and make a new one. Only the person who made a key can revoke it.

You can change all of this later from Settings in the tray menu. Settings also has "Upload after recording" (On by default) and shows whether the Chrome extension is connected.

Every recording start shows a notice: "Recording started — tell the people in the call." Nothing is posted into Meet.

## Permissions

Without one of these, that part fails and the app tells you.

**macOS**

- **System Audio Recording** (System Settings › Privacy & Security). This is how the app hears the other people in the call. Without it the meeting track is silent. The app watches for that: after 30 seconds of silence (quieter than −70 dBFS) it shows "Meeting audio is silent — check System Audio Recording permission."
- **Microphone.** Without it there's no mic track, and the recording doesn't start.
- **Desktop folder access** (System Settings › Privacy & Security › Files and Folders). Without it the app can't save, and shows "Couldn't save to the Desktop. Recording did not start."

**Windows.** The same three things live under Windows Settings › Privacy: microphone, audio and file access. The tray menu rows point you there. The desktop notices are the same on every OS and don't name a settings page.

**Linux.** There's no permission prompt. The app records through PulseAudio.

## Captions

Speaker names come from Meet's live captions. Turn captions on in the call (the CC button) and the extension reads who is speaking. It never reads the words.

With captions off, you still get both audio tracks. You get no names file, and the Recordings page says "no speaker names" on that row.

The names file holds names and times only (decision D13 A). It doesn't contain what anyone said. The words in Meet's captions are Meet's own speech-to-text, and this tool leaves them out on purpose. If that ever changes, this section has to change with it.

## Files

Each recording gets a folder on your Desktop, under Meeting Recordings, named by date, time and call title:

```
Desktop/Meeting Recordings/<date time title>/
  <base> - mic.ogg
  <base> - meeting.ogg          (a track past 40 MiB continues as "<base> - meeting part 2.ogg", and so on)
  <base> - recording.ogg        both tracks mixed into one (past 40 MiB: "<base> - recording part 2.ogg")
  <base> - recording.mixed-complete   a small marker: the mixed file is finished
  <base> - speakers.jsonl       who spoke when, one JSON line per event
  <base> - speakers.vtt         the same, as WebVTT cues with the name only
  <base> - recording.json       the manifest: ids, times, pauses, warnings, the mixed file
  <base> - bruhaos.json         the id bruhaOS gave the recording, written when the upload creates it (never sent)
  <base> - transcript.txt / .vtt / .json   the local transcript, once you transcribe the recording
```

`mic.ogg` is your voice. `meeting.ogg` is everyone else. `recording.ogg` is both together, mono. The two speaker files exist only when the extension sent names. The folder may also hold a hidden `.mix.lock` file, which stops two mixes from running in one folder at once. It is safe to delete when the app is closed.

**What goes to bruhaOS.** The mixed `recording.ogg`, the two speaker files and `recording.json`. The mic and meeting tracks stay on your computer. The marker is never sent.

**Transcript upload.** When you transcribe a recording, the app saves the three transcript files, then sends the `.vtt` to bruhaOS (kind `transcript`) if "Upload after recording" is on and bruhaOS already holds the recording. It waits until the recording's own upload is done (a recording still retrying goes first; one deleted on bruhaOS drops its transcript too), then runs append → PUT → confirm, with the same retries, backoff and 6 hour limit as a recording, and never calls "complete" again. Transcribing again sends the new version, and bruhaOS shows the newest one (it keeps at most 20 versions per recording). The app knows the recording's id on bruhaOS from `<base> - bruhaos.json`, which the upload writes right after its first create. A recording uploaded by an older build has no such file: its transcript stays on this computer and the Library says "Transcript saved on this computer". With upload Off the transcript is never sent, and turning upload on later does not send it; transcribe again to send it. A failed transcript upload shows in the tray line as "<title> (transcript)" and in the Library, with no desktop notice. The live draft (`live transcript.vtt`) is never uploaded.

**When the mix runs.** The app mixes the two tracks when the upload starts, on its own thread, so the tray stays responsive. A recording found after a crash is mixed the same way. A finished mix is reused on a retry or a restart, but only when the marker says it is complete; a `recording.ogg` without its marker is made again. With "Upload after recording" Off, nothing is mixed.

**If mixing fails.** The app uploads the mic and meeting tracks as before, writes the reason to the log (`mix_failed`) and shows "Couldn't mix the audio. Uploading the two tracks instead." A recording is never lost because of the mixer. `recorder-cli upload` does the same mix first and prints a line when it mixes or falls back.

**If the mic fails or you change mics.** The recording keeps going and the meeting track is never touched. The app reopens the mic for as long as the recording runs. It waits a moment, tries again, and backs off to one try every 5 seconds. It records from whichever input is the default when it gets through, so the old mic coming back and a switch to a headset both work. The time the mic was down is silence in the mic track, so both tracks stay on one clock and the mix stays aligned. Each stretch is one entry under `mic_gaps` in `recording.json` (`start_ms`, `end_ms`, `from_device`, `to_device`, `reason`, in milliseconds from the start) and the recording stays `Complete`. If the mic stays down for a different reason than the first (an unplug, then a revoked permission), the entry also has `last_reason`. Each new reason goes to the log once, and a repeat of the same one at most once a minute. A gap still open at Stop ends at the stop time, with no `to_device`. You get one notice when the mic goes ("Mic disconnected. Recording continues.") and one when it's back ("Mic back (Headset) at 12:04."), never one per retry. The tray menu shows "⚠ Mic disconnected, still recording" while it's down.

How each OS tells the app the device changed:
- **macOS:** cpal's Core Audio host listens for the default input changing and for the device going away. A new default moves the stream by itself; the app notes it and makes no gap. A device that goes away ends the stream, and the app reopens it.
- **Windows:** cpal's WASAPI host registers an `IMMNotificationClient`. It ends the stream when the default changes or the device is removed, and the app reopens it.
- **Linux:** cpal's ALSA host has no listener, and it names the input "alsa:default" whichever source you pick (checked in the Docker test server). So the app asks PulseAudio (or PipeWire's PulseAudio server) for its default source every 2 seconds and reopens when it changes, and it reopens when the stream errors. Without a reachable sound server a switch is picked up only when the old device errors. A Docker test switches the default between two null sinks with `pactl` and checks the reopen: `scripts/docker-run.sh --audio -- cargo test -p capture --features mic,system -- --ignored pulse_default`.

On every OS the 2-second check is a safety net for a change the host did not report. Real device switching on a Mac, Windows and Linux machine is not verified yet; the tests drive the same worker with a fake device.

**Recordings an older build marked failed by the mic.** Before this, a second device error ended the mic for good and wrote "mic stopped after a second device error: …" and "mic track failed during the recording; it is silent from that point" into `warnings`. Those folders are whole: the mic track runs to the stop and is silent from the failure. Nothing in the mixer or the upload checks `status`, so they mix and upload like any other, and the Library lists them as interrupted. If a mic file is missing or was cut off (a crash during the failure), the mix keeps the meeting audio and the mic up to the cut, is silent for the rest, and the log says `mic_track_damaged`. A damaged meeting file, or a recording with nothing decodable at all, still fails to mix.

**Desktop sync.** If iCloud Drive's Desktop & Documents, or OneDrive's Desktop backup, is on, these files sync to the cloud too. They're audio of other people, so turn that off for the Desktop if you don't want them there.

The app keeps its own files under the identifier `com.bruha.recorder`:

| What | Where |
|---|---|
| Settings | `<app_config_dir>/settings.json` |
| Log | `<app_log_dir>/recorder.log` |
| Usage counters | `<app_data_dir>/usage.json` |
| Upload queue | `<app_data_dir>/upload-queue.json` |

Those are Tauri's per-OS folders. On macOS, config and data are under `~/Library/Application Support/com.bruha.recorder` and the log is under `~/Library/Logs/com.bruha.recorder`. The tray menu has Open recordings folder and Open logs folder.

The recorder key isn't in these files. It's in the OS keystore, with a 0600 file as the fallback when there's no keystore.

## Live check against PC3

This is what the operator runs to prove a real Meet call end to end (plan Task 20). The Mac records. PC3 runs the bruhaOS stack. An SSH tunnel joins them, so nothing is exposed on the network and the dev sign-in bypass keeps working.

Every PC3 command here is the full `ssh` form, because that's how you reach PC3 from your own computer. Commands marked "Mac" run on your Mac. `ssh` and `lsof` are Mac commands.

**1. Start PC3's side.** It's the shared local stack (Supabase project `bruha-776`): the database on port 55322 and the Storage API on 55321.

```
ssh -p 2222 nayu@100.68.143.122 'cd /Users/nayu/code/bruhaOS/.claude/worktrees/1175-mixed-recording/web && BRUHA_LOCAL_STACK=1 bash scripts/local-stack.sh status'
```

If it isn't running, change `status` to `start`. Don't use `reset` unless you know nobody else is using the stack: it wipes the local database. The bruhaOS branch is `feat/1175-mixed-recording`. It needs migrations 0032 and 0034 applied (0034 adds the `mixed` file kind) and the `meeting-recordings` bucket in place.

Then start the staff dev server on port 3201, signed in as staff2 through the dev bypass:

```
ssh -p 2222 nayu@100.68.143.122 'cd /Users/nayu/code/bruhaOS/.claude/worktrees/1175-mixed-recording/web && DEV_AUTH_BYPASS_STAFF=staff2@example.test nohup pnpm exec next dev --hostname 127.0.0.1 --port 3201 > /tmp/bruhaos-3201.log 2>&1 < /dev/null &'
```

Next allows one dev server per project folder, so there's no second server on 3202. The signed-out check below uses a host name outside `.localhost` instead.

These binaries exist on PC3: `pnpm`, `node`, `docker`, `supabase` and `git`. `cargo` is there too, but only at `/Users/nayu/.cargo/bin/cargo`: it isn't on the PATH of a plain `ssh` command, so use the full path. Linux builds that link PulseAudio or Tauri still run in the Docker image.

**2. Check the Mac's ports are free.** (Mac)

```
lsof -iTCP:55321 -sTCP:LISTEN
lsof -iTCP:3201 -sTCP:LISTEN
```

Both should print nothing. If something answers, stop it first.

**3. Open the tunnel.** (Mac) Leave it running.

```
ssh -p 2222 -N -L 55321:127.0.0.1:55321 -L 3201:127.0.0.1:3201 nayu@100.68.143.122
```

The signed upload links point at `127.0.0.1:55321`, so that port has to reach PC3's Storage API from the Mac.

**4. Point the app at it.** In Settings, set the bruhaOS address to `http://os.localhost:3201`. The app resolves `*.localhost` to `127.0.0.1` itself, and so does Chrome. Open `http://os.localhost:3201/recordings` in Chrome, click Connect a computer, and paste the new key into Settings.

**5. Record.** Turn Meet auto-start On and captions on, then join a Meet call. Task 20 lists the five things to confirm: the recording starts within 5 seconds, pause and resume work from the tray, leaving the call saves the mic and meeting tracks, the mixed file and the speaker files, the upload sends the mixed file, the speaker files and `recording.json` (not the two tracks), the Recordings row shows one Download, and at least three real Meet pages are saved into `extension/fixtures/`.

For the signed-out check, on the Mac:

```
curl -s -o /dev/null -w '%{http_code}' -H 'Host: os.bruha.test' http://127.0.0.1:3201/recording-files/<id>/<fileId>
```

It should print `401`.

**Re-running the automated pass (on PC3, over SSH).** `e2e/recordings-flow.mjs` runs the same path with a synthetic recording. Run it with the stack and the 3201 server up. It needs a built `recorder-cli` at `target/debug/recorder-cli`; build one with `/Users/nayu/.cargo/bin/cargo build -p recorder-cli` if it isn't there:

```
ssh -p 2222 nayu@100.68.143.122 'cd /Users/nayu/code/bruha-meeting-recorder/.claude/worktrees/spoke-1175-meeting-recorder && node e2e/recordings-flow.mjs'
```

It reads these variables if you need to change them: `BRUHAOS_WEB_DIR`, `BRUHA_SERVER`, `RECORDER_CLI`, `BRUHA_NO_BYPASS_ADDR` and `BRUHA_NO_BYPASS_HOST`. The app's default address is now `https://os.bruhaos.com`, but the flow always passes `--server` itself and refuses any server that isn't `os.localhost` or `127.0.0.1`. It prints each step and ends with `E2E PASS`. It checks that each row shows one Download and no Mic or Meeting file, that Names (VTT), Names (JSONL) and `recording.json` sit under More, and that the downloaded mixed file is the local one: the `OggS` magic, and Opus mono 48 kHz when `ffprobe` is on the host. The flow also runs `recordingsSeed.mjs` in its default mode, and that mode deletes keys named `E2E %`. The Rust contract test uses its own five keys, so run the contract steps after the flow and not between them.

**The contract test (on PC3, over SSH).** It needs the stack and the 3201 server up, because it talks to the real upload API. Run it after the flow, not between the flow and the test. It takes three steps, and all three run on PC3: the seed needs the database on 55322, and the test needs the server on 3201.

`recorder-core` needs no system libraries, so the test builds with PC3's own Rust. `cargo` is installed at `/Users/nayu/.cargo/bin/cargo` but isn't on the PATH of a plain `ssh` command, so use the full path. Docker isn't needed here, and a container on the default network couldn't reach the server on `127.0.0.1` anyway.

1. Make the folder for the key file. It's gitignored, so a fresh checkout doesn't have it.

```
ssh -p 2222 nayu@100.68.143.122 'mkdir -p /Users/nayu/code/bruha-meeting-recorder/.claude/worktrees/spoke-1175-meeting-recorder/tmp'
```

2. Seed five fresh keys into that file. The file holds keys.

```
ssh -p 2222 nayu@100.68.143.122 'cd /Users/nayu/code/bruhaOS/.claude/worktrees/1175-mixed-recording/web && node playwright/recordingsSeed.mjs --contract > /Users/nayu/code/bruha-meeting-recorder/.claude/worktrees/spoke-1175-meeting-recorder/tmp/contract.env'
```

3. Run the test. It reads the keys from the file named in `BRUHA_E2E_ENV_FILE`, so nothing is sourced into your shell. All five cases should pass.

```
ssh -p 2222 nayu@100.68.143.122 'BRUHA_E2E_SERVER=http://os.localhost:3201 BRUHA_E2E_ENV_FILE=/Users/nayu/code/bruha-meeting-recorder/.claude/worktrees/spoke-1175-meeting-recorder/tmp/contract.env /Users/nayu/.cargo/bin/cargo test --manifest-path /Users/nayu/code/bruha-meeting-recorder/.claude/worktrees/spoke-1175-meeting-recorder/Cargo.toml -p recorder-core --features contract-test --test contract_local -- --ignored'
```

Delete the key file afterwards:

```
ssh -p 2222 nayu@100.68.143.122 'rm /Users/nayu/code/bruha-meeting-recorder/.claude/worktrees/spoke-1175-meeting-recorder/tmp/contract.env'
```

This is the command that was run on 2026-12-03 and printed `5 passed`. The Task 18 history doesn't record the exact command it used. To run the test from Docker you'd need host networking and `-e` flags that `scripts/docker-run.sh` doesn't have, so don't use that script for it.

The test reads the keys from that file, so nothing is sourced into your shell. It passes when all five cases pass. The file holds keys: delete it afterwards.

## Publish to Chrome Web Store

Nothing here uploads anything. The package and the listing are ready, and publishing is Nayu's step.

**Build the package.** `node scripts/build-store-extension.mjs` builds `extension/dist`, checks it, and writes `store/bruha-recorder-extension-0.1.0.zip` (the version comes from the manifest; the zip is git-ignored, so build it when you need it). The zip holds `manifest.json`, `background.js`, `content.js` and four icons in `icons/`. The script stops if anything else is in `dist`, if a script points at a source map or holds a private key, or if the built manifest differs from `extension/manifest.json` in anything but `key`. The store manifest is the dev manifest without `key`: the store assigns its own extension ID and refuses a pinned key.

**What's in `store/`.**
- `listing.md`: name, summary, description, single purpose, category and where each image goes.
- `permissions.md`: one justification each for `nativeMessaging`, `tabs` and the `meet.google.com` access, the remote-code answer, the data-use checkboxes, and the review risks.
- `privacy-policy.md`: the policy to publish.
- `assets/`: the 128 icon, three 1280×800 screenshots and the 440×280 promo tile. The screenshots use sample data from the app's dev mock and the extension's call-page fixture.

**Nayu's steps.**
1. Publish `store/privacy-policy.md` on a public page. The repo is private, so a link into it won't open for the reviewer. Fill the two gaps in it first (the support email, and how long bruhaOS keeps recordings), and the same email in `listing.md`.
2. Sign in to the Chrome Web Store developer dashboard and register a developer account. It takes a one-time fee, and the developer email can't be changed afterwards.
3. Click Add new item and upload the zip. Don't submit it yet.
4. Fill the Store listing tab from `listing.md` and `assets/`. Fill the Privacy tab from `permissions.md`. In Distribution, Unlisted fits staff use.
5. Read the item ID: the 32 letters in the dashboard address of the item. Send it back to the hub.
6. Once the hub says the new builds carry the ID, click Submit for review.

**What the hub does with the ID.** The store build has a different extension ID from the dev one, and the host only trusts the IDs it was built with. Until it's rebuilt with the store ID, the installed app can't talk to the store extension. Build with it set:

```
BRUHA_STORE_EXTENSION_ID=<item id> node scripts/build-host.mjs
BRUHA_STORE_EXTENSION_ID=<item id> pnpm --filter app tauri build
```

`build-host.mjs` stops on a value that isn't 32 letters a to p. The variable is read at compile time by `crates/native-host/src/install.rs`, which writes both origins (dev first, then store) into `allowed_origins`. Unset or empty means the dev ID only. The CI `bundle` job doesn't pass it yet, so a CI installer trusts only the dev ID until the workflow sets the variable.

**Review risks.** The extension has no window of its own, and Google's policy asks for a disclosure inside the product. The app's "Before you record" window is the only consent screen. If the reviewer rejects on that, the fix is a one-time page in the extension, which is a new task. The `tabs` permission can draw a question too. Both are written up in `permissions.md`.

## Release checklist

Before you hand a build to anyone:

1. All six CI jobs are green on the commit you're shipping.
2. `cargo audit --deny warnings` passes. CI runs it on the Linux leg. The known "unmaintained" advisories are listed with reasons in `.cargo/audit.toml`: `chrono` (RUSTSEC-2026-0543) and `zbus_names`, `zvariant` and `zvariant_derive`. Anything else fails the build.
3. `pnpm audit` has nothing open.
4. The bruhaOS side is live. The hub applies migration 0032 first. That's the revised file with `recording_files.pending_since`, on `feat/1175-recordings` at `bfa48d1` or newer. Then it applies migration 0034 (the `mixed` kind) from `feat/1175-mixed-recording`, after Nayu's yes, before that branch is deployed. Then the operator creates the private `meeting-recordings` bucket: 50 MB limit, allowed types `audio/ogg`, `text/vtt`, `application/x-ndjson` and `application/json`. That needs Nayu's yes. `RECORDINGS_UPLOADS` defaults to on.
5. The installers are unsigned, so the release note says so and links the Install section.

## Known limits

We haven't seen these work yet. The live check covers them, and until it does they're open:

- Live audio capture on Windows, and the named pipe's access check with a second Windows user.
- A real run of the AppImage.
- Meet's real page structure. The extension's selectors are tested against synthetic fixtures (`extension/fixtures/*-synthetic.html`) until real pages are saved.
- What Storage says when a signed upload link is used more than 2 hours after it was made.
