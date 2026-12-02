import { type CallState, meetSessionFromUrl } from "./parse/callState";

declare const chrome: unknown;

export const HOST_NAME = "com.bruha.recorder";
export const PROTOCOL_VERSION = 1;
/** The app ends a session 30 s after its connection closes, so announce well inside that. */
export const HEARTBEAT_MS = 10_000;
export const RECONNECT_FIRST_MS = 1000;
export const RECONNECT_MAX_MS = 30_000;
export const MAX_QUEUED = 200;
export const OFF_BADGE_TEXT = "OFF";
export const OFF_BADGE_TITLE =
  "Bruha Recorder isn't running — this call is not being recorded";
export const DEFAULT_TITLE = "Bruha Recorder";
const BADGE_COLOR = "#141414";
const MAX_TEXT_LENGTH = 500;
const MEET_CODE = /^[a-z]{3}-[a-z]{4}-[a-z]{3}$/;

export type ForwardedKind =
  | "speaker_changed"
  | "caption_block"
  | "detector_health";
type OutboundKind = "call_started" | "call_ended" | "title" | ForwardedKind;

/** What a content script sends here. Caption text never appears (D13 A). */
export type ContentMessage =
  | {
      type: "call_state";
      session: string;
      state: CallState;
      title: string | null;
    }
  | {
      type: "event";
      message: {
        kind: ForwardedKind;
        meet_session: string;
        name?: string;
        duration_ms?: number;
        at: number;
      };
    };

interface OutboundMessage {
  v: typeof PROTOCOL_VERSION;
  kind: OutboundKind;
  meet_session: string;
  title?: string;
  name?: string;
  duration_ms?: number;
  at: number;
}

export interface NativePort {
  postMessage(message: unknown): void;
  disconnect(): void;
  onMessage: { addListener(cb: (message: unknown) => void): void };
  onDisconnect: { addListener(cb: () => void): void };
}

/** The slice of the `chrome` API this file uses, so tests can fake it. */
export interface ChromeApi {
  runtime: {
    connectNative(hostName: string): NativePort;
    lastError?: { message?: string };
    onMessage: {
      addListener(
        cb: (message: unknown, sender: { tab?: { id?: number } }) => void,
      ): void;
    };
  };
  tabs: {
    onRemoved: { addListener(cb: (tabId: number) => void): void };
    onUpdated: {
      addListener(cb: (tabId: number, change: { url?: string }) => void): void;
    };
  };
  action: {
    setBadgeText(details: { text: string }): unknown;
    setBadgeBackgroundColor(details: { color: string }): unknown;
    setTitle(details: { title: string }): unknown;
  };
}

interface TabRecord {
  session: string | null;
  state: CallState;
  title: string | null;
  titleSent: string | null;
}

const FORWARDED_KINDS: readonly string[] = [
  "speaker_changed",
  "caption_block",
  "detector_health",
];
const CALL_STATES: readonly string[] = ["in_call", "not_in_call", "unknown"];

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function limited(value: unknown): string | undefined {
  return typeof value === "string" && value !== ""
    ? value.slice(0, MAX_TEXT_LENGTH)
    : undefined;
}

/** Content scripts run next to a web page, so their messages are checked, not trusted. */
export function readContentMessage(raw: unknown): ContentMessage | null {
  if (!isRecord(raw)) return null;
  if (raw.type === "call_state") {
    const { session, state, title } = raw;
    if (typeof session !== "string" || !MEET_CODE.test(session)) return null;
    if (typeof state !== "string" || !CALL_STATES.includes(state)) return null;
    return {
      type: "call_state",
      session,
      state: state as CallState,
      title: limited(title) ?? null,
    };
  }
  if (raw.type === "event" && isRecord(raw.message)) {
    const { kind, meet_session, name, duration_ms, at } = raw.message;
    if (typeof kind !== "string" || !FORWARDED_KINDS.includes(kind))
      return null;
    if (typeof meet_session !== "string" || !MEET_CODE.test(meet_session))
      return null;
    if (typeof at !== "number" || !Number.isFinite(at)) return null;
    const message: Extract<ContentMessage, { type: "event" }>["message"] = {
      kind: kind as ForwardedKind,
      meet_session,
      at,
    };
    const speaker = limited(name);
    if (speaker) message.name = speaker;
    if (
      typeof duration_ms === "number" &&
      Number.isInteger(duration_ms) &&
      duration_ms >= 0 &&
      duration_ms <= 0xffff_ffff
    ) {
      message.duration_ms = duration_ms;
    }
    return { type: "event", message };
  }
  return null;
}

