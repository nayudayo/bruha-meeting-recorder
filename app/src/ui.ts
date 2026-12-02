// Small DOM helpers both windows share.

export function byId<T extends HTMLElement = HTMLElement>(id: string): T {
  const el = document.getElementById(id);
  if (!el) throw new Error(`#${id} is missing from the page`);
  return el as T;
}

export interface Segmented {
  /** True when "On" is pressed. */
  value(): boolean;
  set(on: boolean): void;
}

/** An Off | On pair of buttons. The pressed one is marked with `aria-pressed`. */
export function bindSegmented(group: HTMLElement, initial: boolean): Segmented {
  const buttons = Array.from(
    group.querySelectorAll<HTMLButtonElement>("button[data-value]"),
  );
  let on = initial;
  const paint = () => {
    for (const button of buttons) {
      button.setAttribute(
        "aria-pressed",
        String((button.dataset.value === "on") === on),
      );
    }
  };
  for (const button of buttons) {
    button.addEventListener("click", () => {
      on = button.dataset.value === "on";
      paint();
    });
  }
  paint();
  return {
    value: () => on,
    set(next) {
      on = next;
      paint();
    },
  };
}

/** The label stays; a ring shows that work is under way and a second press does nothing. */
export function setBusy(button: HTMLElement, busy: boolean): void {
  if (busy) button.setAttribute("aria-busy", "true");
  else button.removeAttribute("aria-busy");
}

/** Shows `text` in a live region, or hides the region when `text` is null. */
export function showMessage(el: HTMLElement, text: string | null): void {
  el.textContent = text ?? "";
  el.hidden = text === null;
}

/** A region that scrolls is reachable by keyboard; one that fits is not a tab stop. */
export function focusableWhenScrolling(
  region: HTMLElement,
  label: string,
): void {
  if (region.scrollHeight > region.clientHeight) {
    region.tabIndex = 0;
    region.setAttribute("role", "region");
    region.setAttribute("aria-label", label);
  }
}

export function markInvalid(input: HTMLInputElement, invalid: boolean): void {
  if (invalid) input.setAttribute("aria-invalid", "true");
  else input.removeAttribute("aria-invalid");
}
