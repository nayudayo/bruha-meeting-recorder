// The sidebar's update area: a "Check for updates" row, and when a newer version is out, a small card
// with an Update button. Nothing installs until Update is pressed, and the button is off while a
// recording runs (the app refuses it too).

import { bar, glyph, h, icon, replaceChildren, whenOn } from "./dom";
import { formatBytes, percentOf } from "./format";
import { MSG_UPDATE_BUSY } from "./sentences";
import {
  checkForUpdates,
  installUpdate,
  recordStore,
  type UpdateUi,
  updateStore,
} from "./services";

function recordingBusy(): boolean {
  const { state } = recordStore.get();
  return state === "recording" || state === "paused" || state === "stopping";
}

function progressLine(ui: UpdateUi): string {
  const progress = ui.progress;
  if (!progress || progress.phase === "installing") return "Installing";
  if (progress.total === null) {
    return progress.done > 0
      ? `Downloading ${formatBytes(progress.done)}`
      : "Starting";
  }
  return `${percentOf(progress.done, progress.total)}% of ${formatBytes(progress.total)}`;
}

function checkRow(ui: UpdateUi): HTMLElement {
  const checking = ui.phase === "checking";
  const button = h(
    "button",
    {
      class: "side-btn",
      type: "button",
      id: "check-updates",
      "data-act": "check",
      "aria-busy": checking ? "true" : undefined,
      onclick: whenOn(() => void checkForUpdates()),
    },
    icon("refresh", 20),
    "Check for updates",
  );
  if (checking) button.setAttribute("aria-disabled", "true");
  return button;
}

function offerCard(ui: UpdateUi): HTMLElement {
  const installing = ui.phase === "installing";
  const busy = recordingBusy();
  const title = installing
    ? `Updating to v${ui.version}`
    : `Update available (v${ui.version})`;
  const parts: (HTMLElement | null)[] = [
    h("p", { class: "upd-title", id: "update-title" }, title),
  ];
  if (installing) {
    const percent =
      ui.progress && ui.progress.total !== null
        ? percentOf(ui.progress.done, ui.progress.total)
        : 0;
    const installingNow = ui.progress?.phase === "installing";
    parts.push(
      bar(installingNow ? 100 : percent, "Downloading the update"),
      h("p", { class: "hint mono", role: "status" }, progressLine(ui)),
    );
  } else {
    const update = h(
      "button",
      {
        class: "btn sm wide",
        type: "button",
        id: "install-update",
        "data-act": "install",
        "aria-describedby": busy ? "update-busy" : undefined,
        onclick: whenOn(() => void installUpdate()),
      },
      "Update",
    );
    if (busy) update.setAttribute("aria-disabled", "true");
    parts.push(update);
    if (busy) {
      parts.push(h("p", { class: "hint", id: "update-busy" }, MSG_UPDATE_BUSY));
    }
  }
  return h("div", { class: "upd-card" }, ...parts);
}

/** Draws the update area into `host` and keeps it current. */
export function mountUpdates(host: HTMLElement): void {
  // The record state is polled every second and the store is set again with the same facts. Only a
  // change of what is drawn redraws, so a click or a keyboard focus on a button is never swapped
  // out from under the user.
  let drawn = "";
  function render(): void {
    const ui = updateStore.get();
    const key = JSON.stringify([
      ui.phase,
      ui.version,
      ui.progress,
      ui.error,
      ui.phase === "current" ? ui.current : null,
      recordingBusy(),
    ]);
    if (key === drawn) return;
    drawn = key;
    const active = document.activeElement;
    const act =
      active instanceof HTMLElement && host.contains(active)
        ? active.dataset.act
        : undefined;
    const offered = ui.phase === "available" || ui.phase === "installing";
    replaceChildren(
      host,
      offered ? offerCard(ui) : checkRow(ui),
      ui.phase === "current"
        ? h(
            "p",
            { class: "hint upd-note", role: "status", id: "update-current" },
            glyph(
              "disc",
              ui.current ? `Up to date (v${ui.current})` : "Up to date",
            ),
          )
        : null,
      ui.error
        ? h(
            "p",
            { class: "err upd-note", role: "alert", id: "update-error" },
            ui.error,
          )
        : null,
    );
    if (act) {
      host
        .querySelector<HTMLElement>(`[data-act="${act}"]`)
        ?.focus({ preventScroll: true });
    }
  }
  updateStore.subscribe(render);
  recordStore.subscribe(render);
  render();
}