export interface Background {
  start(): void;
}

export function createBackground(api: ChromeApi): Background {
  const tabs = new Map<number, TabRecord>();
  let port: NativePort | null = null;
  let queue: OutboundMessage[] = [];
  let appDown = false;
  let badgeShown = false;
  let backoff = RECONNECT_FIRST_MS;
  let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  let heartbeatTimer: ReturnType<typeof setInterval> | null = null;

  const build = (
    kind: OutboundKind,
    meetSession: string,
    extra: Partial<
      Pick<OutboundMessage, "title" | "name" | "duration_ms" | "at">
    > = {},
  ): OutboundMessage => ({
    v: PROTOCOL_VERSION,
    kind,
    meet_session: meetSession,
    ...extra,
    at: extra.at ?? Date.now(),
  });

  const inCallTabs = (): TabRecord[] =>
    [...tabs.values()].filter(
      (tab) => tab.state === "in_call" && tab.session !== null,
    );

  function updateBadge(): void {
    if (inCallTabs().length === 0) appDown = false; // no open call, so an old "down" no longer applies
    const show = appDown;
    if (show === badgeShown) return;
    badgeShown = show;
    api.action.setBadgeText({ text: show ? OFF_BADGE_TEXT : "" });
    if (show) api.action.setBadgeBackgroundColor({ color: BADGE_COLOR });
    api.action.setTitle({ title: show ? OFF_BADGE_TITLE : DEFAULT_TITLE });
  }

  /** `call_started` every time (it doubles as the heartbeat), `title` only when it changed. */
  function announce(tab: TabRecord): void {
    if (tab.session === null) return;
    send(build("call_started", tab.session));
    if (tab.title && tab.title !== tab.titleSent) {
      tab.titleSent = tab.title;
      send(build("title", tab.session, { title: tab.title }));
    }
  }

  function syncHeartbeat(): void {
    const needed = inCallTabs().length > 0;
    if (needed && heartbeatTimer === null) {
      heartbeatTimer = setInterval(() => {
        for (const tab of inCallTabs()) announce(tab);
      }, HEARTBEAT_MS);
    } else if (!needed && heartbeatTimer !== null) {
      clearInterval(heartbeatTimer);
      heartbeatTimer = null;
    }
  }

  function scheduleReconnect(): void {
    if (reconnectTimer !== null) return;
    if (inCallTabs().length === 0 && queue.length === 0) return;
    const delay = backoff;
    backoff = Math.min(backoff * 2, RECONNECT_MAX_MS);
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null;
      connect();
    }, delay);
  }

  function handleReply(reply: unknown): void {
    if (!isRecord(reply)) return;
    if (reply.ok === true) {
      appDown = false;
      backoff = RECONNECT_FIRST_MS;
    } else if (reply.error === "app_not_running") {
      appDown = true;
    } else {
      console.warn("Bruha Recorder host rejected a message:", reply.error);
    }
    updateBadge();
  }

  function connect(): void {
    if (port !== null) return;
    let next: NativePort;
    try {
      next = api.runtime.connectNative(HOST_NAME);
    } catch (error) {
      console.warn("Bruha Recorder could not start its native host:", error);
      if (inCallTabs().length > 0) appDown = true;
      updateBadge();
      scheduleReconnect();
      return;
    }
    port = next;
    next.onMessage.addListener(handleReply);
    next.onDisconnect.addListener(() => {
      // Reading lastError tells Chrome it was handled and says why the host went away
      // (not registered, wrong extension ID, crashed).
      const reason = api.runtime.lastError?.message;
      if (reason)
        console.warn("Bruha Recorder native host disconnected:", reason);
      if (port === next) port = null;
      // Only a call in progress makes "app not running" worth showing. Between calls the
      // flag stays false so the next call does not flash OFF before the first reply.
      if (inCallTabs().length > 0) appDown = true;
      updateBadge();
      scheduleReconnect();
    });
    // A new port is a new session for the app. Catch up on what queued (call_started and title
    // entries are dropped: the re-announce below carries the current ones), then say again which
    // calls are open and what they are called.
    const pending = queue.filter(
      (m) => m.kind !== "call_started" && m.kind !== "title",
    );
    queue = [];
    for (const message of pending) next.postMessage(message);
    for (const tab of inCallTabs()) {
      tab.titleSent = null;
      announce(tab);
    }
  }

  function send(message: OutboundMessage): void {
    if (port !== null) {
      port.postMessage(message);
      return;
    }
    queue.push(message);
    if (queue.length > MAX_QUEUED)
      queue = queue.slice(queue.length - MAX_QUEUED);
    if (reconnectTimer === null) connect();
  }

  function endCall(session: string): void {
    send(build("call_ended", session));
  }

  function onCallState(
    tabId: number,
    message: Extract<ContentMessage, { type: "call_state" }>,
  ): void {
    let tab = tabs.get(tabId);
    if (tab && tab.session !== message.session) {
      if (tab.state === "in_call" && tab.session !== null) endCall(tab.session);
      tab = undefined;
    }
    const wasInCall = tab?.state === "in_call";
    if (!tab) {
      tab = {
        session: message.session,
        state: "unknown",
        title: null,
        titleSent: null,
      };
      tabs.set(tabId, tab);
    }
    if (message.state !== "unknown") tab.state = message.state;
    if (message.title) tab.title = message.title;

    if (tab.state === "in_call") {
      announce(tab);
    } else if (wasInCall) {
      endCall(message.session);
      tab.titleSent = null; // leaving and rejoining the same meeting is a new session for the app
    }
    syncHeartbeat();
    updateBadge();
  }

  function onEvent(
    tabId: number,
    message: Extract<ContentMessage, { type: "event" }>["message"],
  ): void {
    const tab = tabs.get(tabId);
    const forwardable =
      message.kind === "detector_health" ||
      (tab?.state === "in_call" && tab.session === message.meet_session);
    if (!forwardable) return;
    const extra: Partial<Pick<OutboundMessage, "name" | "duration_ms" | "at">> =
      { at: message.at };
    if (message.name !== undefined) extra.name = message.name;
    if (message.duration_ms !== undefined)
      extra.duration_ms = message.duration_ms;
    send(build(message.kind, message.meet_session, extra));
  }

  function leave(tabId: number): void {
    const tab = tabs.get(tabId);
    tabs.delete(tabId);
    if (tab?.state === "in_call" && tab.session !== null) endCall(tab.session);
    syncHeartbeat();
    updateBadge();
  }

  return {
    start() {
      // The toolbar badge outlives the service worker. After a restart `badgeShown` is false
      // again, so clear whatever the last worker left behind instead of trusting it.
      api.action.setBadgeText({ text: "" });
      api.action.setTitle({ title: DEFAULT_TITLE });
      api.runtime.onMessage.addListener((raw, sender) => {
        const tabId = sender.tab?.id;
        if (tabId === undefined) return;
        const message = readContentMessage(raw);
        if (!message) return;
        if (message.type === "call_state") onCallState(tabId, message);
        else onEvent(tabId, message.message);
      });
      api.tabs.onRemoved.addListener(leave);
      api.tabs.onUpdated.addListener((tabId, change) => {
        if (change.url === undefined) return;
        const tab = tabs.get(tabId);
        if (tab && tab.session !== meetSessionFromUrl(change.url)) leave(tabId);
      });
    },
  };
}

// Vitest runs in mode "test" with no extension runtime; the real build always starts.
if (import.meta.env.MODE !== "test") {
  createBackground(chrome as unknown as ChromeApi).start();
}
