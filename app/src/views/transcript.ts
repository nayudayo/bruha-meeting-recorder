// Transcript: the text of one recording, with times and speaker names.

import {
  type LibraryEntry,
  libraryList,
  messageOf,
  type TranscriptView,
  transcribe,
  transcriptGet,
  transcriptOpen,
} from "../api";
import { h, icon, replaceChildren } from "../dom";
import { formatStarted, stamp, transcriptText } from "../format";
import { transcriptUploadLine } from "../sentences";
import type { Ctx, Mounted } from "./types";

const COPIED_MS = 2000;

/** Copies `text`. The clipboard API needs a secure page; a hidden text box is the fallback. */
async function copyText(text: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
    return;
  } catch {
    // Fall through to the text-box copy below.
  }
  const box = h("textarea", {
    class: "offscreen",
    "aria-hidden": "true",
    tabindex: -1,
  });
  box.value = text;
  document.body.append(box);
  box.select();
  const done = document.execCommand("copy");
  box.remove();
  if (!done) throw new Error("The text could not be copied.");
}

export function mountTranscript(ctx: Ctx, folder: string): Mounted {
  let entry: LibraryEntry | null = null;
  let data: TranscriptView | null = null;
  let loadError: string | null = null;
  let actionError: string | null = null;
  let copyTimer: ReturnType<typeof setTimeout> | undefined;

  const title = h("h1", {}, "Transcript");
  const meta = h("p", { class: "hint" });
  const upload = h("p", { class: "hint" });
  const actions = h("div", { class: "head-actions" });
  const body = h("div", { class: "tbody" });
  const problem = h("div", { class: "notice" });
  const status = h("span", {
    class: "hint",
    role: "status",
    id: "copy-status",
  });

  const back = h(
    "button",
    {
      class: "btn ghost sm back",
      type: "button",
      id: "transcript-back",
      onclick: () => ctx.go({ view: "library" }),
    },
    icon("back", 16),
    "Library",
  );
  const el = h(
    "section",
    { class: "view", "aria-label": "Transcript" },
    back,
    h(
      "header",
      { class: "vhead tall" },
      h("div", { class: "vtitle" }, title, meta, upload),
      actions,
    ),
    problem,
    body,
  );

  async function onCopy(): Promise<void> {
    if (!data) return;
    try {
      await copyText(transcriptText(data.segments));
      clearTimeout(copyTimer);
      copyTimer = setTimeout(() => {
        status.textContent = "";
      }, COPIED_MS);
      status.textContent = "Copied";
    } catch (error) {
      actionError = messageOf(error);
      paint();
    }
  }

  async function onOpenFile(): Promise<void> {
    actionError = null;
    try {
      await transcriptOpen(folder);
    } catch (error) {
      actionError = messageOf(error);
    }
    paint();
  }

  async function onAgain(): Promise<void> {
    actionError = null;
    try {
      await transcribe(folder);
      ctx.go({ view: "library" });
    } catch (error) {
      actionError = messageOf(error);
      paint();
    }
  }

  function paint(): void {
    title.textContent = entry?.title ?? "Transcript";
    meta.textContent = data
      ? `${entry ? `${formatStarted(entry.started_at)} · ` : ""}${data.model_id} · ${data.segments.length} ${data.segments.length === 1 ? "segment" : "segments"}`
      : entry
        ? formatStarted(entry.started_at)
        : "";
    upload.textContent =
      entry && data ? transcriptUploadLine(entry.transcript_upload) : "";
    upload.hidden = !upload.textContent;

    if (data) {
      replaceChildren(
        actions,
        h(
          "button",
          {
            class: "btn ghost sm",
            type: "button",
            id: "transcript-copy",
            onclick: () => void onCopy(),
          },
          icon("copy", 16),
          "Copy",
        ),
        h(
          "button",
          {
            class: "btn ghost sm",
            type: "button",
            id: "transcript-file",
            onclick: () => void onOpenFile(),
          },
          icon("file", 16),
          "Open file",
        ),
        h(
          "button",
          {
            class: "btn ghost sm",
            type: "button",
            id: "transcript-again",
            onclick: () => void onAgain(),
          },
          "Transcribe again",
        ),
        status,
      );
    } else {
      replaceChildren(actions);
    }
    replaceChildren(
      problem,
      loadError
        ? h(
            "p",
            { class: "err", role: "alert", id: "transcript-error" },
            loadError,
          )
        : actionError
          ? h("p", { class: "err", role: "alert" }, actionError)
          : null,
    );
    if (loadError) {
      replaceChildren(body);
      return;
    }
    if (!data) {
      replaceChildren(
        body,
        h(
          "div",
          { class: "skel-block", "aria-hidden": "true" },
          ...Array.from({ length: 6 }, () => h("span", { class: "skel-line" })),
        ),
      );
      return;
    }
    if (data.segments.length === 0) {
      replaceChildren(
        body,
        h(
          "div",
          { class: "empty" },
          icon("file", 32),
          h("h2", {}, "No speech found"),
          h(
            "p",
            { class: "hint" },
            "The model heard no speech in this recording.",
          ),
        ),
      );
      return;
    }
    let previous: string | null = null;
    replaceChildren(
      body,
      h(
        "ol",
        { class: "segs", "aria-label": "Transcript text" },
        ...data.segments.map((s) => {
          const speaker = s.speaker?.trim() || null;
          const shown =
            speaker !== null && speaker !== previous ? speaker : null;
          previous = speaker;
          return h(
            "li",
            { class: `seg-row${shown ? " turn" : ""}` },
            h("span", { class: "mono stamp" }, stamp(s.start_ms)),
            h("span", { class: "who" }, shown),
            h("span", { class: "said" }, s.text.trim()),
          );
        }),
      ),
    );
  }

  async function load(): Promise<void> {
    const [transcript, library] = await Promise.allSettled([
      transcriptGet(folder),
      libraryList(),
    ]);
    if (library.status === "fulfilled")
      entry = library.value.find((e) => e.folder === folder) ?? null;
    if (transcript.status === "fulfilled") data = transcript.value;
    else loadError = messageOf(transcript.reason);
    paint();
  }

  paint();
  void load();

  return {
    el,
    destroy() {
      clearTimeout(copyTimer);
    },
  };
}
