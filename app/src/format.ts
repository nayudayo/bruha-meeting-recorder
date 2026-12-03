// Pure text helpers for the main window. No DOM, so `format.test.ts` runs them under node.

/** `12:04`, or `1:02:05` past an hour: the same clock the tray menu shows. */
export function formatClock(ms: number): string {
  const secs = Math.floor(Math.max(0, ms) / 1000);
  const h = Math.floor(secs / 3600);
  const m = Math.floor(secs / 60) % 60;
  const s = secs % 60;
  const two = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${two(m)}:${two(s)}` : `${two(m)}:${two(s)}`;
}

/** `[hh:mm:ss]` time of a segment, as the `.txt` transcript writes it. */
export function stamp(ms: number): string {
  const secs = Math.floor(Math.max(0, ms) / 1000);
  const two = (n: number) => String(n).padStart(2, "0");
  return `${two(Math.floor(secs / 3600))}:${two(Math.floor(secs / 60) % 60)}:${two(secs % 60)}`;
}

/** `42 min`, `1 h 12 min`, `1 h`, or `under 1 min`. */
export function formatDuration(ms: number): string {
  const minutes = Math.round(Math.max(0, ms) / 60_000);
  if (minutes < 1) return "under 1 min";
  if (minutes < 60) return `${minutes} min`;
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  return m === 0 ? `${h} h` : `${h} h ${m} min`;
}

const DAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
];

/**
 * `Tue 1 Dec, 14:30` from `2026-12-01T14:30:05+08:00`. The date and time are read from the text
 * as written, so a recording shows the clock of the place it was made, wherever the window runs.
 */
export function formatStarted(iso: string): string {
  const match = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(iso);
  if (!match) return iso;
  const [, y, mo, d, hh, mm] = match;
  const day = new Date(Date.UTC(Number(y), Number(mo) - 1, Number(d)));
  return `${DAYS[day.getUTCDay()]} ${Number(d)} ${MONTHS[Number(mo) - 1]}, ${hh}:${mm}`;
}

/** Decimal units, as a download page says them: `885 KB`, `874 MB`, `3.1 GB`. */
export function formatBytes(bytes: number): string {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
  if (bytes >= 1e6) return `${Math.round(bytes / 1e6)} MB`;
  if (bytes >= 1e3) return `${Math.round(bytes / 1e3)} KB`;
  return `${bytes} B`;
}

export function percentOf(done: number, total: number): number {
  if (total <= 0) return 0;
  return Math.max(0, Math.min(100, Math.floor((done / total) * 100)));
}

/** Matches every word of `query` against the title and the date text, ignoring case. */
export function matchesQuery(
  entry: { title: string; started_at: string },
  query: string,
): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) return true;
  const hay = `${entry.title} ${formatStarted(entry.started_at)}`.toLowerCase();
  return words.every((w) => hay.includes(w));
}

export interface TextSegment {
  start_ms: number;
  text: string;
  speaker: string | null;
}

/** The transcript as plain text: `[hh:mm:ss] Speaker: text`, one line per segment. */
export function transcriptText(segments: TextSegment[]): string {
  return segments
    .map((s) => {
      const text = s.text.split(/\s+/).filter(Boolean).join(" ");
      if (!text) return "";
      const speaker = s.speaker?.trim();
      return speaker
        ? `[${stamp(s.start_ms)}] ${speaker}: ${text}\n`
        : `[${stamp(s.start_ms)}] ${text}\n`;
    })
    .join("");
}

/** How long an hour of audio takes at a measured real-time factor, in words: `about 19 min`. */
export function hourTakes(rtf: number): string {
  const minutes = Math.max(1, Math.round(rtf * 60));
  return minutes >= 60
    ? `about ${formatDuration(minutes * 60_000)}`
    : `about ${minutes} min`;
}
