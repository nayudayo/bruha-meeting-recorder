// Small element builders for the main window. Text always goes in as text, never as markup, so a
// recording title or a speaker name can never become HTML.

export type Child = Node | string | null | undefined | false;
export type Attrs = Record<
  string,
  string | number | boolean | null | undefined | ((event: Event) => void)
>;

function append(parent: ParentNode, children: Child[]): void {
  for (const child of children) {
    if (child === null || child === undefined || child === false) continue;
    parent.append(
      typeof child === "string" ? document.createTextNode(child) : child,
    );
  }
}

/** `h("button", { class: "btn", onclick: fn }, "Label")`. `on…` keys are listeners. */
export function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attrs: Attrs = {},
  ...children: Child[]
): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === null || value === undefined || value === false) continue;
    if (typeof value === "function") {
      el.addEventListener(key.slice(2), value);
    } else if (key === "class") {
      el.className = String(value);
    } else if (value === true) {
      el.setAttribute(key, "");
    } else {
      el.setAttribute(key, String(value));
    }
  }
  append(el, children);
  return el;
}

export function replaceChildren(parent: Element, ...children: Child[]): void {
  parent.replaceChildren();
  append(parent, children);
}

/** A button that stays focusable while it is off: `aria-disabled` and half opacity, as the other windows do. */
export function isOff(el: Element): boolean {
  return el.getAttribute("aria-disabled") === "true";
}

/** Runs `fn` only while the control is on. */
export function whenOn(fn: (event: Event) => void): (event: Event) => void {
  return (event) => {
    const target = event.currentTarget;
    if (target instanceof Element && isOff(target)) {
      event.preventDefault();
      return;
    }
    fn(event);
  };
}

// Lucide icons (ISC licence), one family, 24 x 24, stroke 1.75. The markup is a fixed string here
// and never carries user text.
const ICONS = {
  play: '<polygon points="6 3 20 12 6 21 6 3"/>',
  pause:
    '<rect x="14" y="4" width="4" height="16" rx="1"/><rect x="6" y="4" width="4" height="16" rx="1"/>',
  search: '<circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/>',
  folder:
    '<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/>',
  mic: '<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" x2="12" y1="19" y2="22"/>',
  cpu: '<rect width="16" height="16" x="4" y="4" rx="2"/><rect width="6" height="6" x="9" y="9" rx="1"/><path d="M15 2v2"/><path d="M15 20v2"/><path d="M2 15h2"/><path d="M2 9h2"/><path d="M20 15h2"/><path d="M20 9h2"/><path d="M9 2v2"/><path d="M9 20v2"/>',
  library:
    '<path d="m16 6 4 14"/><path d="M12 6v14"/><path d="M8 8v12"/><path d="M4 4v16"/>',
  sliders:
    '<line x1="21" x2="14" y1="4" y2="4"/><line x1="10" x2="3" y1="4" y2="4"/><line x1="21" x2="12" y1="12" y2="12"/><line x1="8" x2="3" y1="12" y2="12"/><line x1="21" x2="16" y1="20" y2="20"/><line x1="12" x2="3" y1="20" y2="20"/><line x1="14" x2="14" y1="2" y2="6"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="16" x2="16" y1="18" y2="22"/>',
  back: '<path d="m15 18-6-6 6-6"/>',
  copy: '<rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>',
  download:
    '<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" x2="12" y1="15" y2="3"/>',
  trash:
    '<path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/><line x1="10" x2="10" y1="11" y2="17"/><line x1="14" x2="14" y1="11" y2="17"/>',
  stop: '<rect width="18" height="18" x="3" y="3" rx="2"/>',
  file: '<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="M10 9H8"/><path d="M16 13H8"/><path d="M16 17H8"/>',
  x: '<path d="M18 6 6 18"/><path d="m6 6 12 12"/>',
  refresh:
    '<path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/>',
} as const;

export type IconName = keyof typeof ICONS;

export function icon(name: IconName, size = 20): SVGElement {
  const wrap = document.createElement("template");
  wrap.innerHTML = `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">${ICONS[name]}</svg>`;
  return wrap.content.firstElementChild as SVGElement;
}

/** The recorder's mark, as the consent window draws it. */
export function brandMark(size = 28): SVGElement {
  const wrap = document.createElement("template");
  wrap.innerHTML = `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="20 44 216 168" aria-hidden="true"><path fill="currentColor" d="M20 128A145.5 145.5 0 0 1 236 128A145.5 145.5 0 0 1 20 128ZM118 52V204H138V52ZM102 44V56H154V44ZM102 200V212H154V200Z"/><path fill="var(--ember)" d="M118 80.344A145.5 145.5 0 0 1 138 80.344L138 175.656A145.5 145.5 0 0 1 118 175.656Z"/></svg>`;
  return wrap.content.firstElementChild as SVGElement;
}

/** A status line with the house glyph: a disc is on, a ring is off. */
export function glyph(
  kind: "disc" | "ring",
  text: string,
  extra = "",
): HTMLElement {
  return h("span", { class: `glyph ${kind} ${extra}`.trim() }, text);
}

/** `role="progressbar"` with a fill whose width is the percent. */
export function bar(percent: number, label: string): HTMLElement {
  const pct = Math.max(0, Math.min(100, Math.round(percent)));
  const fill = h("span", { class: "bar-fill" });
  fill.style.width = `${pct}%`;
  return h(
    "span",
    {
      class: "bar",
      role: "progressbar",
      "aria-label": label,
      "aria-valuemin": 0,
      "aria-valuemax": 100,
      "aria-valuenow": pct,
    },
    fill,
  );
}

/** Moves focus to `el` after the view changes, so a keyboard user lands on the new heading. */
export function focusHeading(root: Element): void {
  const heading = root.querySelector<HTMLElement>("h1");
  if (!heading) return;
  heading.tabIndex = -1;
  heading.focus({ preventScroll: true });
}

/**
 * Replaces `old` with `next` and keeps keyboard focus on the same control (matched by
 * `data-act`) if it was inside `old`.
 */
export function swap(old: HTMLElement, next: HTMLElement): void {
  const active = document.activeElement;
  const act =
    active instanceof HTMLElement && old.contains(active)
      ? active.dataset.act
      : undefined;
  old.replaceWith(next);
  if (act)
    next
      .querySelector<HTMLElement>(`[data-act="${act}"]`)
      ?.focus({ preventScroll: true });
}
