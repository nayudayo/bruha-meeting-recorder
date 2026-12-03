// Record: start, pause and stop a recording, with an optional live transcript beside it.

import {
  liveSet,
  liveSetDefault,
  messageOf,
  type RecordView,
  recordPause,
  recordResume,
  recordStart,
  recordStop,
  transcribe,
} from "../api";
import { glyph, h, icon, replaceChildren, whenOn } from "../dom";
import { formatClock } from "../format";
import { MIC_LOST_TEXT, MSG_NEEDS_MODEL, recordAlertText } from "../sentences";
import {
  applyRecord,
  liveStore,
  recordStore,
  refreshLive,
  savedStore,
} from "../services";
import { bindSegmented, setBusy } from "../ui";
import type { Ctx, Mounted } from "./types";

const TICK_MS = 250;
const NEEDS_LIVE_MODEL =
  "Live transcript needs a model. Download one in Engines first.";

function busyState(state: RecordView["state"]): boolean {
  return state === "recording" || state === "paused" || state === "stopping";
}

function segGroup(id: string, labelledBy: string): HTMLElement {
  return h(
    "div",
    { class: "seg", id, role: "group", "aria-labelledby": labelledBy },
    h(
      "button",
      { type: "button", "data-value": "off", "aria-pressed": "true" },
      "Off",
    ),
    h(
      "button",
      { type: "button", "data-value": "on", "aria-pressed": "false" },
      "On",
    ),
  );
}

