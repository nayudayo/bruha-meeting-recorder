// Small shared stores. The app's events keep arriving while a view is not on screen (a download
// continues, a live transcript fills), so the state lives here and the views only draw it.

export interface Store<T> {
  get(): T;
  set(next: T): void;
  update(change: (current: T) => T): void;
  /** Calls `fn` on every change. Returns the call that stops it. */
  subscribe(fn: (value: T) => void): () => void;
}

export function createStore<T>(initial: T): Store<T> {
  let value = initial;
  const listeners = new Set<(value: T) => void>();
  const store: Store<T> = {
    get: () => value,
    set(next) {
      value = next;
      for (const fn of [...listeners]) fn(value);
    },
    update(change) {
      store.set(change(value));
    },
    subscribe(fn) {
      listeners.add(fn);
      return () => {
        listeners.delete(fn);
      };
    },
  };
  return store;
}
