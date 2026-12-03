// What the main window keeps while any view is open: the recording clock, the live transcript, the
// transcription jobs and the model downloads. The app's events arrive whether or not the view that
// shows them is on screen, so they land in stores and the views only draw the stores.

import {
  type LibraryEntry,
  type LiveSegment,
  type LiveStatus,
  type LiveView,
  libraryList,
  liveGet,
  type ModelFinished,
  type ModelProgress,
  messageOf,
  modelDownload,
  onEvent,
  type RecordView,
  recordStatus,
  type TranscribeStatus,
  transcribeState,
} from "./api";
import { createStore } from "./store";

const POLL_MS = 1000;
const MAX_LIVE_SEGMENTS = 500;
const SILERO_ID = "silero-v6.2.0";

export const recordStore = createStore<RecordView>({
  state: "idle",
  elapsed_ms: 0,
  title: "",
  mic_lost: false,
  alert: null,
});

export interface LiveState {
  view: LiveView;
  segments: LiveSegment[];
  /** The sentence the app gave for the live transcript, when there is one to show. */
  notice: string | null;
  noticeKind: LiveStatus["notice"];
  behindMs: number;
}

export const liveStore = createStore<LiveState>({
  view: { default_on: false, next_on: false, running: false },
  segments: [],
  notice: null,
  noticeKind: null,
  behindMs: 0,
});

/** The newest status of each recording folder the window has asked to transcribe. */
export const jobsStore = createStore<Map<string, TranscribeStatus>>(new Map());

export interface Download {
  id: string;
  /** `starting` until the first progress arrives. */
  phase: "starting" | "downloading" | "verifying";
  /** Which file the numbers are for: the model, or the voice detector that comes with the first one. */
  file: "model" | "vad";
  done: number;
  total: number;
  error: string | null;
}

export const downloadsStore = createStore<Map<string, Download>>(new Map());
/** Bumped when the model list may have changed. */
export const modelsVersion = createStore(0);
/** Bumped when the library may have changed. */
export const libraryVersion = createStore(0);
/** The recording that was just saved, for the "Transcribe now" offer in the Record view. */
export const savedStore = createStore<LibraryEntry | null>(null);
/** Set when the app cannot be reached; the shell shows it above the view. */
export const problemStore = createStore<string | null>(null);

const bump = (store: { update(f: (n: number) => number): void }) =>
  store.update((n) => n + 1);

export function bumpLibrary(): void {
  bump(libraryVersion);
}

export function startDownload(id: string): void {
  const current = downloadsStore.get().get(id);
  if (current && current.error === null) return;
  setDownload({
    id,
    phase: "starting",
    file: "model",
    done: 0,
    total: 0,
    error: null,
  });
  modelDownload(id).then(
    () => clearDownload(id),
    (error: unknown) => {
      const existing = downloadsStore.get().get(id);
      if (existing) setDownload({ ...existing, error: messageOf(error) });
      bump(modelsVersion);
    },
  );
}

function setDownload(download: Download): void {
  downloadsStore.update((map) => new Map(map).set(download.id, download));
}

function clearDownload(id: string): void {
  downloadsStore.update((map) => {
    const next = new Map(map);
    next.delete(id);
    return next;
  });
  bump(modelsVersion);
}

export function dismissDownloadError(id: string): void {
  clearDownload(id);
}

/** The one model download that is running, if any (a download also fetches the voice detector). */
function activeDownload(): Download | undefined {
  return [...downloadsStore.get().values()].find((d) => d.error === null);
}

function onModelProgress(p: ModelProgress): void {
  const active = activeDownload();
  if (!active) return;
  if (p.phase === "installed") return;
  setDownload({
    ...active,
    phase: p.phase,
    file: p.id === SILERO_ID && active.id !== SILERO_ID ? "vad" : "model",
    done: p.done,
    total: p.total,
  });
}

function onModelFinished(f: ModelFinished): void {
  if (f.error === null) {
    clearDownload(f.id);
    return;
  }
  const existing = downloadsStore.get().get(f.id);
  if (existing) setDownload({ ...existing, error: f.error });
  bump(modelsVersion);
}

function onTranscribe(status: TranscribeStatus): void {
  jobsStore.update((map) => new Map(map).set(status.folder, status));
  if (status.phase === "done") {
    // The upload state has no event of its own: ask the library again a little later.
    bumpLibrary();
    setTimeout(bumpLibrary, 1500);
    setTimeout(bumpLibrary, 6000);
  }
}

function onLiveSegment(segment: LiveSegment): void {
  liveStore.update((s) => ({
    ...s,
    segments: [...s.segments, segment].slice(-MAX_LIVE_SEGMENTS),
  }));
}

function onLiveStatus(status: LiveStatus): void {
  liveStore.update((s) => ({
    ...s,
    notice: status.text,
    noticeKind: status.notice,
    behindMs: status.behind_ms,
  }));
}

export async function refreshLive(): Promise<void> {
  const view = await liveGet();
  liveStore.update((s) => ({ ...s, view }));
}

async function onRecordChange(
  before: RecordView["state"],
  now: RecordView["state"],
): Promise<void> {
  const busy = (s: RecordView["state"]) =>
    s === "recording" || s === "paused" || s === "stopping";
  if (!busy(before) && busy(now)) {
    savedStore.set(null);
    // A start can itself raise a live notice (no model), and that notice may arrive before the
    // window sees the state change, so only the text is cleared here; the notice is cleared on stop.
    liveStore.update((s) => ({ ...s, segments: [], behindMs: 0 }));
  }
  if (busy(before) && now === "idle") {
    liveStore.update((s) => ({ ...s, notice: null, noticeKind: null }));
    await refreshLive();
    bumpLibrary();
    const entries = await libraryList();
    const newest = entries.find((e) => e.status === "Complete");
    if (newest) savedStore.set(newest);
  }
}

export async function pollRecord(): Promise<void> {
  try {
    const next = await recordStatus();
    const before = recordStore.get().state;
    recordStore.set(next);
    problemStore.set(null);
    if (before !== next.state) await onRecordChange(before, next.state);
  } catch (error) {
    problemStore.set(`The app did not answer: ${messageOf(error)}`);
  }
}

/** Applies a record view the app just returned from Start, Pause, Resume or Stop. */
export async function applyRecord(next: RecordView): Promise<void> {
  const before = recordStore.get().state;
  recordStore.set(next);
  if (before !== next.state) await onRecordChange(before, next.state);
}

let started = false;

export async function startServices(): Promise<void> {
  if (started) return;
  started = true;
  await Promise.all([
    onEvent<ModelProgress>("model-progress", onModelProgress),
    onEvent<ModelFinished>("model-finished", onModelFinished),
    onEvent<TranscribeStatus>("transcribe_status", onTranscribe),
    onEvent<LiveSegment>("live_segment", onLiveSegment),
    onEvent<LiveStatus>("live_status", onLiveStatus),
  ]);
  try {
    const [record, jobs] = await Promise.all([
      recordStatus(),
      transcribeState(),
      refreshLive(),
    ]).then(([r, j]) => [r, j] as const);
    recordStore.set(record);
    jobsStore.set(new Map(jobs.map((j) => [j.folder, j])));
  } catch (error) {
    problemStore.set(`The app did not answer: ${messageOf(error)}`);
  }
  setInterval(() => void pollRecord(), POLL_MS);
}
