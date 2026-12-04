# Bruha Recorder

An app that records your Google Meet calls on your own computer, lists them in a window, and turns them into text on that same computer. It saves two tracks, your mic and everything else you hear, and mixes them into one file. bruhaOS gets the mixed file, a log of who spoke when, and the transcript if you made one. Transcription runs on your computer with a free model you download yourself. No audio goes to a third party.

It has three parts:

- **The app** (Tauri, Rust): the window (Library, Record, Engines), the tray icon, the recorder, the transcriber and the uploader.
- **The Chrome extension**: sees you join or leave a Meet call and reads speaker names from Meet's captions.
- **The native host** (`bruha-recorder-host`): a tiny helper Chrome starts so the extension can talk to the app. It ships inside the app.

The bruhaOS side (Recordings page, recorder keys, upload API) lives in the bruhaOS repo, branches `feat/1175-recordings`, `feat/1175-mixed-recording` and, for transcripts, `feat/1188-recording-transcripts`.

## Build

The installers come from GitHub Actions, not from your machine. The repo is public (the app's updater reads a file from its Releases page, which must open without a login): https://github.com/nayudayo/bruha-meeting-recorder

Every push runs `.github/workflows/build.yml`. It has two jobs, `test` and `bundle`, and each runs on macos-15, windows-latest and ubuntu-22.04. That's six jobs. The `test` job builds whisper.cpp with `GGML_NATIVE=OFF`, so the code runs on older CPUs too. It tests `recorder-core`, `capture`, `native-host`, `transcribe`, `recorder-cli` and the app crate `bruha-recorder` (the window, tray, transcriber and live modules). When the six jobs are green, the run has these artifacts:

| Artifact                    | What's in it                                                                       |
| --------------------------- | ---------------------------------------------------------------------------------- |
| `installers-macos-15`       | `.dmg`                                                                             |
| `installers-windows-latest` | `.msi` and an NSIS `.exe`                                                          |
| `installers-ubuntu-22.04`   | `.deb`, `.rpm` and an `.AppImage`                                                  |
| `chrome-extension`          | the built extension (the `extension/dist` folder)                                  |
| `chrome-web-store`          | the store zip (`store/bruha-recorder-extension-<version>.zip`) and `store/assets/` |

A push of a tag `v<version>` adds a third job, `release`, that publishes one GitHub Release with the installers and the files the app updates itself from. See Updates. Branch pushes have no signing key, so they build with the updater artifacts turned off.

If GitHub refuses every job before it starts, the cause is the account's billing, not the code. Fix the billing, then re-run the workflow.

The `bundle` job reads the repository variable `BRUHA_STORE_EXTENSION_ID` (Settings › Secrets and variables › Actions › Variables) and compiles it into the native host and the app. Empty means the host trusts the dev extension only. See Publish to Chrome Web Store.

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

The models are `ggml-small-q8_0.bin` (264 MB) and `ggml-silero-v6.2.0.bin` (885 KB). The clip is made at test time with espeak-ng and ffmpeg, which the Docker image has. espeak-ng has no Tagalog voice, so it speaks Tagalog words with an Indonesian one and the transcript comes out rough. The test checks that the text isn't empty, the times only go up, and the speaker name lands on the segments. It does not check word accuracy. No real meeting audio is used.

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

## Updates

**For staff.** You download an installer once. After that the app updates itself.

- The app checks when it starts. If a newer version is out, the sidebar shows "Update available (v0.2.0)" and an Update button.
- Press Update. The app downloads the new version, shows the progress, installs it and restarts.
- "Check for updates" in the sidebar asks again whenever you like. It says "Up to date" when there is nothing new.
- Nothing downloads or installs until you press Update. The check at start-up is silent: no message when you are up to date or offline.
- If a check fails, the app says so in one sentence, for example "The update server did not answer. Check your connection and try again."

**Never during a recording.** While a recording runs, is paused or is being saved, the Update button is off and says "Finish the recording to update." The app also refuses the install itself, so a recording cannot be cut by an update. Stop the recording, then press Update.

**Which installs update themselves.** The macOS `.dmg`, the Windows `.exe` (the NSIS setup) and the Linux AppImage. If you installed the `.msi`, `.deb` or `.rpm`, take the new installer from the Releases page instead. An update replaces the app, and an unsigned app has no stable identity, so a Mac asks for the permissions again after an update (see Install).

**The warning on the first install stays.** An update is checked against a public key built into the app, and an update that fails the check is thrown away. That proves the update came from us. It is not code signing by Apple or Microsoft, so macOS and Windows still warn once when you first install the app (see Install).

**How to cut a release.**

1. Pick the next number. Change `version` in `app/src-tauri/tauri.conf.json` and in `app/src-tauri/Cargo.toml` to it (a test fails if they differ). Commit both, with the `Cargo.lock` line that follows, and push.
2. Wait for the build to go green on that commit.
3. Tag it and push the tag. The tag is `v` plus the number, for example `git tag v0.2.1` then `git push origin v0.2.1`. The release job stops if the tag and `tauri.conf.json` disagree.
4. The workflow tests, builds the three installers, signs the updater files, and publishes one Release with the installers, the signed update files and `latest.json`. Apps pick it up the next time they start or check.

A tag like `v0.3.0-rc.1` publishes a pre-release. The apps ignore pre-releases, because the update address points at the latest full release.

**How `latest.json` is made.** `scripts/make-release-feed.mjs` builds it from the three `bundle` jobs' output (`scripts/lib/release-feed.mjs`, tested in `scripts/release-feed.test.mjs`). It has `darwin-aarch64` (the `.app.tar.gz`), `windows-x86_64` (the NSIS `.exe`) and `linux-x86_64` (the AppImage), each with its signature and its download address on that Release. It stops if a file is missing or there twice, if a `.sig` is missing, or if a signature was made for another version.

**The signing key.** The public key is in `tauri.conf.json`. The private key and its password are the repository secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Only the tag build gets them. Keep a backup outside the repo. If the key is lost, no installed app accepts an update again, and everyone has to install by hand once, from a build with a new public key.

**Tests.** `scripts/docker-run.sh -- cargo test -p bruha-recorder --lib updates` runs the update tests: the install refusal while a recording runs, a local release feed offering 0.2.0 to a 0.1.0 app, and a signed download that verifies while the same file with one byte changed does not. `node --test scripts/release-feed.test.mjs` tests the release script.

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

## The window

The tray menu has "Open Bruha Recorder". It opens the main window, which has three views in the sidebar and a Settings button:

- **Library:** every meeting folder on this computer, newest first, with a search box. Each row plays the mixed audio, shows its transcript status, and has Transcribe and Open folder. A recording from before this version has no mixed file yet: the app makes one when you play or transcribe it. The Library never mixes while it scans.
- **Record:** Start, Pause and Stop, a title box, the elapsed time, and the live transcript toggle with its panel. Recording from here is the same recording the tray starts.
- **Engines:** the model list. Each card shows size, what it is for, license, Tagalog word error rate and measured speed, with Download, Cancel, Delete and Set default.
- **Transcript:** opens from a Library row. It lists the segments with times and speaker names, with Copy and Open file.

The sidebar also holds "Check for updates" and, when a newer version is out, the Update button (see Updates).

The app shows in the Dock and Cmd-Tab on a Mac, and in the taskbar on Windows and Linux while the window is open. The tray icon stays too.

Closing the window while a recording runs only hides it. The recording and the tray keep going, and "Open Bruha Recorder" or a click on the Dock icon brings it back. With nothing recording, closing the window closes it, and the app stays in the tray. Quit is in the tray menu. On a Mac, Quit from the Dock also works, and it stops and saves a recording that is running.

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

The names file holds names and times only (decision D13 A). It doesn't contain what anyone said. The words in Meet's captions are Meet's own speech-to-text, and this tool leaves them out on purpose. The words in the transcript come from the local model (see Transcription), never from Meet.

## Engines

The engine is whisper.cpp, through the `whisper-rs` crate. On a Mac with Apple Silicon it uses the GPU (Metal). On Intel Macs, Windows and Linux it runs on the CPU. Nothing is installed with the app and nothing downloads without a click. Open Engines, pick a model and click Download.

Models come from `huggingface.co/ggerganov/whisper.cpp`. The app downloads only the ones in this list, over HTTPS, and checks each file against a SHA256 it was built with before it keeps it. A download resumes after a cut, checks that the disk has room first, and can be cancelled. Files go to `<app_data_dir>/models/`. All the weights are MIT.

| Model                 | For                                                                                                   | Size    | Tagalog word error rate (FLEURS) |
| --------------------- | ----------------------------------------------------------------------------------------------------- | ------- | -------------------------------- |
| `large-v3-turbo-q8_0` | Finished files. The default.                                                                          | 874 MB  | 11.1                             |
| `large-v3`            | Finished files, best quality. Needs about 3.9 GB of memory.                                           | 3.10 GB | 10.6                             |
| `medium-q5_0`         | Finished files on a computer with little memory                                                       | 539 MB  | 16.5                             |
| `large-v3-turbo-q5_0` | Live, on Apple Silicon or a GPU. The live default there.                                              | 574 MB  | about 11                         |
| `small-q8_0`          | Live, on a CPU. The live default there.                                                               | 264 MB  | 25.6                             |
| `silero-v6.2.0`       | The speech detector every model needs (885 KB). It downloads with the first model, after you say yes. | 885 KB  | —                                |

The error rates are OpenAI's published figures for the unquantized model. The app didn't measure the quantized files, so the numbers are a guide. Speed is the same: the Engines view says "measured on first use" until you have transcribed something. After that it shows the real-time factor this computer got with that model. It never shows a number it didn't measure.

Left out on purpose: Vosk (its Tagalog model forbids commercial use), sherpa-onnx streaming (no Tagalog model) and faster-whisper (needs Python). Windows and Linux GPU builds (Vulkan or CUDA) would be a later opt-in build.

## Transcription

Click Transcribe on a Library row. The app transcribes the mixed file with the default file model, with the language set to Tagalog (Whisper's Tagalog setting handles Taglish best) and the speech detector on. Speaker names from `speakers.vtt` are put on the segments by time, and are passed to the model as a hint for spelling. One recording transcribes at a time. The rest wait in a queue, and you can cancel any of them. The app never re-transcribes an old recording by itself.

It writes three files beside the recording, each written whole or not at all:

- `<base> - transcript.txt`: lines like `[00:01:12] Ana: …`. A segment with no speaker has no name.
- `<base> - transcript.vtt`
- `<base> - transcript.json`: the segments, the model, the language (`tl`), the time and the measured speed.

If upload is On and bruhaOS holds the recording, the `.vtt` also goes to bruhaOS (see Files › Transcript upload). Transcribing again replaces it there.

**Live transcript.** It's off by default. Turn "Live transcript" on in Record for one recording, or turn on "Live for every recording" there to make it the default. While you record, the meeting and mic audio are mixed, cut at pauses in speech into pieces of up to 15 seconds, and transcribed with the live model. The text shows in the Record view as it comes. It's a draft: on Stop it's saved as `<base> - live transcript.vtt`, which is never uploaded, and the finished recording offers "Transcribe now" for the proper version. If the live model falls more than 30 seconds behind, the app drops the backlog and says "Live transcript is behind; the full transcript after Stop will be complete." A live error never stops the recording.

**Command line.** `recorder-cli transcribe <folder> --model <ggml file> --vad <silero file>` runs the same engine on a recording folder. The test with a real model is in Build.

Not verified yet: Metal speed on a real Mac, a real Meet call with the live transcript on, and the window on macOS, Windows and Linux. The tests and the screenshots use a fake device and the app's dev mock.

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
  <base> - transcript.txt / .vtt / .json   the transcript, once you transcribe the recording
  <base> - live transcript.vtt  the live draft, if live transcript was on (never sent)
```

`mic.ogg` is your voice. `meeting.ogg` is everyone else. `recording.ogg` is both together, mono. The two speaker files exist only when the extension sent names. The folder may also hold a hidden `.mix.lock` file, which stops two mixes from running in one folder at once. It is safe to delete when the app is closed.

**What goes to bruhaOS.** The mixed `recording.ogg`, the two speaker files and `recording.json`, and later a transcript `.vtt` if you make one. The mic and meeting tracks stay on your computer. The marker, `bruhaos.json` and the live draft are never sent.

**The id file.** `<base> - bruhaos.json` is a sidecar the app writes the moment bruhaOS creates the recording. It holds the recording's id on bruhaOS, which the transcript upload needs. A recording uploaded by an older build has no such file, and neither does one that was never uploaded.

**Transcript upload.** A transcript goes up only for a recording this app uploaded, because it needs that id. When you transcribe a recording, the app saves the three transcript files, then sends the `.vtt` to bruhaOS (kind `transcript`) if "Upload after recording" is on and bruhaOS already holds the recording. It waits until the recording's own upload is done (a recording still retrying goes first; one deleted on bruhaOS drops its transcript too), then runs append → PUT → confirm, with the same retries, backoff and 6 hour limit as a recording, and never calls "complete" again. Transcribing again sends the new version, and bruhaOS shows the newest one (it keeps at most 20 versions per recording). The app knows the recording's id on bruhaOS from `<base> - bruhaos.json`, which the upload writes right after its first create. A recording uploaded by an older build has no such file: its transcript stays on this computer and the Library says "Transcript saved on this computer". With upload Off the transcript is never sent, and turning upload on later does not send it; transcribe again to send it. A failed transcript upload shows in the tray line as "<title> (transcript)" and in the Library, with no desktop notice. The live draft (`live transcript.vtt`) is never uploaded.

**When the mix runs.** The app mixes the two tracks right after Stop, on its own thread, so the tray stays responsive, whether or not "Upload after recording" is on. The personal folder always ends up with `recording.ogg`. The upload reuses that mix and doesn't make a second one. A recording found after a crash is mixed the same way. A finished mix is reused on a retry or a restart, but only when the marker says it is complete; a `recording.ogg` without its marker is made again. Recordings from before this version get their mix when you play or transcribe them in the Library. One mix runs per folder at a time.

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

| What           | Where                              |
| -------------- | ---------------------------------- |
| Settings       | `<app_config_dir>/settings.json`   |
| Log            | `<app_log_dir>/recorder.log`       |
| Usage counters | `<app_data_dir>/usage.json`        |
| Upload queue   | `<app_data_dir>/upload-queue.json` |

Those are Tauri's per-OS folders. On macOS, config and data are under `~/Library/Application Support/com.bruha.recorder` and the log is under `~/Library/Logs/com.bruha.recorder`. The tray menu has Open recordings folder and Open logs folder.

The recorder key isn't in these files. It's in the OS keystore, with a 0600 file as the fallback when there's no keystore.

## Live check against PC3

This is what the operator runs to prove a real Meet call end to end (plan Task 20). The Mac records. PC3 runs the bruhaOS stack. An SSH tunnel joins them, so nothing is exposed on the network and the dev sign-in bypass keeps working.

Every PC3 command here is the full `ssh` form, because that's how you reach PC3 from your own computer. Commands marked "Mac" run on your Mac. `ssh` and `lsof` are Mac commands.

**1. Start PC3's side.** It's the shared local stack (Supabase project `bruha-776`): the database on port 55322 and the Storage API on 55321.

```
ssh -p 2222 nayu@100.68.143.122 'cd /Users/nayu/code/bruhaOS/.claude/worktrees/1188-transcripts/web && BRUHA_LOCAL_STACK=1 bash scripts/local-stack.sh status'
```

If it isn't running, change `status` to `start`. Don't use `reset` unless you know nobody else is using the stack: it wipes the local database. The bruhaOS branch is `feat/1188-recording-transcripts`, which builds on the mixed-recording work. It needs migrations 0032, 0034 and 0035 applied (0034 adds the `mixed` file kind, 0035 the `transcript` kind) and the `meeting-recordings` bucket in place.

Then start the staff dev server on port 3201, signed in as staff2 through the dev bypass:

```
ssh -p 2222 nayu@100.68.143.122 'cd /Users/nayu/code/bruhaOS/.claude/worktrees/1188-transcripts/web && DEV_AUTH_BYPASS_STAFF=staff2@example.test nohup pnpm exec next dev --hostname 127.0.0.1 --port 3201 > /tmp/bruhaos-3201.log 2>&1 < /dev/null &'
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

The server has to run from the `1188-transcripts` worktree, because the transcript append route and migration 0035 live there. The flow's default `BRUHAOS_WEB_DIR` points at it. It reads these variables if you need to change them: `BRUHAOS_WEB_DIR`, `BRUHA_SERVER`, `RECORDER_CLI`, `BRUHA_NO_BYPASS_ADDR` and `BRUHA_NO_BYPASS_HOST`. The app's default address is now `https://os.bruhaos.com`, but the flow always passes `--server` itself and refuses any server that isn't `os.localhost` or `127.0.0.1`. It prints each step and ends with `E2E PASS`. It checks that each row shows one Download and no Mic or Meeting file, that Names (VTT), Names (JSONL) and `recording.json` sit under More, and that the downloaded mixed file is the local one: the `OggS` magic, and Opus mono 48 kHz when `ffprobe` is on the host. It then appends a transcript the way the app does (`POST /api/recordings/{id}/files`, a `PUT` to the signed URL, then confirm), checks that it shows under More and that Download returns the same bytes, appends a second version and checks that More still lists only the newest one. It also checks the refusals: no key or a wrong key answers 401, another owner's recording and a missing one both answer 404, a wrong kind answers 400, and a transcript over 5 MB answers 400 on `sizeBytes`. It never calls `complete` after an append. The flow also runs `recordingsSeed.mjs` in its default mode, and that mode deletes keys named `E2E %`. The Rust contract test uses its own five keys, so run the contract steps after the flow and not between them.

**The contract test (on PC3, over SSH).** It needs the stack and the 3201 server up, because it talks to the real upload API. Run it after the flow, not between the flow and the test. It takes three steps, and all three run on PC3: the seed needs the database on 55322, and the test needs the server on 3201.

`recorder-core` needs no system libraries, so the test builds with PC3's own Rust. `cargo` is installed at `/Users/nayu/.cargo/bin/cargo` but isn't on the PATH of a plain `ssh` command, so use the full path. Docker isn't needed here, and a container on the default network couldn't reach the server on `127.0.0.1` anyway.

1. Make the folder for the key file. It's gitignored, so a fresh checkout doesn't have it.

```
ssh -p 2222 nayu@100.68.143.122 'mkdir -p /Users/nayu/code/bruha-meeting-recorder/.claude/worktrees/spoke-1175-meeting-recorder/tmp'
```

2. Seed five fresh keys into that file. The file holds keys.

```
ssh -p 2222 nayu@100.68.143.122 'cd /Users/nayu/code/bruhaOS/.claude/worktrees/1188-transcripts/web && node playwright/recordingsSeed.mjs --contract > /Users/nayu/code/bruha-meeting-recorder/.claude/worktrees/spoke-1175-meeting-recorder/tmp/contract.env'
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

`build-host.mjs` stops on a value that isn't 32 letters a to p. The variable is read at compile time by `crates/native-host/src/install.rs`, which writes both origins (dev first, then store) into `allowed_origins`. Unset or empty means the dev ID only. The CI `bundle` job passes it from the repository variable `BRUHA_STORE_EXTENSION_ID` to both build steps, so setting that variable and re-running the workflow produces installers that trust the store extension. Until the variable is set, a CI installer trusts only the dev ID.

**Review risks.** The extension has no window of its own, and Google's policy asks for a disclosure inside the product. The app's "Before you record" window is the only consent screen. If the reviewer rejects on that, the fix is a one-time page in the extension, which is a new task. The `tabs` permission can draw a question too. Both are written up in `permissions.md`.

## What has to happen before staff use transcripts

Three people each have one step, and the order matters.

1. **The hub applies migration 0035 to bruhaOS prod, then deploys the bruhaOS branch.** 0035 adds the `transcript` file kind. If the branch goes out first, an append is refused by the database. The migration file is `web/db/migrations/0035_*` on `feat/1188-recording-transcripts`, with its rollback and verify files beside it. It is applied to the shared local database only so far. Nothing in this repo touches prod.
2. **Staff install the new build, then each person downloads a model.** The installer holds no models. Open Engines and download the default file model (874 MB) and, for live transcript, the live model for their computer. Until a model is installed, Transcribe answers "Download a transcription model first (Engines)." and does nothing else.
3. **Nayu publishes the extension and sends back the store item ID.** The steps are in Publish to Chrome Web Store. When the ID arrives, set the repository variable `BRUHA_STORE_EXTENSION_ID` and re-run the `build` workflow. The new installers then trust the store extension. The CI installers are unsigned, like the old ones.

Staff who don't install the store extension are not affected: the dev extension keeps working with every build.

## Release checklist

Before you hand a build to anyone:

1. All six CI jobs are green on the commit you're shipping.
2. `cargo audit --deny warnings` passes. CI runs it on the Linux leg. The known "unmaintained" advisories are listed with reasons in `.cargo/audit.toml`: `chrono` (RUSTSEC-2026-0543) and `zbus_names`, `zvariant` and `zvariant_derive`. Anything else fails the build.
3. `pnpm audit` has nothing open.
4. The bruhaOS side is live. The hub applies migration 0032 first. That's the revised file with `recording_files.pending_since`, on `feat/1175-recordings` at `bfa48d1` or newer. Then it applies migration 0034 (the `mixed` kind) from `feat/1175-mixed-recording`, after Nayu's yes, before that branch is deployed. Then it applies migration 0035 (the `transcript` kind) from `feat/1188-recording-transcripts` before that branch is deployed. Then the operator creates the private `meeting-recordings` bucket: 50 MB limit, allowed types `audio/ogg`, `text/vtt`, `application/x-ndjson` and `application/json`. That needs Nayu's yes. `RECORDINGS_UPLOADS` defaults to on.
5. The installers are unsigned, so the release note says so and links the Install section.
6. To ship, tag the commit (see Updates). The release job publishes the Release and `latest.json`.

## Known limits

We haven't seen these work yet. The live check covers them, and until it does they're open:

- Live audio capture on Windows, and the named pipe's access check with a second Windows user.
- A real run of the AppImage.
- A real update from one published release to the next, on each OS, including the restart afterwards. The tests cover the check, the signature and the recording guard against a local feed. They do not install an app.
- Whether a tag build's signatures carry the version (the release script warns when they do not).
- Meet's real page structure. The extension's selectors are tested against synthetic fixtures (`extension/fixtures/*-synthetic.html`) until real pages are saved.
- What Storage says when a signed upload link is used more than 2 hours after it was made.
