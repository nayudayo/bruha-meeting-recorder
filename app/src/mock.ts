// The dev stand-in for the app, used when the main window runs in a plain browser (the Vite dev
// server, for visual review). It answers every command the window calls and sends every event the
// window listens to, with the same error sentences the app gives. Nothing here ships in the app: api.ts
// imports it only behind `import.meta.env.DEV`, so a production build drops it.
//
// Page options (query string):
//   ?mock=list|empty|error   what the library holds (default list)
//   ?models=ready|none|error whether a model and the voice detector are installed (default ready);
//                            error makes the model list fail
//   ?rec=live|behind|paused|plain  start with a recording already running (plain: no live session)
//   ?hold                    a download stops at 36% and waits for Cancel
//   ?partial                 the 5-bit Medium model starts with 312 MB of an unfinished download
//   ?update=none|available|found|downloading|check-error|install-error
//                            none (default): up to date; available: the launch check found 0.2.0 and
//                            Update runs a full install; found: only "Check for updates" finds it;
//                            downloading: Update stops at 42% and waits; check-error: the check fails;
//                            install-error: Update fails the security check. With ?rec=live the update
//                            is refused with the app's recording sentence.

import type {
  LibraryEntry,
  LiveSegment,
  LiveStatus,
  LiveView,
  ModelProgress,
  ModelsView,
  ModelView,
  RecordView,
  TranscribeStatus,
  TranscriptView,
  UpdateProgress,
  UpdateView,
  Usage,
} from "./api";
import { MSG_NEEDS_MODEL, MSG_UPDATE_BUSY } from "./sentences";

const params = new URLSearchParams(location.search);
const SCENARIO = params.get("mock") ?? "list";
const MODELS = params.get("models") ?? "ready";
const REC = params.get("rec");
const HOLD = params.has("hold");
const UPDATE = params.get("update") ?? "none";

const ROOT = "/home/nayu/Desktop/Meeting Recordings";
const NEEDS_LIVE_MODEL =
  "Live transcript needs a model. Download one in Engines first.";
const LIVE_ENDED = "Live transcript already ended for this recording.";
const BEHIND_TEXT =
  "Live transcript is behind; the full transcript after Stop will be complete.";
const CANCELLED =
  "The download was cancelled. Download again to continue where it stopped.";
const SILERO = "silero-v6.2.0";

const delay = (ms: number) =>
  new Promise<void>((resolve) => setTimeout(resolve, ms));

// ---- events -------------------------------------------------------------------------------------

const bus = new EventTarget();

export function mockListen(
  name: string,
  handler: (payload: unknown) => void,
): () => void {
  const fn = (event: Event) => handler((event as CustomEvent).detail);
  bus.addEventListener(name, fn);
  return () => bus.removeEventListener(name, fn);
}

function emit(name: string, payload: unknown): void {
  bus.dispatchEvent(new CustomEvent(name, { detail: payload }));
}

// ---- audio: a short silent WAV, so the player has a real duration to seek in --------------------

let audioUrl: string | null = null;

