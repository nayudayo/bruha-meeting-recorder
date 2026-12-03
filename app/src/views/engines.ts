// Engines: the free models that run on this computer. Nothing downloads without a click.

import {
  type ModelsView,
  type ModelView,
  messageOf,
  modelCancel,
  modelDelete,
  modelSetDefault,
  modelsList,
  type Usage,
} from "../api";
import { bar, type Child, glyph, h, icon, replaceChildren } from "../dom";
import { formatBytes, hourTakes, percentOf } from "../format";
import {
  type Download,
  downloadsStore,
  modelsVersion,
  startDownload,
} from "../services";
import { confirmDialog } from "./dialog";
import type { Ctx, Mounted } from "./types";

/** Disc left free after a download (`models::FREE_MARGIN`). */
const FREE_MARGIN = 256 * 1024 * 1024;
const CANCELLED_PREFIX = "The download was cancelled";

function usageWord(usage: Usage): string {
  return usage === "files" ? "files" : "live";
}

export function mountEngines(_ctx: Ctx): Mounted {
  let view: ModelsView | null = null;
  let loadError: string | null = null;
  const cardErrors = new Map<string, string>();

  const head = h("p", { class: "hint", id: "engines-where" });
  const notice = h("div", { class: "notice" });
  const list = h("ul", { class: "cards", "aria-label": "Models" });
  const vad = h("div", { class: "vad", id: "vad-row" });
  const el = h(
    "section",
    { class: "view", "aria-label": "Engines" },
    h(
      "header",
      { class: "vhead" },
      h("div", { class: "vtitle" }, h("h1", {}, "Engines"), head),
    ),
    notice,
    list,
    vad,
  );

  async function load(): Promise<void> {
    try {
      view = await modelsList();
      loadError = null;
    } catch (error) {
      loadError = `The model list could not be read: ${messageOf(error)}`;
    }
    render();
  }

  function needBytes(model: ModelView, v: ModelsView): number {
    const vadFile = v.models.find((m) => m.kind === "vad");
    const vadBytes =
      model.missing_needs.length > 0 && vadFile ? vadFile.size_bytes : 0;
    return model.size_bytes - model.partial_bytes + vadBytes + FREE_MARGIN;
  }

  async function onDownload(
    model: ModelView,
    opener: HTMLElement,
  ): Promise<void> {
    if (!view) return;
    cardErrors.delete(model.id);
    const need = needBytes(model, view);
    if (view.free_bytes !== null && view.free_bytes < need) {
      cardErrors.set(
        model.id,
        `Not enough free disk space: ${Math.round(need / 1_000_000)} MB needed, ${Math.round(view.free_bytes / 1_000_000)} MB free.`,
      );
      render();
      return;
    }
    const vadFile = view.models.find((m) => m.kind === "vad");
    const body: (string | HTMLElement)[] = [
      h(
        "p",
        {},
        `${formatBytes(model.size_bytes - model.partial_bytes)} from huggingface.co, saved on this computer.`,
      ),
    ];
    if (model.missing_needs.length > 0 && vadFile) {
      body.push(
        h(
          "p",
          {},
          `The voice detector (Silero, ${formatBytes(vadFile.size_bytes)}) downloads with your first model.`,
        ),
      );
    }
    body.push(
      h(
        "p",
        { class: "hint" },
        `License ${model.license}.${view.free_bytes !== null ? ` Free space ${formatBytes(view.free_bytes)}.` : ""}`,
      ),
    );
    const ok = await confirmDialog(opener, {
      title: `Download ${model.label}?`,
      body,
      confirm: model.partial_bytes > 0 ? "Resume download" : "Download",
      focus: "confirm",
    });
    if (!ok) return;
    startDownload(model.id);
  }

  async function onDelete(
    model: ModelView,
    opener: HTMLElement,
  ): Promise<void> {
    const ok = await confirmDialog(opener, {
      title: `Delete ${model.label}?`,
      body: [
        h("p", {}, "The file leaves this computer. You can download it again."),
      ],
      confirm: "Delete",
      focus: "cancel",
    });
    if (!ok) return;
    cardErrors.delete(model.id);
    try {
      await modelDelete(model.id);
    } catch (error) {
      cardErrors.set(model.id, messageOf(error));
    }
    await load();
  }

  async function onDefault(model: ModelView, usage: Usage): Promise<void> {
    cardErrors.delete(model.id);
    try {
      await modelSetDefault(usage, model.id);
    } catch (error) {
      cardErrors.set(model.id, messageOf(error));
    }
    await load();
  }

  function downloadCell(model: ModelView, download: Download): HTMLElement {
    const label =
      download.phase === "verifying"
        ? "Checking the file"
        : download.phase === "starting"
          ? "Starting"
          : download.file === "vad"
            ? `Voice detector ${percentOf(download.done, download.total)}%`
            : `${percentOf(download.done, download.total)}% of ${formatBytes(download.total)}`;
    return h(
      "div",
      {
        class: "dl",
        "data-progress": download.phase,
        "data-pct":
          download.file === "model"
            ? percentOf(download.done, download.total)
            : undefined,
      },
      bar(
        download.phase === "verifying"
          ? 100
          : percentOf(download.done, download.total),
        `Downloading ${model.label}`,
      ),
      h("span", { class: "hint mono" }, label),
      h(
        "button",
        {
          class: "btn ghost sm",
          type: "button",
          "data-act": "cancel",
          onclick: () => {
            modelCancel(model.id).catch((error: unknown) => {
              cardErrors.set(model.id, messageOf(error));
              render();
            });
          },
        },
        "Cancel",
      ),
    );
  }

  function buttons(model: ModelView, download: Download | undefined): Child[] {
    if (download && download.error === null)
      return [downloadCell(model, download)];
    if (model.installed) {
      const out: Child[] = [glyph("disc", "Installed")];
      for (const usage of ["files", "live"] as const) {
        if (!model.default_for.includes(usage)) {
          out.push(
            h(
              "button",
              {
                class: "btn ghost sm",
                type: "button",
                "data-act": `use-${usage}`,
                onclick: () => void onDefault(model, usage),
              },
              `Use for ${usageWord(usage)}`,
            ),
          );
        }
      }
      out.push(
        h(
          "button",
          {
            class: "btn ghost sm",
            type: "button",
            "data-act": "delete",
            "aria-label": `Delete ${model.label}`,
            onclick: (event) =>
              void onDelete(model, event.currentTarget as HTMLElement),
          },
          icon("trash", 16),
          "Delete",
        ),
      );
      return out;
    }
    const resume = model.partial_bytes > 0;
    return [
      h(
        "button",
        {
          class: "btn ghost sm",
          type: "button",
          "data-act": "download",
          "aria-label": `${resume ? "Resume" : "Download"} ${model.label}`,
          onclick: (event) =>
            void onDownload(model, event.currentTarget as HTMLElement),
        },
        icon("download", 16),
        resume ? "Resume" : "Download",
        h(
          "span",
          { class: "opt" },
          ` · ${formatBytes(model.size_bytes - model.partial_bytes)}`,
        ),
      ),
      resume
        ? h(
            "span",
            { class: "hint" },
            `${formatBytes(model.partial_bytes)} kept`,
          )
        : null,
    ];
  }

  function speedLine(model: ModelView): string {
    return model.measured_rtf === null
      ? "speed: measured on first use"
      : `speed: an hour of audio takes ${hourTakes(model.measured_rtf)} here`;
  }

  function card(model: ModelView): HTMLElement {
    const download = downloadsStore.get().get(model.id);
    const problem = cardErrors.get(model.id) ?? download?.error ?? null;
    const cancelled = problem?.startsWith(CANCELLED_PREFIX) ?? false;
    const wer =
      model.tagalog_wer === null
        ? "not measured"
        : `${model.tagalog_wer.toFixed(1)} per 100 words`;
    return h(
      "li",
      { class: "card", "data-model": model.id },
      h(
        "div",
        { class: "card-head" },
        h("h2", { class: "card-title" }, model.label),
        h(
          "div",
          { class: "badges" },
          ...model.default_for.map((usage) =>
            h("span", { class: "badge" }, `Default for ${usageWord(usage)}`),
          ),
        ),
      ),
      h("p", { class: "hint" }, model.use_note),
      h(
        "dl",
        { class: "facts" },
        h(
          "div",
          {},
          h("dt", {}, "Size"),
          h("dd", { class: "mono" }, formatBytes(model.size_bytes)),
        ),
        h(
          "div",
          {},
          h("dt", {}, "Tagalog errors"),
          h("dd", { class: "mono", title: model.wer_source }, wer),
        ),
        h(
          "div",
          {},
          h("dt", {}, "License"),
          h("dd", { title: model.license_note }, model.license),
        ),
      ),
      h("p", { class: "hint speed" }, speedLine(model)),
      h("div", { class: "card-actions" }, ...buttons(model, download)),
      problem
        ? h(
            "p",
            {
              class: cancelled ? "hint" : "err",
              role: cancelled ? "status" : "alert",
            },
            problem,
          )
        : null,
    );
  }

  function render(): void {
    const focus =
      document.activeElement instanceof HTMLElement &&
      list.contains(document.activeElement)
        ? {
            model:
              document.activeElement.closest<HTMLElement>("[data-model]")
                ?.dataset.model,
            act: document.activeElement.dataset.act,
          }
        : null;
    replaceChildren(
      notice,
      loadError
        ? h(
            "p",
            { class: "err", role: "alert", id: "engines-error" },
            loadError,
            h(
              "button",
              {
                class: "link",
                type: "button",
                id: "engines-retry",
                onclick: () => void load(),
              },
              "Retry",
            ),
          )
        : null,
    );
    if (!view) {
      head.textContent = "";
      replaceChildren(
        list,
        ...(loadError
          ? []
          : Array.from({ length: 4 }, () =>
              h(
                "li",
                { class: "card skel", "aria-hidden": "true" },
                h("span", { class: "skel-line" }),
                h("span", { class: "skel-line short" }),
              ),
            )),
      );
      replaceChildren(vad);
      return;
    }
    head.textContent = `Free space ${view.free_bytes === null ? "unknown" : formatBytes(view.free_bytes)} · ${view.models_dir}`;
    replaceChildren(
      list,
      ...view.models.filter((m) => m.kind === "model").map(card),
    );
    const silero = view.models.find((m) => m.kind === "vad");
    if (silero) {
      replaceChildren(
        vad,
        glyph(
          silero.installed ? "disc" : "ring",
          silero.installed ? "Installed" : "Not downloaded",
        ),
        h("span", { class: "vad-name", title: silero.use_note }, silero.label),
        h(
          "span",
          { class: "hint" },
          silero.installed
            ? `${formatBytes(silero.size_bytes)} · ${silero.license}`
            : `${formatBytes(silero.size_bytes)} · ${silero.license} · downloads with your first model`,
        ),
      );
    } else {
      replaceChildren(vad);
    }
    if (focus?.model && focus.act) {
      list
        .querySelector<HTMLElement>(
          `[data-model="${CSS.escape(focus.model)}"] [data-act="${focus.act}"]`,
        )
        ?.focus({ preventScroll: true });
    }
  }

  const stops = [
    downloadsStore.subscribe(() => render()),
    modelsVersion.subscribe(() => void load()),
  ];
  render();
  void load();

  return {
    el,
    destroy() {
      for (const stop of stops) stop();
    },
  };
}
