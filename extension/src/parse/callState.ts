export type CallState = "in_call" | "not_in_call" | "unknown";

// Ideas from vivek-nexus/transcriptonic (MIT): Meet draws the call-end button as a Material
// Symbols icon whose text is "call_end". No code was copied. The icon names are unverified against
// a live Meet (plan A12); fixtures replace these guesses once real captures exist.
const ICON_SELECTOR =
  ".google-symbols, .material-icons, .material-symbols-outlined, i";
const CALL_END_ICON = "call_end";
const IN_CALL_ONLY_ICONS = [
  "closed_caption",
  "closed_caption_off",
  "chat",
  "people",
];
const JOIN_BUTTON = /^(join now|ask to join|join here|switch here|rejoin)$/i;
const LEFT_CALL_TEXT =
  /(you left the meeting|you've left the meeting|return to home screen)/i;
const MEET_HOST = "meet.google.com";
const MEET_CODE_PATH = /^\/([a-z]{3}-[a-z]{4}-[a-z]{3})\/?$/;

/** `abc-defg-hij` from a Meet call URL, or null for the home page, lookup links and other hosts. */
export function meetSessionFromUrl(url: string): string | null {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return null;
  }
  if (parsed.protocol !== "https:" || parsed.hostname !== MEET_HOST)
    return null;
  return MEET_CODE_PATH.exec(parsed.pathname)?.[1] ?? null;
}

function iconNames(doc: Document): Set<string> {
  const names = new Set<string>();
  for (const el of doc.querySelectorAll(ICON_SELECTOR)) {
    const text = el.textContent?.trim();
    if (text) names.add(text);
  }
  return names;
}

function hasJoinButton(doc: Document): boolean {
  for (const button of doc.querySelectorAll("button, [role='button']")) {
    const label = button.textContent?.replace(/\s+/g, " ").trim() ?? "";
    if (JOIN_BUTTON.test(label)) return true;
  }
  return false;
}

/**
 * Reads the page, never writes to it (D4 A). The call-end icon next to an in-call-only icon means
 * a live call. The call-end icon alone is the "waiting to be let in" screen: not a call yet, so a
 * recording never starts from a lobby. Missing elements give `unknown`, never an exception.
 */
export function parseCallState(doc: Document): CallState {
  const icons = iconNames(doc);
  if (icons.has(CALL_END_ICON)) {
    return IN_CALL_ONLY_ICONS.some((name) => icons.has(name))
      ? "in_call"
      : "not_in_call";
  }
  if (hasJoinButton(doc)) return "not_in_call";
  if (LEFT_CALL_TEXT.test(doc.body?.textContent ?? "")) return "not_in_call";
  return "unknown";
}
