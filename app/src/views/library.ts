// Library: every recording on this computer, newest first, with play, transcribe and open-folder.

import {
  ensureMixed,
  type LibraryEntry,
  libraryList,
  libraryReveal,
  messageOf,
  type TranscribeStatus,
  transcribe,
  transcribeCancel,
} from "../api";
import { bar, glyph, h, icon, replaceChildren, whenOn } from "../dom";
import {
  formatClock,
  formatDuration,
  formatStarted,
  matchesQuery,
} from "../format";
import { playerStore, seek, toggle } from "../player";
import { MSG_NEEDS_MODEL, rowStatus, uploadNoteText } from "../sentences";
import { jobsStore, libraryVersion } from "../services";
import type { Ctx, Mounted } from "./types";

const REFRESH_MS = 5000;
const SKELETON_ROWS = 5;

function activeJob(job: TranscribeStatus | undefined): boolean {
  return (
    job?.phase === "queued" ||
    job?.phase === "preparing" ||
    job?.phase === "transcribing"
  );
}

function sourceLabel(entry: LibraryEntry): string {
  return entry.source === "meet" ? "Meet" : "Manual";
}

function metaLine(entry: LibraryEntry): string {
  const parts = [
    formatStarted(entry.started_at),
    formatDuration(entry.duration_ms),
    sourceLabel(entry),
  ];
  if (entry.status === "Interrupted") parts.push("Unfinished");
  return parts.join(" · ");
}

function writeQuery(query: string): void {
  const url = new URL(location.href);
  if (query) url.searchParams.set("q", query);
  else url.searchParams.delete("q");
  history.replaceState(history.state, "", url);
}

