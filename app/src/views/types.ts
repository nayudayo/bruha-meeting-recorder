export type Route =
  | { view: "library" }
  | { view: "record" }
  | { view: "engines" }
  | { view: "transcript"; folder: string };

export interface Ctx {
  go(route: Route): void;
}

/** A view is an element and the call that stops its listeners and timers. */
export interface Mounted {
  el: HTMLElement;
  destroy(): void;
}
