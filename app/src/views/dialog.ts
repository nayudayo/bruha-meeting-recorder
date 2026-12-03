import { type Child, h } from "../dom";

export interface ConfirmOptions {
  title: string;
  body: Child[];
  confirm: string;
  /** Which button has focus when the dialog opens. Delete starts on Cancel. */
  focus: "confirm" | "cancel";
}

/**
 * A native `<dialog>`: it traps focus, closes on Escape and makes the page behind it inert.
 * Resolves true when the user confirms. Focus goes back to `opener` afterwards.
 */
export function confirmDialog(
  opener: HTMLElement | null,
  options: ConfirmOptions,
): Promise<boolean> {
  return new Promise((resolve) => {
    const cancel = h(
      "button",
      { class: "btn ghost", type: "button", value: "cancel", id: "dlg-cancel" },
      "Cancel",
    );
    const ok = h(
      "button",
      { class: "btn", type: "submit", value: "ok", id: "dlg-ok" },
      options.confirm,
    );
    const dialog = h(
      "dialog",
      { class: "dlg", "aria-labelledby": "dlg-title" },
      h(
        "form",
        { method: "dialog", class: "dlg-body" },
        h("h2", { id: "dlg-title" }, options.title),
        h("div", { class: "dlg-text" }, ...options.body),
        h("div", { class: "dlg-actions" }, cancel, ok),
      ),
    );
    cancel.addEventListener("click", () => dialog.close("cancel"));
    dialog.addEventListener("close", () => {
      const confirmed = dialog.returnValue === "ok";
      dialog.remove();
      opener?.focus({ preventScroll: true });
      resolve(confirmed);
    });
    document.body.append(dialog);
    dialog.showModal();
    (options.focus === "confirm" ? ok : cancel).focus();
  });
}