export function mountLibrary(ctx: Ctx): Mounted {
  let entries: LibraryEntry[] | null = null;
  let loadError: string | null = null;
  let query = new URL(location.href).searchParams.get("q") ?? "";
  const mixing = new Set<string>();
  const rowErrors = new Map<string, string>();
  let player = playerStore.get();

  const search = h("input", {
    class: "inp search",
    type: "search",
    placeholder: "Search",
    "aria-label": "Search recordings",
    autocomplete: "off",
    spellcheck: "false",
    value: query,
    id: "library-search",
  });
  const count = h("p", { class: "hint", "aria-live": "polite" });
  const notice = h("div", { class: "notice" });
  const list = h("ul", { class: "rows", "aria-label": "Recordings" });
  const el = h(
    "section",
    { class: "view", "aria-label": "Library" },
    h(
      "header",
      { class: "vhead" },
      h("div", { class: "vtitle" }, h("h1", {}, "Library"), count),
      h("div", { class: "search-wrap" }, icon("search", 18), search),
    ),
    notice,
    list,
  );

  function captureFocus(): { folder: string; act: string } | null {
    const active = document.activeElement;
    if (!(active instanceof HTMLElement) || !list.contains(active)) return null;
    const folder = active.closest<HTMLElement>("[data-folder]")?.dataset.folder;
    return folder && active.dataset.act
      ? { folder, act: active.dataset.act }
      : null;
  }

  function restoreFocus(target: { folder: string; act: string } | null): void {
    if (!target) return;
    for (const row of list.querySelectorAll<HTMLElement>("[data-folder]")) {
      if (row.dataset.folder !== target.folder) continue;
      row
        .querySelector<HTMLElement>(`[data-act="${target.act}"]`)
        ?.focus({ preventScroll: true });
    }
  }

  async function onPlay(entry: LibraryEntry): Promise<void> {
    rowErrors.delete(entry.folder);
    let parts = entry.mixed;
    if (!parts) {
      mixing.add(entry.folder);
      render();
      try {
        parts = await ensureMixed(entry.folder);
        entry.mixed = parts;
      } catch (error) {
        rowErrors.set(entry.folder, messageOf(error));
        return;
      } finally {
        mixing.delete(entry.folder);
        render();
      }
    }
    await toggle(entry.folder, parts);
  }

  async function onTranscribe(entry: LibraryEntry): Promise<void> {
    rowErrors.delete(entry.folder);
    try {
      await transcribe(entry.folder);
    } catch (error) {
      rowErrors.set(entry.folder, messageOf(error));
      render();
    }
  }

  async function onCancel(entry: LibraryEntry): Promise<void> {
    try {
      await transcribeCancel(entry.folder);
    } catch (error) {
      rowErrors.set(entry.folder, messageOf(error));
      render();
    }
  }

  async function onReveal(entry: LibraryEntry): Promise<void> {
    try {
      await libraryReveal(entry.folder);
    } catch (error) {
      rowErrors.set(entry.folder, messageOf(error));
      render();
    }
  }

  function playButton(entry: LibraryEntry): HTMLElement {
    const playing = player.folder === entry.folder && player.playing;
    const recordingNow = entry.status === "Recording";
    return h(
      "button",
      {
        class: `icon-btn play${playing ? " on" : ""}`,
        type: "button",
        "data-act": "play",
        "aria-label": `${playing ? "Pause" : "Play"} ${entry.title}`,
        "aria-busy": mixing.has(entry.folder) ? "true" : undefined,
        "aria-disabled": recordingNow ? "true" : undefined,
        title: recordingNow ? "Recording now" : undefined,
        onclick: whenOn(() => void onPlay(entry)),
      },
      icon(playing ? "pause" : "play", 20),
    );
  }

  function actionCell(
    entry: LibraryEntry,
    job: TranscribeStatus | undefined,
  ): HTMLElement {
    const cell = h("div", { class: "row-actions" });
    const cancel = () =>
      h(
        "button",
        {
          class: "btn ghost sm",
          type: "button",
          "data-act": "cancel",
          onclick: () => void onCancel(entry),
        },
        "Cancel",
      );
    if (job?.phase === "queued") {
      cell.append(h("span", { class: "hint" }, "Waiting"), cancel());
    } else if (job?.phase === "preparing") {
      cell.append(
        h("span", { class: "hint", "aria-busy": "true" }, "Preparing audio"),
        cancel(),
      );
    } else if (job?.phase === "transcribing") {
      cell.append(
        h(
          "span",
          { class: "job", "data-job": "transcribing" },
          bar(job.percent, `Transcribing ${entry.title}`),
          h("span", { class: "mono pct" }, `${job.percent}%`),
        ),
        cancel(),
      );
    } else if (entry.status === "Recording") {
      cell.append(h("span", { class: "hint" }, "Recording now"));
    } else if (entry.transcript === "Saved") {
      cell.append(
        h(
          "button",
          {
            class: "btn ghost sm",
            type: "button",
            "data-act": "open",
            onclick: () => ctx.go({ view: "transcript", folder: entry.folder }),
          },
          icon("file", 16),
          "Transcript",
        ),
      );
    } else {
      cell.append(
        h(
          "button",
          {
            class: "btn ghost sm",
            type: "button",
            "data-act": "transcribe",
            onclick: () => void onTranscribe(entry),
          },
          job?.phase === "failed" ? "Try again" : "Transcribe",
        ),
      );
    }
    cell.append(
      h(
        "button",
        {
          class: "btn ghost sm folder",
          type: "button",
          "data-act": "reveal",
          "aria-label": `Open folder of ${entry.title}`,
          title: "Open folder",
          onclick: () => void onReveal(entry),
        },
        icon("folder", 18),
      ),
    );
    return cell;
  }

  function statusCell(
    entry: LibraryEntry,
    job: TranscribeStatus | undefined,
  ): HTMLElement {
    const status = rowStatus(entry);
    let detail = status.detail;
    if (job?.phase === "done" && entry.transcript_upload.state === "NotQueued")
      detail = uploadNoteText(job.upload);
    const cell = h(
      "div",
      { class: "row-status" },
      glyph(status.transcript.on ? "disc" : "ring", status.transcript.text),
    );
    if (detail)
      cell.append(h("span", { class: "hint clamp", title: detail }, detail));
    return cell;
  }

  function playerStrip(entry: LibraryEntry): HTMLElement | null {
    if (player.folder !== entry.folder) return null;
    const range = h("input", {
      class: "seek",
      type: "range",
      min: 0,
      max: player.duration || 1,
      step: "0.1",
      value: player.time,
      "aria-label": `Seek in ${entry.title}`,
      "data-seek": "",
      oninput: (event) =>
        seek(Number((event.currentTarget as HTMLInputElement).value)),
    });
    const part =
      player.parts > 1
        ? h(
            "span",
            { class: "hint" },
            `Part ${player.part + 1} of ${player.parts}`,
          )
        : null;
    return h(
      "div",
      { class: "row-player" },
      range,
      h(
        "span",
        { class: "mono hint", "data-time": "" },
        `${formatClock(player.time * 1000)} / ${formatClock(player.duration * 1000)}`,
      ),
      part,
    );
  }

  function buildRow(listed: LibraryEntry): HTMLElement {
    const job = jobsStore.get().get(listed.folder);
    // A job that just finished has written its files; the next library read says so too.
    const entry: LibraryEntry =
      job?.phase === "done" && listed.transcript === "None"
        ? { ...listed, transcript: "Saved" }
        : listed;
    const failure = job?.phase === "failed" ? job.message : null;
    const problem =
      rowErrors.get(entry.folder) ??
      (player.folder === entry.folder ? player.error : null) ??
      failure;
    const needsModel = problem === MSG_NEEDS_MODEL;
    return h(
      "li",
      {
        class: `row${activeJob(job) ? " busy" : ""}`,
        "data-folder": entry.folder,
      },
      playButton(entry),
      h(
        "div",
        { class: "row-main" },
        h("span", { class: "row-title", title: entry.title }, entry.title),
        h("span", { class: "hint row-meta" }, metaLine(entry)),
      ),
      statusCell(entry, job),
      actionCell(entry, job),
      playerStrip(entry),
      problem
        ? h(
            "p",
            { class: "err row-err", role: "alert" },
            problem,
            needsModel
              ? h(
                  "button",
                  {
                    class: "link",
                    type: "button",
                    "data-act": "engines",
                    onclick: () => ctx.go({ view: "engines" }),
                  },
                  "Open Engines",
                )
              : null,
          )
        : null,
    );
  }

  function skeleton(): HTMLElement[] {
    return Array.from({ length: SKELETON_ROWS }, () =>
      h(
        "li",
        { class: "row skel", "aria-hidden": "true" },
        h("span", { class: "skel-dot" }),
        h("span", { class: "skel-line" }),
        h("span", { class: "skel-line short" }),
      ),
    );
  }

  function emptyState(): HTMLElement {
    return h(
      "li",
      { class: "empty" },
      icon("library", 32),
      h("h2", {}, "No recordings"),
      h("p", { class: "hint" }, "Start one in Record."),
      h(
        "button",
        {
          class: "btn",
          type: "button",
          id: "library-record",
          onclick: () => ctx.go({ view: "record" }),
        },
        icon("mic", 18),
        "Record",
      ),
    );
  }

  function noMatch(): HTMLElement {
    return h(
      "li",
      { class: "empty" },
      icon("search", 32),
      h("h2", {}, "No match"),
      h("p", { class: "hint" }, `Nothing in the library matches “${query}”.`),
      h(
        "button",
        {
          class: "btn ghost",
          type: "button",
          id: "library-clear",
          onclick: () => {
            query = "";
            search.value = "";
            writeQuery("");
            render();
            search.focus();
          },
        },
        "Clear search",
      ),
    );
  }

  function render(): void {
    const focus = captureFocus();
    if (loadError) {
      replaceChildren(
        notice,
        h(
          "p",
          { class: "err", role: "alert", id: "library-error" },
          loadError,
          h(
            "button",
            {
              class: "link",
              type: "button",
              id: "library-retry",
              onclick: () => void load(),
            },
            "Retry",
          ),
        ),
      );
    } else {
      replaceChildren(notice);
    }
    if (entries === null) {
      count.textContent = "";
      replaceChildren(list, ...(loadError ? [] : skeleton()));
      list.setAttribute("aria-busy", loadError ? "false" : "true");
      return;
    }
    list.setAttribute("aria-busy", "false");
    const shown = entries.filter((e) => matchesQuery(e, query));
    const noun = (n: number) => `${n} ${n === 1 ? "recording" : "recordings"}`;
    count.textContent = query
      ? `${shown.length} of ${noun(entries.length)}`
      : noun(entries.length);
    if (entries.length === 0) replaceChildren(list, emptyState());
    else if (shown.length === 0) replaceChildren(list, noMatch());
    else replaceChildren(list, ...shown.map(buildRow));
    restoreFocus(focus);
  }

  async function load(): Promise<void> {
    try {
      entries = await libraryList();
      loadError = null;
    } catch (error) {
      // The app's own sentences already say what could not be read ("The upload list could not be read: ...").
      loadError = messageOf(error);
    }
    render();
  }

  function paintPlayer(): void {
    const row = list.querySelector<HTMLElement>(
      `[data-folder="${CSS.escape(player.folder ?? "")}"]`,
    );
    if (!row) return;
    const range = row.querySelector<HTMLInputElement>("[data-seek]");
    if (range && document.activeElement !== range) {
      range.max = String(player.duration || 1);
      range.value = String(player.time);
    }
    const time = row.querySelector<HTMLElement>("[data-time]");
    if (time)
      time.textContent = `${formatClock(player.time * 1000)} / ${formatClock(player.duration * 1000)}`;
  }

  search.addEventListener("input", () => {
    query = search.value;
    writeQuery(query);
    render();
  });

  const stops = [
    playerStore.subscribe((next) => {
      const structural =
        next.folder !== player.folder ||
        next.playing !== player.playing ||
        next.part !== player.part ||
        next.error !== player.error;
      player = next;
      if (structural) render();
      else paintPlayer();
    }),
    jobsStore.subscribe(() => render()),
    libraryVersion.subscribe(() => void load()),
  ];
  const timer = setInterval(() => {
    if (!document.hidden) void load();
  }, REFRESH_MS);

  render();
  void load();

  return {
    el,
    destroy() {
      for (const stop of stops) stop();
      clearInterval(timer);
    },
  };
}
