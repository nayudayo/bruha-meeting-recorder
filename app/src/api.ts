// The windows' side of the app's commands. Outside Tauri (the Vite dev server, used for visual
// review) an in-memory stand-in answers, with the same error text the app gives. The settings and
// consent windows use the four settings commands at the top; the main window uses the rest, whose
// stand-in is `mock.ts`.

import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export interface Settings {
  server_url: string | null;
  meet_auto_start: boolean;
  upload_enabled: boolean;
  consent_acknowledged: boolean;
}

export interface SettingsView extends Settings {
  has_key: boolean;
  /** Set when the stored key could not be read; only the key row shows it. */
  key_error: string | null;
  extension_connected: boolean;
}

const insideTauri = "__TAURI_INTERNALS__" in window;

// Dev only: in a plain browser the page is drawn at the real window size on a grey table: 420x560
// for settings and consent, 1100x720 (800x600 on a narrow screen) for the main window.
if (!insideTauri && import.meta.env.DEV)
  document.documentElement.dataset.frame = location.pathname.endsWith(
    "main.html",
  )
    ? "main"
    : "preview";

const LOCAL_HOST = /^(localhost|127\.0\.0\.1|[^/]+\.localhost)(:\d+)?$/i;
const KEY_SHAPE = /^bos_rec_[A-Za-z0-9_-]{43}$/;

// The address a fresh install starts with (the app's DEFAULT_SERVER_URL).
const DEFAULT_SERVER_URL = "https://os.bruhaos.com";

// Dev only: ?mock=ready starts with a key and a connected extension. The address is preset.
function mockStart(): SettingsView {
  const ready = new URLSearchParams(location.search).get("mock") === "ready";
  return {
    server_url: DEFAULT_SERVER_URL,
    meet_auto_start: false,
    upload_enabled: true,
    consent_acknowledged: false,
    has_key: ready,
    key_error: null,
    extension_connected: ready,
  };
}

let mock: SettingsView | null = null;

function mockState(): SettingsView {
  mock ??= mockStart();
  return mock;
}

function mockUrlError(raw: string | null): string | null {
  const text = raw?.trim();
  if (!text) return null;
  let url: URL;
  try {
    url = new URL(text);
  } catch {
    return "That is not a web address.";
  }
  if (url.protocol === "https:") return null;
  if (url.protocol === "http:" && LOCAL_HOST.test(url.host)) return null;
  return "The address must start with https://.";
}

function requireTauriOrDev(): void {
  if (!insideTauri && !import.meta.env.DEV) {
    throw new Error("This window only works inside the Bruha Recorder app.");
  }
}

export async function getSettings(): Promise<SettingsView> {
  if (insideTauri) return invoke<SettingsView>("get_settings");
  requireTauriOrDev();
  return { ...mockState() };
}

export async function saveSettings(settings: Settings): Promise<void> {
  if (insideTauri) return invoke("save_settings", { settings });
  requireTauriOrDev();
  const error = mockUrlError(settings.server_url);
  if (error) throw error;
  // An empty box saves the default again, as the app does.
  Object.assign(mockState(), settings, {
    server_url: settings.server_url?.trim() || DEFAULT_SERVER_URL,
    consent_acknowledged: mockState().consent_acknowledged,
  });
}

export async function setKey(key: string): Promise<void> {
  if (insideTauri) return invoke("set_key", { key });
  requireTauriOrDev();
  if (!KEY_SHAPE.test(key.trim())) {
    throw "That is not a recorder key. It starts with bos_rec_ and has 51 characters.";
  }
  mockState().has_key = true;
}

export async function ackConsent(): Promise<void> {
  if (insideTauri) return invoke("ack_consent");
  requireTauriOrDev();
  mockState().consent_acknowledged = true;
}

/** The text of a rejected command (the app sends a string) or of an Error. */
export function messageOf(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  return "Something went wrong. Try again.";
}

// ---- the main window ---------------------------------------------------------------------------

/** Where a recording stands in the upload queue (`recorder_core::library::UploadState`). */
export type UploadState =
  | { state: "NotQueued" | "Queued" | "Uploading" | "Done" }
  | { state: "Failed" | "Dropped"; detail: string };

/** Where the newest transcript stands on its way to bruhaOS (`TranscriptUploadState`). */
export type TranscriptUploadState =
  | {
      state:
        | "LocalOnly"
        | "NotQueued"
        | "WaitingForRecording"
        | "Queued"
        | "Uploading"
        | "Done";
    }
  | { state: "Failed" | "Dropped"; detail: string };

export interface LibraryEntry {
  folder: string;
  base: string;
  title: string;
  started_at: string;
  duration_ms: number;
  source: "meet" | "manual";
  status: "Recording" | "Complete" | "Interrupted";
  /** The parts of the mixed file, or null when the recording has none yet. */
  mixed: string[] | null;
  tracks: string[];
  speakers: boolean;
  transcript: "None" | "Saved";
  live_transcript: boolean;
  upload: UploadState;
  transcript_upload: TranscriptUploadState;
}

/** What happened to a finished transcript's trip to bruhaOS (`transcriber::UploadNote`). */
export type UploadNote =
  | { state: "queued" | "upload_off" | "local_only" }
  | { state: "not_queued"; detail: string };

export type TranscribePhase =
  | { phase: "queued" | "preparing" | "cancelled" }
  | { phase: "transcribing"; percent: number }
  | { phase: "done"; upload: UploadNote }
  | { phase: "failed"; message: string };

export type TranscribeStatus = { folder: string } & TranscribePhase;

export interface LiveView {
  default_on: boolean;
  next_on: boolean;
  running: boolean;
}

export interface LiveSegment {
  start_ms: number;
  end_ms: number;
  text: string;
}

