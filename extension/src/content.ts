import type { ContentMessage } from "./background";
import { meetSessionFromUrl, parseCallState } from "./parse/callState";
import {
  type CaptionEmit,
  CaptionTracker,
  findCaptionsRegion,
  parseCaptions,
} from "./parse/captions";
import { parseTitle } from "./parse/title";

// Runs inside meet.google.com. It only reads the page (D4 A: nothing in Meet changes), and it
// reports names and timings, never caption text (D13 A). The service worker owns the host port.

declare const chrome: {
  runtime: {
    sendMessage(message: ContentMessage): Promise<unknown> | undefined;
  };
};

const MUTATION_THROTTLE_MS = 250;
const TICK_MS = 1000;
/** Re-report the page state this often so the service worker rebuilds it after a restart. */
const REPORT_EVERY_MS = 10_000;
const UNKNOWN_LIMIT_MS = 60_000;

let session: string | null = null;
let tracker = new CaptionTracker();
let lastReportKey = "";
let lastReportAt = 0;
let unknownSince: number | null = null;
let healthSent = false;
let lastSendError = "";
let stopped = false;
let throttle: ReturnType<typeof setTimeout> | null = null;
const timers: ReturnType<typeof setInterval>[] = [];
const observer = new MutationObserver(scheduleTick);

function stop(): void {
  stopped = true;
  observer.disconnect();
  for (const timer of timers) clearInterval(timer);
  if (throttle !== null) clearTimeout(throttle);
}

function reportSendError(error: unknown): void {
  const text = error instanceof Error ? error.message : String(error);
  if (/context invalidated/i.test(text)) {
    stop(); // the extension was reloaded; a new content script takes over on the next page load
    return;
  }
  if (text !== lastSendError)
    console.warn("Bruha Recorder could not reach its service worker:", text);
  lastSendError = text;
}

function send(message: ContentMessage): void {
  if (stopped) return;
  try {
    chrome.runtime.sendMessage(message)?.catch(reportSendError);
  } catch (error) {
    reportSendError(error);
  }
}

function sendEmits(
  meetSession: string,
  emits: CaptionEmit[],
  at: number,
): void {
  for (const emit of emits) {
    send({
      type: "event",
      message:
        emit.kind === "speaker_changed"
          ? {
              kind: "speaker_changed",
              meet_session: meetSession,
              name: emit.name,
              at,
            }
          : {
              kind: "caption_block",
              meet_session: meetSession,
              name: emit.name,
              duration_ms: emit.duration_ms,
              at,
            },
    });
  }
}

function enterSession(next: string | null): void {
  if (session !== null) sendEmits(session, tracker.finish(), Date.now());
  session = next;
  tracker = new CaptionTracker();
  lastReportKey = "";
  unknownSince = null;
  healthSent = false;
}

function watchDetector(meetSession: string, known: boolean, now: number): void {
  if (known) {
    unknownSince = null;
    healthSent = false;
    return;
  }
  unknownSince ??= now;
  if (!healthSent && now - unknownSince >= UNKNOWN_LIMIT_MS) {
    healthSent = true;
    send({
      type: "event",
      message: { kind: "detector_health", meet_session: meetSession, at: now },
    });
  }
}

function tick(): void {
  if (stopped) return;
  const now = Date.now();
  const current = meetSessionFromUrl(location.href);
  if (current !== session) enterSession(current);
  if (session === null) return;

  const state = parseCallState(document);
  const title = parseTitle(document, location.href);
  const key = `${state}|${title ?? ""}`;
  if (key !== lastReportKey || now - lastReportAt >= REPORT_EVERY_MS) {
    lastReportKey = key;
    lastReportAt = now;
    send({ type: "call_state", session, state, title });
  }
  watchDetector(session, state !== "unknown", now);

  if (state === "in_call") {
    const region = findCaptionsRegion(document);
    sendEmits(
      session,
      tracker.update(region ? parseCaptions(region) : [], now),
      now,
    );
  } else if (state === "not_in_call") {
    sendEmits(session, tracker.finish(), now);
  }
}

function scheduleTick(): void {
  if (throttle !== null) return;
  throttle = setTimeout(() => {
    throttle = null;
    tick();
  }, MUTATION_THROTTLE_MS);
}

observer.observe(document.body, {
  childList: true,
  subtree: true,
  characterData: true,
});
timers.push(setInterval(tick, TICK_MS));
tick();
