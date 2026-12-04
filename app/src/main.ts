import "./styles.css";
import "./window.css";
import { messageOf, openSettingsWindow } from "./api";
import {
  focusHeading,
  glyph,
  h,
  type IconName,
  icon,
  replaceChildren,
} from "./dom";
import { formatClock } from "./format";
import { stop as stopPlayer } from "./player";
import { problemStore, recordStore, startServices } from "./services";
import { byId, showMessage } from "./ui";
import { mountUpdates } from "./updates";
import { mountEngines } from "./views/engines";
import { mountLibrary } from "./views/library";
import { mountRecord } from "./views/record";
import { mountTranscript } from "./views/transcript";
import type { Ctx, Mounted, Route } from "./views/types";

const NAV: {
  view: "library" | "record" | "engines";
  label: string;
  icon: IconName;
}[] = [
  { view: "library", label: "Library", icon: "library" },
  { view: "record", label: "Record", icon: "mic" },
  { view: "engines", label: "Engines", icon: "cpu" },
];

const stage = byId("stage");
const viewHost = byId("view");
const nav = byId("nav");

function parseRoute(): Route {
  const hash = location.hash.slice(1);
  if (hash.startsWith("transcript/")) {
    const folder = decodeURIComponent(hash.slice("transcript/".length));
    if (folder) return { view: "transcript", folder };
  }
  if (hash === "record" || hash === "engines") return { view: hash };
  return { view: "library" };
}

function toHash(route: Route): string {
  return route.view === "transcript"
    ? `transcript/${encodeURIComponent(route.folder)}`
    : route.view;
}

const ctx: Ctx = {
  go(route) {
    const next = `#${toHash(route)}`;
    if (location.hash === next) show();
    else location.hash = next;
  },
};

const navButtons = new Map<string, HTMLButtonElement>();
for (const item of NAV) {
  const button = h(
    "button",
    {
      type: "button",
      id: `nav-${item.view}`,
      onclick: () => ctx.go({ view: item.view }),
    },
    icon(item.icon, 20),
    item.label,
  );
  navButtons.set(item.view, button);
  nav.append(h("li", {}, button));
}

let current: Mounted | null = null;
let first = true;

function show(): void {
  const route = parseRoute();
  current?.destroy();
  const mounted =
    route.view === "record"
      ? mountRecord(ctx)
      : route.view === "engines"
        ? mountEngines(ctx)
        : route.view === "transcript"
          ? mountTranscript(ctx, route.folder)
          : mountLibrary(ctx);
  current = mounted;
  replaceChildren(viewHost, mounted.el);
  // A transcript belongs to the Library, so the Library stays marked.
  const section = route.view === "transcript" ? "library" : route.view;
  for (const [view, button] of navButtons) {
    if (view === section) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
  stage.scrollTop = 0;
  if (!first) focusHeading(mounted.el);
  first = false;
  document.title = `${route.view[0]?.toUpperCase()}${route.view.slice(1)} · Bruha Recorder`;
}

// The sidebar's recording pill: visible from every view while a recording runs.
const pill = byId<HTMLButtonElement>("rec-pill");
pill.addEventListener("click", () => ctx.go({ view: "record" }));
recordStore.subscribe((record) => {
  const busy =
    record.state === "recording" ||
    record.state === "paused" ||
    record.state === "stopping";
  pill.hidden = !busy;
  if (!busy) return;
  const word =
    record.state === "recording"
      ? "Recording"
      : record.state === "paused"
        ? "Paused"
        : "Saving";
  replaceChildren(
    pill,
    glyph(
      record.state === "recording" ? "disc" : "ring",
      `${word} ${formatClock(record.elapsed_ms)}`,
    ),
    h("span", { class: "hint pill-title" }, record.title),
  );
  pill.setAttribute(
    "aria-label",
    `${word} ${record.title}, ${formatClock(record.elapsed_ms)}. Open Record.`,
  );
});

problemStore.subscribe((text) => showMessage(byId("problem"), text));

mountUpdates(byId("updates"));

const settings = byId<HTMLButtonElement>("open-settings");
settings.append(icon("sliders", 20), "Settings");
settings.addEventListener("click", () => {
  const error = byId("settings-error");
  showMessage(error, null);
  openSettingsWindow().catch((e: unknown) => showMessage(error, messageOf(e)));
});

// A region that scrolls is reachable by keyboard; one that fits is not a tab stop.
new ResizeObserver(() => {
  const scrolls = stage.scrollHeight > stage.clientHeight;
  if (scrolls) {
    stage.tabIndex = 0;
    stage.setAttribute("role", "region");
    stage.setAttribute("aria-label", "Content");
  } else {
    stage.tabIndex = -1;
    stage.removeAttribute("role");
    stage.removeAttribute("aria-label");
  }
}).observe(viewHost);

window.addEventListener("hashchange", show);
window.addEventListener("pagehide", stopPlayer);
show();
void startServices();