export interface LiveStatus {
  behind_ms: number;
  notice: "behind" | "failed" | "needs_model" | null;
  text: string | null;
}

export interface RecordView {
  state: "setup_needed" | "idle" | "recording" | "paused" | "stopping";
  elapsed_ms: number;
  title: string;
  mic_lost: boolean;
  alert:
    | "desktop_denied"
    | "meeting_silent"
    | "save_incomplete"
    | "detector_broken"
    | null;
}

export interface SegmentView {
  start_ms: number;
  end_ms: number;
  text: string;
  speaker: string | null;
}

export interface TranscriptView {
  model_id: string;
  language: string;
  created_at: string;
  rtf: number;
  segments: SegmentView[];
}

export type Usage = "files" | "live";

export interface ModelView {
  id: string;
  label: string;
  kind: "model" | "vad";
  use_note: string;
  url: string;
  sha256: string;
  size_bytes: number;
  license: string;
  license_note: string;
  tagalog_wer: number | null;
  wer_source: string;
  needs: string[];
  installed: boolean;
  /** Bytes of an unfinished download kept for resume. */
  partial_bytes: number;
  missing_needs: string[];
  /** Measured on this computer: transcription time divided by audio length. */
  measured_rtf: number | null;
  default_for: Usage[];
  downloading: boolean;
}

export interface ModelsView {
  models: ModelView[];
  default_files: string;
  default_live: string;
  models_dir: string;
  free_bytes: number | null;
}

export interface ModelProgress {
  id: string;
  phase: "downloading" | "verifying" | "installed";
  done: number;
  total: number;
}

export interface ModelFinished {
  id: string;
  error: string | null;
  cancelled: boolean;
}

/** One command: the app's, inside Tauri; the in-memory stand-in (`mock.ts`) in the dev server. */
async function call<T>(
  command: string,
  args?: Record<string, unknown>,
): Promise<T> {
  if (insideTauri) return invoke<T>(command, args);
  requireTauriOrDev();
  // The literal `import.meta.env.DEV` test lets the bundler drop the mock from a production build.
  if (import.meta.env.DEV) {
    const { mockInvoke } = await import("./mock");
    return (await mockInvoke(command, args ?? {})) as T;
  }
  throw new Error("This window only works inside the Bruha Recorder app.");
}

export const libraryList = () => call<LibraryEntry[]>("library_list");
export const libraryReveal = (folder: string) =>
  call<void>("library_reveal", { folder });
export const ensureMixed = (folder: string) =>
  call<string[]>("ensure_mixed", { folder });

export const modelsList = () => call<ModelsView>("models_list");
export const modelDownload = (id: string) =>
  call<void>("model_download", { id });
export const modelCancel = (id: string) => call<void>("model_cancel", { id });
export const modelDelete = (id: string) => call<void>("model_delete", { id });
export const modelSetDefault = (usage: Usage, id: string) =>
  call<void>("model_set_default", { usage, id });

export const transcribe = (folder: string) =>
  call<void>("transcribe", { folder });
export const transcribeCancel = (folder: string) =>
  call<void>("transcribe_cancel", { folder });
export const transcribeState = () =>
  call<TranscribeStatus[]>("transcribe_state");
export const transcriptGet = (folder: string) =>
  call<TranscriptView>("transcript_get", { folder });
export const transcriptOpen = (folder: string) =>
  call<void>("transcript_open", { folder });

export const liveGet = () => call<LiveView>("live_get");
export const liveSet = (enabled: boolean) =>
  call<LiveView>("live_set", { enabled });
export const liveSetDefault = (enabled: boolean) =>
  call<LiveView>("live_set_default", { enabled });

export const recordStatus = () => call<RecordView>("record_status");
export const recordStart = (title: string | null) =>
  call<RecordView>("record_start", { title });
export const recordPause = () => call<RecordView>("record_pause");
export const recordResume = () => call<RecordView>("record_resume");
export const recordStop = () => call<RecordView>("record_stop");

export const openSettingsWindow = () => call<void>("window_open_settings");

/** A newer version the release feed announced (`updates::UpdateInfo`). */
export interface UpdateInfo {
  version: string;
}

/** The running version, and the newer one when a check found it (`updates::UpdateView`). */
export interface UpdateView {
  current: string;
  available: UpdateInfo | null;
}

/** `update-progress` while an update downloads and installs (`updates::UpdateProgress`). */
export interface UpdateProgress {
  phase: "downloading" | "installing";
  done: number;
  total: number | null;
}

export const updateStatus = () => call<UpdateView>("update_status");
export const updateCheck = () => call<UpdateView>("update_check");
export const updateInstall = () => call<void>("update_install");

/** The address `<audio>` plays a recording from: the asset protocol, limited to the recordings folder. */
export function audioSrc(path: string): string {
  return insideTauri ? convertFileSrc(path) : mockAudioSrc(path);
}

let mockAudioSrc: (path: string) => string = () => "";
if (!insideTauri && import.meta.env.DEV) {
  void import("./mock").then((m) => {
    mockAudioSrc = m.mockAudioSrc;
  });
}

export type Stop = () => void;

/** Listens to one of the app's events (`model-progress`, `model-finished`, `transcribe_status`,
 * `live_segment`, `live_status`, `update-found`, `update-progress`). Returns the call that stops
 * listening. */
export async function onEvent<T>(
  name: string,
  handler: (payload: T) => void,
): Promise<Stop> {
  if (insideTauri) return listen<T>(name, (event) => handler(event.payload));
  requireTauriOrDev();
  if (import.meta.env.DEV) {
    const { mockListen } = await import("./mock");
    return mockListen(name, handler as (payload: unknown) => void);
  }
  throw new Error("This window only works inside the Bruha Recorder app.");
}
