// The window's side of the app's four commands. Outside Tauri (the Vite dev server, used for
// visual review) a small in-memory stand-in answers, with the same error text the app gives.

import { invoke } from "@tauri-apps/api/core";

export interface Settings {
  server_url: string | null;
  meet_auto_start: boolean;
  upload_enabled: boolean;
  consent_acknowledged: boolean;
}

export interface SettingsView extends Settings {
  has_key: boolean;
  /** Set when the stored key could not be read; only the key row shows it. */
  key_error: string | null;
  extension_connected: boolean;
}

const insideTauri = "__TAURI_INTERNALS__" in window;

// Dev only: in a plain browser the page is drawn at the real window size (420x560) on a grey table.
if (!insideTauri && import.meta.env.DEV)
  document.documentElement.dataset.frame = "preview";

const LOCAL_HOST = /^(localhost|127\.0\.0\.1|[^/]+\.localhost)(:\d+)?$/i;
const KEY_SHAPE = /^bos_rec_[A-Za-z0-9_-]{43}$/;

// The address a fresh install starts with (the app's DEFAULT_SERVER_URL).
const DEFAULT_SERVER_URL = "https://os.bruhaos.com";

// Dev only: ?mock=ready starts with a key and a connected extension. The address is preset.
function mockStart(): SettingsView {
  const ready = new URLSearchParams(location.search).get("mock") === "ready";
  return {
    server_url: DEFAULT_SERVER_URL,
    meet_auto_start: false,
    upload_enabled: true,
    consent_acknowledged: false,
    has_key: ready,
    key_error: null,
    extension_connected: ready,
  };
}

let mock: SettingsView | null = null;

function mockState(): SettingsView {
  mock ??= mockStart();
  return mock;
}

function mockUrlError(raw: string | null): string | null {
  const text = raw?.trim();
  if (!text) return null;
  let url: URL;
  try {
    url = new URL(text);
  } catch {
    return "That is not a web address.";
  }
  if (url.protocol === "https:") return null;
  if (url.protocol === "http:" && LOCAL_HOST.test(url.host)) return null;
  return "The address must start with https://.";
}

function requireTauriOrDev(): void {
  if (!insideTauri && !import.meta.env.DEV) {
    throw new Error("This window only works inside the Bruha Recorder app.");
  }
}

export async function getSettings(): Promise<SettingsView> {
  if (insideTauri) return invoke<SettingsView>("get_settings");
  requireTauriOrDev();
  return { ...mockState() };
}

export async function saveSettings(settings: Settings): Promise<void> {
  if (insideTauri) return invoke("save_settings", { settings });
  requireTauriOrDev();
  const error = mockUrlError(settings.server_url);
  if (error) throw error;
  // An empty box saves the default again, as the app does.
  Object.assign(mockState(), settings, {
    server_url: settings.server_url?.trim() || DEFAULT_SERVER_URL,
    consent_acknowledged: mockState().consent_acknowledged,
  });
}

export async function setKey(key: string): Promise<void> {
  if (insideTauri) return invoke("set_key", { key });
  requireTauriOrDev();
  if (!KEY_SHAPE.test(key.trim())) {
    throw "That is not a recorder key. It starts with bos_rec_ and has 51 characters.";
  }
  mockState().has_key = true;
}

export async function ackConsent(): Promise<void> {
  if (insideTauri) return invoke("ack_consent");
  requireTauriOrDev();
  mockState().consent_acknowledged = true;
}

/** The text of a rejected command (the app sends a string) or of an Error. */
export function messageOf(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  return "Something went wrong. Try again.";
}
