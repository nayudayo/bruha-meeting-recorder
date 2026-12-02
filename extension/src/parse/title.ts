import { meetSessionFromUrl } from "./callState";

const TITLE_ATTRIBUTE = "data-meeting-title";
const TAB_TITLE_PREFIX = /^\s*(google\s+)?meet\s*[-–—]\s*/i;
const TAB_TITLE_SUFFIX = /\s*[-–—]\s*(google\s+)?meet\s*$/i;
const GENERIC_TITLE = /^(google\s+)?meet$/i;
const MEET_CODE = /^[a-z]{3}-[a-z]{4}-[a-z]{3}$/;

function clean(text: string | null | undefined): string | null {
  const value = text?.replace(/\s+/g, " ").trim();
  return value ? value : null;
}

function meaningful(title: string | null): string | null {
  if (!title || GENERIC_TITLE.test(title) || MEET_CODE.test(title)) return null;
  return title;
}

/** The meeting's name, else its code (`abc-defg-hij`), else null. */
export function parseTitle(doc: Document, url: string): string | null {
  const named = meaningful(
    clean(
      doc.querySelector(`[${TITLE_ATTRIBUTE}]`)?.getAttribute(TITLE_ATTRIBUTE),
    ),
  );
  if (named) return named;

  const tabTitle = clean(
    doc.title?.replace(TAB_TITLE_PREFIX, "").replace(TAB_TITLE_SUFFIX, ""),
  );
  const fromTab = meaningful(tabTitle);
  if (fromTab) return fromTab;

  return meetSessionFromUrl(url);
}
