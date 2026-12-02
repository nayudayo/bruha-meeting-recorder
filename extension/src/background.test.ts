import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  type ChromeApi,
  type ContentMessage,
  createBackground,
  HEARTBEAT_MS,
  HOST_NAME,
  MAX_QUEUED,
  OFF_BADGE_TITLE,
} from "./background";

class FakePort {
  posted: Record<string, unknown>[] = [];
  #onMessage: Array<(m: unknown) => void> = [];
  #onDisconnect: Array<() => void> = [];
  onMessage = {
    addListener: (cb: (m: unknown) => void) => void this.#onMessage.push(cb),
  };
  onDisconnect = {
    addListener: (cb: () => void) => void this.#onDisconnect.push(cb),
  };
  postMessage = (m: unknown) =>
    void this.posted.push(m as Record<string, unknown>);
  disconnect = () => {};
  reply(m: unknown) {
    for (const cb of this.#onMessage) cb(m);
  }
  drop() {
    for (const cb of this.#onDisconnect) cb();
  }
  kinds() {
    return this.posted.map((m) => `${m.kind}:${m.meet_session}`);
  }
}

interface Harness {
  api: ChromeApi;
  ports: FakePort[];
  badge: { text: string; title: string };
  fromContent: (tabId: number, msg: ContentMessage) => void;
  removeTab: (tabId: number) => void;
  navigate: (tabId: number, url: string) => void;
}

/** `staleBadge` is what a previous service worker left on the toolbar icon. */
function harness(staleBadge = ""): Harness {
  const ports: FakePort[] = [];
  const badge = { text: staleBadge, title: "" };
  let onContent: (msg: unknown, sender: { tab?: { id?: number } }) => void =
    () => {};
  let onRemoved: (tabId: number) => void = () => {};
  let onUpdated: (tabId: number, change: { url?: string }) => void = () => {};
  const api: ChromeApi = {
    runtime: {
      connectNative: (name) => {
        expect(name).toBe(HOST_NAME);
        const port = new FakePort();
        ports.push(port);
        return port;
      },
      onMessage: {
        addListener: (cb) => {
          onContent = cb;
        },
      },
    },
    tabs: {
      onRemoved: {
        addListener: (cb) => {
          onRemoved = cb;
        },
      },
      onUpdated: {
        addListener: (cb) => {
          onUpdated = cb;
        },
      },
    },
    action: {
      setBadgeText: ({ text }) => {
        badge.text = text;
      },
      setBadgeBackgroundColor: () => {},
      setTitle: ({ title }) => {
        badge.title = title;
      },
    },
  };
  createBackground(api).start();
  return {
    api,
    ports,
    badge,
    fromContent: (tabId, msg) => onContent(msg, { tab: { id: tabId } }),
    removeTab: (tabId) => onRemoved(tabId),
    navigate: (tabId, url) => onUpdated(tabId, { url }),
  };
}

const state = (
  session: string,
  st: "in_call" | "not_in_call" | "unknown",
  title: string | null = null,
): ContentMessage => ({
  type: "call_state",
  session,
  state: st,
  title,
});

describe("background", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(1_764_600_000_000);
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("announces a call that is in progress, then its title", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call", "Weekly sync"));
    const [port] = h.ports;
    expect(port?.kinds()).toEqual([
      "call_started:aaa-bbbb-ccc",
      "title:aaa-bbbb-ccc",
    ]);
    expect(port?.posted[0]).toEqual({
      v: 1,
      kind: "call_started",
      meet_session: "aaa-bbbb-ccc",
      at: 1_764_600_000_000,
    });
    expect(port?.posted[1]).toMatchObject({
      kind: "title",
      title: "Weekly sync",
    });
  });

  it("opens no connection for a lobby or an unknown page", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "not_in_call"));
    h.fromContent(2, state("ddd-eeee-fff", "unknown"));
    expect(h.ports).toHaveLength(0);
  });

  it("re-sends call_started while the call is open, so a restart cannot lose it", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    vi.advanceTimersByTime(HEARTBEAT_MS * 2);
    expect(
      h.ports[0]?.kinds().filter((k) => k.startsWith("call_started")),
    ).toHaveLength(3);
  });

  it("reconnect re-announces both in-call sessions", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.fromContent(2, state("ddd-eeee-fff", "in_call"));
    h.ports[0]?.drop();
    vi.advanceTimersByTime(1000);
    expect(h.ports).toHaveLength(2);
    expect(h.ports[1]?.kinds().sort()).toEqual([
      "call_started:aaa-bbbb-ccc",
      "call_started:ddd-eeee-fff",
    ]);
  });

  it("re-announces only the in-call tab, never a lobby tab", () => {
    const h = harness();
    h.fromContent(1, state("lob-bbbb-ccc", "not_in_call"));
    h.fromContent(2, state("aaa-bbbb-ccc", "in_call"));
    h.ports[0]?.drop();
    vi.advanceTimersByTime(1000);
    expect(h.ports[1]?.kinds()).toEqual(["call_started:aaa-bbbb-ccc"]);
  });

  it("backs off 1 s, 2 s, 4 s, up to 30 s between reconnects", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    const delays = [1000, 2000, 4000, 8000, 16000, 30000, 30000];
    delays.forEach((delay, i) => {
      h.ports[i]?.drop();
      vi.advanceTimersByTime(delay - 1);
      expect(h.ports).toHaveLength(i + 1);
      vi.advanceTimersByTime(1);
      expect(h.ports).toHaveLength(i + 2);
    });
  });

  it("answers app_not_running with an OFF badge, and clears it when the app answers", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.ports[0]?.reply({ ok: false, error: "app_not_running" });
    expect(h.badge).toEqual({ text: "OFF", title: OFF_BADGE_TITLE });
    h.ports[0]?.reply({ ok: true });
    expect(h.badge.text).toBe("");
  });

  it("shows OFF when the port closes during a call", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.ports[0]?.drop();
    expect(h.badge.text).toBe("OFF");
  });

  it("clears the badge when the call ends", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.ports[0]?.reply({ ok: false, error: "app_not_running" });
    h.fromContent(1, state("aaa-bbbb-ccc", "not_in_call"));
    expect(h.badge.text).toBe("");
    expect(h.ports[0]?.kinds().at(-1)).toBe("call_ended:aaa-bbbb-ccc");
  });

  it("keeps the badge off while no meeting is open, even if the app is down", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.ports[0]?.reply({ ok: false, error: "app_not_running" });
    h.removeTab(1);
    expect(h.badge.text).toBe("");
  });

  it("ends the call when its tab closes or leaves the meeting URL", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.fromContent(2, state("ddd-eeee-fff", "in_call"));
    h.removeTab(1);
    h.navigate(2, "https://meet.google.com/landing");
    const ended = h.ports[0]?.kinds().filter((k) => k.startsWith("call_ended"));
    expect(ended).toEqual([
      "call_ended:aaa-bbbb-ccc",
      "call_ended:ddd-eeee-fff",
    ]);
  });

  it("ignores a URL change inside the same meeting", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.navigate(1, "https://meet.google.com/aaa-bbbb-ccc?authuser=1");
    expect(h.ports[0]?.kinds().some((k) => k.startsWith("call_ended"))).toBe(
      false,
    );
  });

  it("forwards speaker events for an in-call tab and strips any caption text", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.fromContent(1, {
      type: "event",
      message: {
        kind: "caption_block",
        meet_session: "aaa-bbbb-ccc",
        name: "Ana",
        duration_ms: 2000,
        at: 5,
        ...({ text: "secret words" } as object),
      },
    });
    const sent = h.ports[0]?.posted.at(-1);
    expect(sent).toEqual({
      v: 1,
      kind: "caption_block",
      meet_session: "aaa-bbbb-ccc",
      name: "Ana",
      duration_ms: 2000,
      at: 5,
    });
  });

  it("drops speaker events from a tab that is not in a call", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "not_in_call"));
    h.fromContent(1, {
      type: "event",
      message: {
        kind: "speaker_changed",
        meet_session: "aaa-bbbb-ccc",
        name: "Ana",
        at: 5,
      },
    });
    expect(h.ports).toHaveLength(0);
  });

  it("sends detector_health even when the page state is unknown", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "unknown"));
    h.fromContent(1, {
      type: "event",
      message: { kind: "detector_health", meet_session: "aaa-bbbb-ccc", at: 9 },
    });
    expect(h.ports[0]?.kinds()).toEqual(["detector_health:aaa-bbbb-ccc"]);
  });

  it("queues at most 200 messages while disconnected and sends the newest after reconnect", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.ports[0]?.drop();
    for (let i = 0; i < MAX_QUEUED + 50; i++) {
      h.fromContent(1, {
        type: "event",
        message: {
          kind: "speaker_changed",
          meet_session: "aaa-bbbb-ccc",
          name: `Speaker ${i}`,
          at: i,
        },
      });
    }
    vi.advanceTimersByTime(1000);
    const resent =
      h.ports[1]?.posted.filter((m) => m.kind === "speaker_changed") ?? [];
    expect(resent).toHaveLength(MAX_QUEUED);
    expect(resent.at(-1)).toMatchObject({ name: `Speaker ${MAX_QUEUED + 49}` });
  });

  it("ignores malformed messages from a content script", () => {
    const h = harness();
    h.fromContent(1, {
      type: "call_state",
      session: "not a code",
      state: "in_call",
      title: null,
    } as ContentMessage);
    h.fromContent(1, { type: "nonsense" } as unknown as ContentMessage);
    expect(h.ports).toHaveLength(0);
  });

  it("does not flash OFF for a new call after the port closed between calls", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.fromContent(1, state("aaa-bbbb-ccc", "not_in_call"));
    h.ports[0]?.drop();
    h.fromContent(2, state("ddd-eeee-fff", "in_call"));
    expect(h.ports).toHaveLength(2);
    expect(h.badge.text).toBe("");
    h.ports[1]?.reply({ ok: false, error: "app_not_running" });
    expect(h.badge.text).toBe("OFF");
  });

  it("does not carry an old OFF into the next call", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.ports[0]?.drop();
    expect(h.badge.text).toBe("OFF");
    h.fromContent(1, state("aaa-bbbb-ccc", "not_in_call"));
    h.fromContent(2, state("ddd-eeee-fff", "in_call"));
    expect(h.badge.text).toBe("");
  });

  it("logs why the host disconnected, so a misregistered host can be diagnosed", () => {
    const h = harness();
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.api.runtime.lastError = {
      message: "Specified native messaging host not found.",
    };
    h.ports[0]?.drop();
    expect(warn).toHaveBeenCalledWith(
      "Bruha Recorder native host disconnected:",
      "Specified native messaging host not found.",
    );
    warn.mockRestore();
  });

  it("sends the title again when the same meeting is left and rejoined", () => {
    const h = harness();
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call", "Weekly sync"));
    h.fromContent(1, state("aaa-bbbb-ccc", "not_in_call", "Weekly sync"));
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call", "Weekly sync"));
    const titles = h.ports[0]?.kinds().filter((k) => k.startsWith("title"));
    expect(titles).toEqual(["title:aaa-bbbb-ccc", "title:aaa-bbbb-ccc"]);
  });

  it("clears a badge a previous service worker left behind", () => {
    const h = harness("OFF");
    expect(h.badge.text).toBe("");
    h.fromContent(1, state("aaa-bbbb-ccc", "in_call"));
    h.ports[0]?.reply({ ok: true });
    expect(h.badge.text).toBe("");
  });
});