export function mountRecord(ctx: Ctx): Mounted {
  let record = recordStore.get();
  let syncedAt = performance.now();
  let working = false;
  let startError: string | null = null;
  let liveError: string | null = null;
  let savedError: string | null = null;

  const title = h("input", {
    class: "inp",
    id: "title",
    type: "text",
    placeholder: "Meeting",
    maxlength: "80",
    autocomplete: "off",
    "aria-describedby": "title-hint",
  });
  const startBtn = h(
    "button",
    { class: "btn wide", type: "submit", id: "start" },
    icon("mic", 18),
    "Start recording",
  );
  const startReason = h("p", { class: "hint", id: "start-reason" });
  const startErr = h("p", {
    class: "err",
    role: "alert",
    id: "start-error",
    hidden: true,
  });
  const idleBox = h(
    "form",
    { class: "panel", id: "record-form", novalidate: true },
    h(
      "div",
      { class: "fld" },
      h("label", { for: "title" }, "Title"),
      title,
      h(
        "span",
        { class: "hint", id: "title-hint" },
        "Blank takes the Meet call's title.",
      ),
    ),
    startBtn,
    startReason,
    startErr,
  );

  const clock = h(
    "p",
    {
      class: "clock",
      id: "clock",
      role: "timer",
      "aria-label": "Elapsed time",
    },
    "00:00",
  );
  const runTitle = h("p", { class: "run-title", id: "run-title" });
  const runState = h("p", { id: "run-state" });
  const micLost = h(
    "p",
    { class: "hint", id: "mic-lost", hidden: true },
    MIC_LOST_TEXT,
  );
  const pauseBtn = h("button", {
    class: "btn ghost",
    type: "button",
    id: "pause",
  });
  const stopBtn = h(
    "button",
    { class: "btn", type: "button", id: "stop" },
    icon("stop", 18),
    "Stop",
  );
  const runErr = h("p", {
    class: "err",
    role: "alert",
    id: "run-error",
    hidden: true,
  });
  const runBox = h(
    "div",
    { class: "panel running", id: "running" },
    clock,
    runTitle,
    runState,
    micLost,
    h("div", { class: "run-actions" }, pauseBtn, stopBtn),
    runErr,
  );

  const alertEl = h("p", {
    class: "err",
    role: "alert",
    id: "record-alert",
    hidden: true,
  });
  const savedBox = h("div", {
    class: "panel saved",
    id: "saved-panel",
    hidden: true,
  });

  const liveSeg = segGroup("live", "live-label");
  const liveDefaultSeg = segGroup("live-default", "live-default-label");
  const live = bindSegmented(liveSeg, false);
  const liveDefault = bindSegmented(liveDefaultSeg, false);
  const liveErr = h("p", {
    class: "err",
    role: "alert",
    id: "live-error",
    hidden: true,
  });
  const toggles = h(
    "div",
    { class: "panel dividers" },
    h(
      "div",
      { class: "setrow" },
      h(
        "div",
        {},
        h("div", { class: "t", id: "live-label" }, "Live transcript"),
        h("span", { class: "hint" }, "Draft text while you record"),
      ),
      liveSeg,
    ),
    h(
      "div",
      { class: "setrow" },
      h(
        "div",
        { class: "t", id: "live-default-label" },
        "Live for every recording",
      ),
      liveDefaultSeg,
    ),
    liveErr,
  );

  const liveHead = h(
    "div",
    { class: "live-head" },
    h("h2", {}, "Live transcript"),
  );
  const liveNotice = h("p", {
    class: "live-notice",
    id: "live-notice",
    role: "status",
    hidden: true,
  });
  const liveLog = h("ol", {
    class: "live-log",
    id: "live-log",
    role: "log",
    "aria-label": "Live transcript text",
  });
  let pinned = true;
  liveLog.addEventListener("scroll", () => {
    pinned =
      liveLog.scrollHeight - liveLog.scrollTop - liveLog.clientHeight < 40;
  });
  const liveEmpty = h("div", { class: "live-empty", id: "live-empty" });
  const liveBox = h(
    "section",
    { class: "livebox", "aria-label": "Live transcript" },
    liveHead,
    liveNotice,
    liveEmpty,
    liveLog,
  );

  const el = h(
    "section",
    { class: "view", "aria-label": "Record" },
    h(
      "header",
      { class: "vhead" },
      h("div", { class: "vtitle" }, h("h1", {}, "Record")),
    ),
    h(
      "div",
      { class: "rec-grid" },
      h(
        "div",
        { class: "rec-main" },
        alertEl,
        idleBox,
        runBox,
        savedBox,
        toggles,
      ),
      liveBox,
    ),
  );

  function showError(
    target: HTMLElement,
    text: string | null,
    withEngines = false,
  ): void {
    target.hidden = text === null;
    replaceChildren(
      target,
      text,
      withEngines && (text === MSG_NEEDS_MODEL || text === NEEDS_LIVE_MODEL)
        ? h(
            "button",
            {
              class: "link",
              type: "button",
              onclick: () => ctx.go({ view: "engines" }),
            },
            "Open Engines",
          )
        : null,
    );
  }

  function paintClock(): void {
    const extra =
      record.state === "recording" ? performance.now() - syncedAt : 0;
    clock.textContent = formatClock(record.elapsed_ms + extra);
  }

  function paintSaved(): void {
    const saved = savedStore.get();
    const show = record.state === "idle" && saved !== null;
    savedBox.hidden = !show;
    if (!show || !saved) return;
    replaceChildren(
      savedBox,
      glyph("disc", `Saved: ${saved.title}`),
      h(
        "div",
        { class: "run-actions" },
        h(
          "button",
          {
            class: "btn ghost",
            type: "button",
            id: "transcribe-now",
            onclick: async () => {
              savedError = null;
              try {
                await transcribe(saved.folder);
                ctx.go({ view: "library" });
              } catch (error) {
                savedError = messageOf(error);
                paintSaved();
              }
            },
          },
          "Transcribe now",
        ),
        h(
          "button",
          {
            class: "btn ghost",
            type: "button",
            id: "show-library",
            onclick: () => ctx.go({ view: "library" }),
          },
          "Open Library",
        ),
      ),
      savedError
        ? h(
            "p",
            { class: "err", role: "alert" },
            savedError,
            savedError === MSG_NEEDS_MODEL
              ? h(
                  "button",
                  {
                    class: "link",
                    type: "button",
                    onclick: () => ctx.go({ view: "engines" }),
                  },
                  "Open Engines",
                )
              : null,
          )
        : null,
    );
  }

  function paintRecord(): void {
    const busy = busyState(record.state);
    idleBox.hidden = busy;
    runBox.hidden = !busy;
    const setup = record.state === "setup_needed";
    startBtn.setAttribute("aria-disabled", String(setup));
    startReason.textContent = setup ? "Finish setup before recording." : "";
    startReason.hidden = !setup;
    showError(startErr, startError);
    if (busy) {
      runTitle.textContent = record.title;
      replaceChildren(
        runState,
        record.state === "recording"
          ? glyph("disc", "Recording")
          : record.state === "paused"
            ? glyph("ring", "Paused")
            : glyph("ring", "Saving"),
      );
      micLost.hidden = !record.mic_lost;
      const paused = record.state === "paused";
      replaceChildren(
        pauseBtn,
        icon(paused ? "play" : "pause", 18),
        paused ? "Resume" : "Pause",
      );
      pauseBtn.setAttribute(
        "aria-disabled",
        String(record.state === "stopping"),
      );
      stopBtn.setAttribute(
        "aria-disabled",
        String(record.state === "stopping"),
      );
      setBusy(stopBtn, record.state === "stopping");
      paintClock();
    }
    alertEl.hidden = record.alert === null;
    alertEl.textContent = record.alert ? recordAlertText(record.alert) : "";
    paintSaved();
    paintLive();
  }

  function paintLive(): void {
    const state = liveStore.get();
    const busy = busyState(record.state);
    live.set(busy ? state.view.running : state.view.next_on);
    liveDefault.set(state.view.default_on);
    showError(liveErr, liveError, true);

    const listening = busy ? state.view.running : state.view.next_on;
    replaceChildren(
      liveHead,
      h("h2", {}, "Live transcript"),
      glyph(
        state.view.running ? "disc" : "ring",
        state.view.running
          ? "Live"
          : listening
            ? "On for the next recording"
            : "Off",
      ),
    );
    // The same Open Engines link as the switch's error, for the needs-a-model notice.
    showError(liveNotice, state.notice, true);

    replaceChildren(
      liveLog,
      ...state.segments.map((s) =>
        h(
          "li",
          { class: "live-line" },
          h("span", { class: "mono stamp" }, formatClock(s.start_ms)),
          h("span", { class: "said" }, s.text),
        ),
      ),
    );
    // Follow the newest line unless the reader scrolled up. The notice above the log can change its
    // height, so "at the bottom" is remembered from the reader's own scrolling, not measured here.
    if (pinned) liveLog.scrollTop = liveLog.scrollHeight;
    // A log that scrolls is reachable by keyboard; one that fits is not a tab stop.
    if (liveLog.scrollHeight > liveLog.clientHeight) liveLog.tabIndex = 0;
    else liveLog.removeAttribute("tabindex");

    const none = state.segments.length === 0;
    liveEmpty.hidden = !none;
    liveLog.hidden = none;
    if (none) {
      replaceChildren(
        liveEmpty,
        icon("mic", 28),
        state.view.running
          ? h("h3", {}, "Listening")
          : listening
            ? h("h3", {}, "Starts with the recording")
            : h("h3", {}, "Live transcript is off"),
        h(
          "p",
          { class: "hint" },
          state.view.running
            ? "Text appears after the first spoken lines."
            : listening
              ? "Press Start recording."
              : "Turn it on to see text here while you record.",
        ),
      );
    }
  }

  async function run(
    action: () => Promise<RecordView>,
    errorTarget: HTMLElement,
    button: HTMLElement,
  ): Promise<void> {
    if (working) return;
    working = true;
    setBusy(button, true);
    showError(errorTarget, null);
    try {
      await applyRecord(await action());
      await refreshLive();
    } catch (error) {
      showError(errorTarget, messageOf(error));
    } finally {
      working = false;
      setBusy(button, false);
    }
  }

  idleBox.addEventListener("submit", (event) => {
    event.preventDefault();
    if (startBtn.getAttribute("aria-disabled") === "true") return;
    startError = null;
    void run(() => recordStart(title.value.trim() || null), startErr, startBtn);
  });
  pauseBtn.addEventListener(
    "click",
    whenOn(
      () =>
        void run(
          () => (record.state === "paused" ? recordResume() : recordPause()),
          runErr,
          pauseBtn,
        ),
    ),
  );
  stopBtn.addEventListener(
    "click",
    whenOn(() => void run(() => recordStop(), runErr, stopBtn)),
  );

  async function onLive(
    wanted: boolean,
    seg: ReturnType<typeof bindSegmented>,
  ): Promise<void> {
    liveError = null;
    try {
      const view = await liveSet(wanted);
      liveStore.update((s) => ({ ...s, view }));
    } catch (error) {
      seg.set(!wanted);
      liveError = messageOf(error);
    }
    paintLive();
  }

  liveSeg.addEventListener("click", (event) => {
    const button = (event.target as HTMLElement).closest("button[data-value]");
    if (button) void onLive(live.value(), live);
  });
  liveDefaultSeg.addEventListener("click", (event) => {
    const button = (event.target as HTMLElement).closest("button[data-value]");
    if (!button) return;
    const wanted = liveDefault.value();
    liveSetDefault(wanted).then(
      (view) => {
        liveStore.update((s) => ({ ...s, view }));
        liveError = null;
        paintLive();
      },
      (error: unknown) => {
        liveDefault.set(!wanted);
        liveError = messageOf(error);
        paintLive();
      },
    );
  });

  const stops = [
    recordStore.subscribe((next) => {
      record = next;
      syncedAt = performance.now();
      if (next.state !== "idle") savedError = null;
      paintRecord();
    }),
    liveStore.subscribe(() => paintLive()),
    savedStore.subscribe(() => paintSaved()),
  ];
  const timer = setInterval(() => {
    if (record.state === "recording") paintClock();
  }, TICK_MS);

  paintRecord();
  void refreshLive().then(paintLive);

  return {
    el,
    destroy() {
      for (const stop of stops) stop();
      clearInterval(timer);
    },
  };
}
