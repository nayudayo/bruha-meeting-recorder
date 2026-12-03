// One audio player for the whole window. A recording's mixed file can come in several parts; they
// play one after the other. The player keeps going when the view changes, so the Library only draws
// its state.

import { audioSrc } from "./api";
import { createStore } from "./store";

export interface PlayerState {
  /** The recording folder that is loaded, or null. */
  folder: string | null;
  playing: boolean;
  /** Index of the part that plays, and how many parts there are. */
  part: number;
  parts: number;
  time: number;
  duration: number;
  error: string | null;
}

const IDLE: PlayerState = {
  folder: null,
  playing: false,
  part: 0,
  parts: 0,
  time: 0,
  duration: 0,
  error: null,
};

export const playerStore = createStore<PlayerState>(IDLE);

const audio = new Audio();
audio.preload = "metadata";
let paths: string[] = [];

function patch(change: Partial<PlayerState>): void {
  playerStore.update((s) => ({ ...s, ...change }));
}

function load(part: number): void {
  const path = paths[part];
  if (path === undefined) return;
  audio.src = audioSrc(path);
  patch({ part, time: 0, duration: 0 });
}

async function start(): Promise<void> {
  try {
    await audio.play();
    patch({ playing: true, error: null });
  } catch (error) {
    patch({
      playing: false,
      error: `The recording could not be played: ${error instanceof Error ? error.message : String(error)}`,
    });
  }
}

audio.addEventListener("timeupdate", () => patch({ time: audio.currentTime }));
audio.addEventListener("loadedmetadata", () =>
  patch({ duration: Number.isFinite(audio.duration) ? audio.duration : 0 }),
);
audio.addEventListener("pause", () => patch({ playing: false }));
audio.addEventListener("play", () => patch({ playing: true }));
audio.addEventListener("error", () => {
  if (!audio.src) return;
  patch({
    playing: false,
    error:
      "The recording could not be played. Open the folder to check the file.",
  });
});
audio.addEventListener("ended", () => {
  const next = playerStore.get().part + 1;
  if (next < paths.length) {
    load(next);
    void start();
  } else {
    patch({ playing: false, part: 0, time: 0 });
    load(0);
  }
});

/** Plays the recording, pauses it if it is the one playing, or resumes it if it is the one paused. */
export async function toggle(folder: string, parts: string[]): Promise<void> {
  const state = playerStore.get();
  if (state.folder === folder) {
    if (state.playing) audio.pause();
    else await start();
    return;
  }
  audio.pause();
  paths = parts;
  playerStore.set({ ...IDLE, folder, parts: parts.length });
  load(0);
  await start();
}

export function seek(seconds: number): void {
  audio.currentTime = seconds;
  patch({ time: seconds });
}

export function stop(): void {
  audio.pause();
  audio.removeAttribute("src");
  audio.load();
  paths = [];
  playerStore.set(IDLE);
}