export function mockAudioSrc(_path: string): string {
  if (audioUrl) return audioUrl;
  const rate = 8000;
  const seconds = 20;
  const samples = rate * seconds;
  const buffer = new ArrayBuffer(44 + samples * 2);
  const view = new DataView(buffer);
  const text = (at: number, value: string) => {
    for (const [i, c] of [...value].entries())
      view.setUint8(at + i, c.charCodeAt(0));
  };
  text(0, "RIFF");
  view.setUint32(4, 36 + samples * 2, true);
  text(8, "WAVE");
  text(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, rate, true);
  view.setUint32(28, rate * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  text(36, "data");
  view.setUint32(40, samples * 2, true);
  audioUrl = URL.createObjectURL(new Blob([buffer], { type: "audio/wav" }));
  return audioUrl;
}

// ---- the library --------------------------------------------------------------------------------

function entry(
  name: string,
  started: string,
  minutes: number,
  extra: Partial<LibraryEntry>,
): LibraryEntry {
  const folder = `${ROOT}/${name}`;
  return {
    folder,
    base: name,
    title: name.replace(/^\d{4}-\d{2}-\d{2} \d{2}\.\d{2} /, ""),
    started_at: started,
    duration_ms: minutes * 60_000,
    source: "meet",
    status: "Complete",
    mixed: [`${folder}/${name} - recording.ogg`],
    tracks: [`${folder}/${name} - mic.ogg`, `${folder}/${name} - meeting.ogg`],
    speakers: true,
    transcript: "None",
    live_transcript: false,
    upload: { state: "Done" },
    transcript_upload: { state: "NotQueued" },
    ...extra,
  };
}

function seedLibrary(): LibraryEntry[] {
  if (SCENARIO === "empty" || SCENARIO === "error") return [];
  return [
    entry("2026-12-03 10.00 Weekly sync", "2026-12-03T10:00:12+08:00", 47, {
      transcript: "Saved",
      transcript_upload: { state: "Done" },
    }),
    entry(
      "2026-12-03 14.30 Client call, Lalouette Inn",
      "2026-12-03T14:30:05+08:00",
      62,
      {},
    ),
    entry("2026-12-02 16.00 Design review", "2026-12-02T16:00:40+08:00", 28, {
      mixed: null,
      upload: { state: "NotQueued" },
      source: "manual",
    }),
    entry("2026-12-02 11.15 Standup", "2026-12-02T11:15:03+08:00", 14, {
      transcript: "Saved",
      transcript_upload: { state: "WaitingForRecording" },
      upload: { state: "Failed", detail: "No connection. Retrying at 14:52." },
    }),
    entry("2026-12-01 09.30 Pricing call", "2026-12-01T09:30:21+08:00", 35, {
      transcript: "Saved",
      transcript_upload: { state: "LocalOnly" },
      upload: { state: "NotQueued" },
      source: "manual",
    }),
    entry(
      "2026-12-01 08.00 Quarterly planning with the full Sagada operations and finance team about the 2027 budget",
      "2026-12-01T08:00:09+08:00",
      93,
      {
        transcript: "Saved",
        transcript_upload: {
          state: "Failed",
          detail: "bruhaOS refused the transcript",
        },
      },
    ),
    entry(
      "2026-11-30 15.45 Investor catch-up",
      "2026-11-30T15:45:50+08:00",
      21,
      { status: "Interrupted", upload: { state: "Queued" } },
    ),
    entry("2026-11-28 13.00 Onboarding call", "2026-11-28T13:00:02+08:00", 54, {
      live_transcript: true,
      upload: { state: "Dropped", detail: "Deleted on bruhaOS" },
    }),
  ];
}

let entries = seedLibrary();

// ---- transcription jobs -------------------------------------------------------------------------

const jobs = new Map<string, TranscribeStatus>();
const queue: string[] = [];
let running: { folder: string; cancelled: boolean } | null = null;

function seedJobs(): void {
  if (SCENARIO !== "list") return;
  // Frozen on purpose, so a screenshot shows a job half done. A job the window starts moves.
  jobs.set(`${ROOT}/2026-12-03 14.30 Client call, Lalouette Inn`, {
    folder: `${ROOT}/2026-12-03 14.30 Client call, Lalouette Inn`,
    phase: "transcribing",
    percent: 42,
  });
  jobs.set(`${ROOT}/2026-12-02 16.00 Design review`, {
    folder: `${ROOT}/2026-12-02 16.00 Design review`,
    phase: "queued",
  });
}
seedJobs();

function setJob(status: TranscribeStatus): void {
  jobs.set(status.folder, status);
  emit("transcribe_status", status);
}

function anyModel(): ModelView | undefined {
  return catalogue.find((m) => m.kind === "model" && m.installed);
}

async function runWorker(): Promise<void> {
  if (running) return;
  for (
    let folder = queue.shift();
    folder !== undefined;
    folder = queue.shift()
  ) {
    const job = { folder, cancelled: false };
    running = job;
    const target = entries.find((e) => e.folder === folder);
    if (target && target.mixed === null) {
      setJob({ folder, phase: "preparing" });
      await delay(900);
      target.mixed = [`${folder}/${target.base} - recording.ogg`];
    }
    for (let percent = 0; percent <= 100 && !job.cancelled; percent += 8) {
      setJob({
        folder,
        phase: "transcribing",
        percent: Math.min(percent, 100),
      });
      await delay(350);
    }
    if (job.cancelled) {
      setJob({ folder, phase: "cancelled" });
    } else if (target) {
      target.transcript = "Saved";
      const uploaded = target.upload.state === "Done";
      target.transcript_upload = uploaded
        ? { state: "Queued" }
        : { state: "LocalOnly" };
      setJob({
        folder,
        phase: "done",
        upload: { state: uploaded ? "queued" : "local_only" },
      });
      const model = anyModel();
      if (model && model.measured_rtf === null) model.measured_rtf = 0.34;
      if (uploaded)
        setTimeout(() => (target.transcript_upload = { state: "Done" }), 3000);
    }
    running = null;
  }
}

const SPEAKERS = ["Ana", "Marco", "Ria"];
const LINES = [
  "Okay, simulan na natin ang weekly sync.",
  "Kumusta yung deployment kahapon?",
  "Na-push na namin, pero may isang bug sa upload queue.",
  "Sige, i-assign natin kay Marco para ma-fix today.",
  "For the client demo, ready na ba yung dashboard?",
  "Almost. Kulang pa yung Taglish transcript sa recordings page.",
  "Noted. Let's review it on Thursday.",
  "Ano pa ang blockers?",
  "Wala na, tuloy tayo sa plan.",
  "Mag-send ako ng recap pagkatapos nito.",
];

function cannedTranscript(): TranscriptView {
  return {
    model_id: "large-v3-turbo-q8_0",
    language: "tl",
    created_at: "2026-12-03T11:02:44+08:00",
    rtf: 0.31,
    segments: LINES.map((text, i) => ({
      start_ms: 4_000 + i * 31_000,
      end_ms: 4_000 + i * 31_000 + 6_000,
      text,
      speaker:
        i === 5
          ? null
          : (SPEAKERS[[0, 1, 1, 0, 2, 1, 0, 0, 2, 0][i] ?? 0] ?? null),
    })),
  };
}

// ---- models -------------------------------------------------------------------------------------

const WER_NOTE =
  "OpenAI Whisper, FLEURS Tagalog, from the 2026-12-03 research in the plan; not re-measured here";
const LICENSE_NOTE =
  "OpenAI Whisper weights, converted to ggml in ggerganov/whisper.cpp (Hugging Face model card: mit)";

function model(
  id: string,
  label: string,
  use_note: string,
  size_bytes: number,
  wer: number | null,
  extra: Partial<ModelView> = {},
): ModelView {
  return {
    id,
    label,
    kind: "model",
    use_note,
    url: `https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-${id}.bin`,
    sha256: "0".repeat(64),
    size_bytes,
    license: "MIT",
    license_note: LICENSE_NOTE,
    tagalog_wer: wer,
    wer_source: WER_NOTE,
    needs: [SILERO],
    installed: false,
    partial_bytes: 0,
    missing_needs: [],
    measured_rtf: null,
    default_for: [],
    downloading: false,
    ...extra,
  };
}

const ready = MODELS === "ready";
const catalogue: ModelView[] = [
  model(
    "large-v3-turbo-q8_0",
    "Large v3 Turbo (8-bit)",
    "Finished files. The default.",
    874_188_075,
    11.1,
    {
      installed: ready,
      measured_rtf: ready ? 0.31 : null,
    },
  ),
  model(
    "large-v3",
    "Large v3",
    "Finished files, best quality. Needs about 3.9 GB of memory.",
    3_095_033_483,
    10.6,
  ),
  model(
    "medium-q5_0",
    "Medium (5-bit)",
    "Finished files on a computer with little memory.",
    539_212_467,
    16.5,
    {
      partial_bytes: params.has("partial") ? 312_000_000 : 0,
    },
  ),
  model(
    "large-v3-turbo-q5_0",
    "Large v3 Turbo (5-bit)",
    "Live transcript on Apple Silicon or a GPU. The live default there.",
    574_041_195,
    11.0,
  ),
  model(
    "small-q8_0",
    "Small (8-bit)",
    "Live transcript on a computer without a GPU. The live default there.",
    264_464_607,
    25.6,
    {
      installed: ready,
      measured_rtf: ready ? 0.29 : null,
    },
  ),
  {
    ...model(
      SILERO,
      "Voice activity detector (Silero v6.2.0)",
      "Finds the speech in a recording so silence is skipped. Every model needs it.",
      885_098,
      null,
      {
        installed: ready,
        needs: [],
      },
    ),
    kind: "vad",
    wer_source: "Not a transcription model",
  },
];

const defaults: Record<Usage, string> = {
  files: "large-v3-turbo-q8_0",
  live: "small-q8_0",
};
const FREE_BYTES = 182_400_000_000;
let downloadingId: string | null = null;
const cancelFlags = new Set<string>();

function modelsView(): ModelsView {
  return {
    models: catalogue.map((m) => ({
      ...m,
      missing_needs:
        m.kind === "model" && !catalogue.find((c) => c.id === SILERO)?.installed
          ? [SILERO]
          : [],
      default_for: (["files", "live"] as Usage[]).filter(
        (u) => defaults[u] === m.id && m.installed,
      ),
      downloading: downloadingId === m.id,
    })),
    default_files: defaults.files,
    default_live: defaults.live,
    models_dir: "/home/nayu/.local/share/com.bruha.recorder/models",
    free_bytes: FREE_BYTES,
  };
}

async function download(id: string): Promise<void> {
  const target = catalogue.find((m) => m.id === id);
  if (!target) throw `Unknown model: ${id}`;
  if (downloadingId)
    throw `A download is already running (${downloadingId}). Cancel it or wait for it to finish.`;
  if (target.installed) return;
  downloadingId = id;
  cancelFlags.delete(id);
  const silero = catalogue.find((m) => m.id === SILERO);
  const steps: { file: ModelView; resume: number }[] = [];
  if (silero && !silero.installed && target.kind === "model")
    steps.push({ file: silero, resume: 0 });
  steps.push({ file: target, resume: target.partial_bytes });
  try {
    for (const { file, resume } of steps) {
      const total = file.size_bytes;
      let done = resume;
      const tick = Math.ceil(total / 25);
      while (done < total) {
        await delay(file.kind === "vad" ? 60 : 110);
        if (cancelFlags.has(id)) {
          file.partial_bytes = done;
          emit("model-finished", { id, error: CANCELLED, cancelled: true });
          throw CANCELLED;
        }
        if (HOLD && file === target && done >= total * 0.36) continue;
        done = Math.min(total, done + tick);
        emit("model-progress", {
          id: file.id,
          phase: "downloading",
          done,
          total,
        } satisfies ModelProgress);
      }
      emit("model-progress", {
        id: file.id,
        phase: "verifying",
        done: total,
        total,
      } satisfies ModelProgress);
      await delay(400);
      file.installed = true;
      file.partial_bytes = 0;
      emit("model-progress", {
        id: file.id,
        phase: "installed",
        done: total,
        total,
      } satisfies ModelProgress);
    }
    emit("model-finished", { id, error: null, cancelled: false });
  } finally {
    downloadingId = null;
  }
}

// ---- recording and the live transcript ----------------------------------------------------------

interface Rec {
  state: RecordView["state"];
  startedAt: number;
  pausedAt: number | null;
  pausedTotal: number;
  title: string;
}

let rec: Rec = {
  state: "idle",
  startedAt: 0,
  pausedAt: null,
  pausedTotal: 0,
  title: "",
};
let live: LiveView & { used: boolean } = {
  default_on: false,
  next_on: false,
  running: false,
  used: false,
};
let liveTimer: ReturnType<typeof setInterval> | null = null;
let seeded = false;

function recView(): RecordView {
  const elapsed =
    rec.state === "idle"
      ? 0
      : (rec.pausedAt ?? Date.now()) - rec.startedAt - rec.pausedTotal;
  return {
    state: rec.state,
    elapsed_ms: elapsed,
    title: rec.title,
    mic_lost: false,
    alert: null,
  };
}

function liveView(): LiveView {
  return {
    default_on: live.default_on,
    next_on: live.next_on,
    running: live.running,
  };
}

function liveClock(): number {
  return recView().elapsed_ms;
}

let lineAt = 0;
function emitLiveLine(): void {
  const text = LINES[lineAt % LINES.length] ?? "";
  lineAt += 1;
  const start = Math.max(0, liveClock() - 6000);
  emit("live_segment", {
    start_ms: start,
    end_ms: start + 5000,
    text,
  } satisfies LiveSegment);
}

function startLive(): void {
  live.running = true;
  live.used = true;
  liveTimer = setInterval(emitLiveLine, 3000);
}

function endLive(): void {
  live.running = false;
  if (liveTimer) clearInterval(liveTimer);
  liveTimer = null;
}

function seedRecording(): void {
  if (seeded) return;
  seeded = true;
  if (!REC) return;
  rec = {
    state: REC === "paused" ? "paused" : "recording",
    startedAt: Date.now() - (12 * 60 + 4) * 1000,
    pausedAt: REC === "paused" ? Date.now() : null,
    pausedTotal: 0,
    title: "Weekly sync",
  };
  if (REC === "plain") {
    // A recording with no live session, so the switch can be turned on during it.
    live = { default_on: false, next_on: false, running: false, used: false };
    return;
  }
  live = {
    default_on: false,
    next_on: true,
    running: REC !== "paused",
    used: true,
  };
  setTimeout(() => {
    lineAt = 0;
    for (let i = 0; i < 9; i += 1) {
      const start = 20_000 + i * 24_000;
      emit("live_segment", {
        start_ms: start,
        end_ms: start + 5000,
        text: LINES[i % LINES.length] ?? "",
      } satisfies LiveSegment);
    }
    if (REC === "behind") {
      emit("live_status", {
        behind_ms: 34_000,
        notice: "behind",
        text: BEHIND_TEXT,
      } satisfies LiveStatus);
    }
  }, 30);
}

// ---- updates ------------------------------------------------------------------------------------

const UPDATE_CHECK_FAILED =
  "The update server did not answer. Check your connection and try again.";
const UPDATE_REFUSED =
  "The update did not pass its security check, so it was not installed.";
const UPDATE_TOTAL = 38_400_000;

let updateKnown = ["available", "downloading", "install-error"].includes(
  UPDATE,
);
let installing = false;

function updateView(): UpdateView {
  return {
    current: "0.1.0",
    available: updateKnown ? { version: "0.2.0" } : null,
  };
}

async function updateInstall(): Promise<void> {
  if (rec.state !== "idle") throw MSG_UPDATE_BUSY;
  if (!updateKnown)
    throw "There is no update to install. Check for updates first.";
  if (installing) throw "An update is already installing.";
  installing = true;
  try {
    const send = (progress: UpdateProgress) =>
      emit("update-progress", progress);
    const stopAt = UPDATE === "downloading" ? 0.42 : 1;
    for (let done = 0; done < UPDATE_TOTAL * stopAt; ) {
      await delay(120);
      done = Math.min(UPDATE_TOTAL * stopAt, done + UPDATE_TOTAL / 24);
      send({
        phase: "downloading",
        done: Math.round(done),
        total: UPDATE_TOTAL,
      });
    }
    if (UPDATE === "downloading") return await new Promise<never>(() => {});
    if (UPDATE === "install-error") throw UPDATE_REFUSED;
    send({ phase: "installing", done: UPDATE_TOTAL, total: UPDATE_TOTAL });
    // The real app restarts here, so the call never returns.
    await new Promise<never>(() => {});
  } finally {
    installing = false;
  }
}

// ---- the commands -------------------------------------------------------------------------------

function entryFor(folder: unknown): LibraryEntry {
  const found = entries.find((e) => e.folder === folder);
  if (!found) throw "That folder is not a recording in the library.";
  return found;
}

export async function mockInvoke(
  command: string,
  args: Record<string, unknown>,
): Promise<unknown> {
  await delay(60);
  switch (command) {
    case "library_list":
      if (SCENARIO === "error")
        throw "The upload list could not be read: expected value at line 1 column 1";
      return structuredClone(entries);
    case "library_reveal":
      entryFor(args.folder);
      return;
    case "ensure_mixed": {
      const target = entryFor(args.folder);
      await delay(700);
      target.mixed ??= [`${target.folder}/${target.base} - recording.ogg`];
      return target.mixed;
    }
    case "models_list":
      if (MODELS === "error")
        throw "Disk error: the models folder could not be read: permission denied";
      return modelsView();
    case "model_download":
      return download(String(args.id));
    case "model_cancel":
      cancelFlags.add(String(args.id));
      return;
    case "model_delete": {
      const target = catalogue.find((m) => m.id === args.id);
      if (!target) throw `Unknown model: ${String(args.id)}`;
      target.installed = false;
      target.partial_bytes = 0;
      return;
    }
    case "model_set_default": {
      const target = catalogue.find((m) => m.id === args.id);
      if (!target) throw `Unknown model: ${String(args.id)}`;
      if (!target.installed) throw `${target.label} is not downloaded yet.`;
      defaults[args.usage as Usage] = target.id;
      return;
    }
    case "transcribe": {
      const target = entryFor(args.folder);
      if (!anyModel()) throw MSG_NEEDS_MODEL;
      if (target.status === "Recording")
        throw "A recording is running in that folder.";
      const current = jobs.get(target.folder);
      if (
        current &&
        ["queued", "preparing", "transcribing"].includes(current.phase)
      )
        return;
      setJob({ folder: target.folder, phase: "queued" });
      queue.push(target.folder);
      void runWorker();
      return;
    }
    case "transcribe_cancel": {
      const folder = String(args.folder);
      const at = queue.indexOf(folder);
      if (at >= 0) {
        queue.splice(at, 1);
        setJob({ folder, phase: "cancelled" });
      } else if (running?.folder === folder) {
        running.cancelled = true;
      } else if (jobs.has(folder)) {
        setJob({ folder, phase: "cancelled" });
      }
      return;
    }
    case "transcribe_state":
      return [...jobs.values()];
    case "transcript_get": {
      const target = entryFor(args.folder);
      if (target.transcript !== "Saved") throw "No transcript yet.";
      return cannedTranscript();
    }
    case "transcript_open":
      return;
    case "live_get":
      return liveView();
    case "live_set": {
      const enabled = Boolean(args.enabled);
      if (rec.state === "idle") {
        live.next_on = enabled;
        return liveView();
      }
      if (!enabled) {
        endLive();
        return liveView();
      }
      if (live.running) return liveView();
      if (live.used) throw LIVE_ENDED;
      if (!anyModel()) throw NEEDS_LIVE_MODEL;
      startLive();
      return liveView();
    }
    case "live_set_default":
      live.default_on = Boolean(args.enabled);
      return liveView();
    case "record_status":
      seedRecording();
      return recView();
    case "record_start": {
      if (rec.state !== "idle") throw "A recording is already running.";
      const title =
        typeof args.title === "string" && args.title.trim()
          ? args.title.trim()
          : "Meeting";
      rec = {
        state: "recording",
        startedAt: Date.now(),
        pausedAt: null,
        pausedTotal: 0,
        title,
      };
      live.used = false;
      live.running = false;
      lineAt = 0;
      if (live.next_on || live.default_on) {
        if (anyModel()) startLive();
        else
          emit("live_status", {
            behind_ms: 0,
            notice: "needs_model",
            text: NEEDS_LIVE_MODEL,
          } satisfies LiveStatus);
      }
      return recView();
    }
    case "record_pause":
      if (rec.state === "recording")
        rec = { ...rec, state: "paused", pausedAt: Date.now() };
      return recView();
    case "record_resume":
      if (rec.state === "paused") {
        rec = {
          ...rec,
          state: "recording",
          pausedTotal:
            rec.pausedTotal + (Date.now() - (rec.pausedAt ?? Date.now())),
          pausedAt: null,
        };
      }
      return recView();
    case "record_stop": {
      if (rec.state === "idle") return recView();
      const minutes = Math.max(1, Math.round(recView().elapsed_ms / 60_000));
      endLive();
      const name = `2026-12-04 09.15 ${rec.title}`;
      entries = [
        entry(name, "2026-12-04T09:15:00+08:00", minutes, {
          upload: { state: "Queued" },
          source: "manual",
          live_transcript: live.used,
        }),
        ...entries,
      ];
      rec = {
        state: "idle",
        startedAt: 0,
        pausedAt: null,
        pausedTotal: 0,
        title: "",
      };
      live.next_on = live.default_on;
      return recView();
    }
    case "window_open_settings":
      return;
    case "update_status":
      return updateView();
    case "update_check":
      await delay(700);
      if (UPDATE === "check-error") throw UPDATE_CHECK_FAILED;
      if (UPDATE === "found") updateKnown = true;
      return updateView();
    case "update_install":
      return updateInstall();
    default:
      throw `The dev mock has no command ${command}.`;
  }
}
