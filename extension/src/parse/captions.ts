export interface CaptionBlock {
  name: string;
  text: string;
}

export type CaptionEmit =
  | { kind: "speaker_changed"; name: string }
  | { kind: "caption_block"; name: string; duration_ms: number };

/** Idea from vivek-nexus/transcriptonic (MIT): Meet keeps captions in this region. Unverified (plan A12). */
export const CAPTIONS_REGION_SELECTOR = 'div[role="region"][tabindex="0"]';
export const CAPTION_IDLE_MS = 4000;
const MAX_DESCENT = 4;

export function findCaptionsRegion(doc: Document): Element | null {
  return doc.querySelector(CAPTIONS_REGION_SELECTOR);
}

function squash(text: string | null): string {
  return (text ?? "").replace(/\s+/g, " ").trim();
}

function readableChildren(el: Element): Element[] {
  return Array.from(el.children).filter(
    (child) => squash(child.textContent) !== "",
  );
}

/** A block is an element whose readable children are plain text holders: a name, then the words. */
function readBlocks(el: Element, depth: number, out: CaptionBlock[]): void {
  const kids = readableChildren(el);
  const looksLikeBlock =
    kids.length >= 2 && kids.every((kid) => readableChildren(kid).length < 2);
  if (looksLikeBlock) {
    const first = kids[0];
    const last = kids[kids.length - 1];
    if (first && last)
      out.push({
        name: squash(first.textContent),
        text: squash(last.textContent),
      });
    return;
  }
  if (depth >= MAX_DESCENT) return;
  for (const kid of kids) readBlocks(kid, depth + 1, out);
}

/** The caption blocks in the region, oldest first. Never throws; an empty or odd region gives `[]`. */
export function parseCaptions(region: Element): CaptionBlock[] {
  const blocks: CaptionBlock[] = [];
  readBlocks(region, 0, blocks);
  return blocks;
}

interface OpenBlock {
  name: string;
  text: string;
  startedAt: number;
  changedAt: number;
}

/**
 * Turns caption snapshots into events: one `speaker_changed` when the newest speaker differs from
 * the last one announced, one `caption_block` when a block finishes (speaker change, block leaves
 * the region, or 4 s with no change). Caption text is used to spot changes and is never emitted
 * (D13 A: names only).
 */
export class CaptionTracker {
  #open: OpenBlock | null = null;
  #settled: CaptionBlock | null = null;
  #lastSpeaker: string | null = null;
  readonly #idleMs: number;

  constructor(idleMs: number = CAPTION_IDLE_MS) {
    this.#idleMs = idleMs;
  }

  update(blocks: CaptionBlock[], now: number): CaptionEmit[] {
    const newest = blocks[blocks.length - 1];
    if (!newest) {
      this.#settled = null;
      return this.finish();
    }
    const settled = this.#settled;
    if (settled && settled.name === newest.name && settled.text === newest.text)
      return [];
    this.#settled = null;

    const open = this.#open;
    if (!open) return this.#begin(newest, now);
    if (open.name !== newest.name)
      return [...this.finish(), ...this.#begin(newest, now)];
    if (open.text !== newest.text) {
      open.text = newest.text;
      open.changedAt = now;
      return [];
    }
    if (now - open.changedAt >= this.#idleMs) {
      this.#settled = { name: open.name, text: open.text };
      return this.finish();
    }
    return [];
  }

  /** Closes the open block, for example when the call ends. */
  finish(): CaptionEmit[] {
    const open = this.#open;
    if (!open) return [];
    this.#open = null;
    return [
      {
        kind: "caption_block",
        name: open.name,
        duration_ms: Math.max(0, open.changedAt - open.startedAt),
      },
    ];
  }

  #begin(block: CaptionBlock, now: number): CaptionEmit[] {
    this.#open = {
      name: block.name,
      text: block.text,
      startedAt: now,
      changedAt: now,
    };
    if (block.name === this.#lastSpeaker) return [];
    this.#lastSpeaker = block.name;
    return [{ kind: "speaker_changed", name: block.name }];
  }
}
