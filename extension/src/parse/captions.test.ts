import { describe, expect, it } from "vitest";
import { loadMeetFixtures, parseHtml } from "../testing/fixtures";
import {
  type CaptionBlock,
  type CaptionEmit,
  CaptionTracker,
  findCaptionsRegion,
  parseCaptions,
} from "./captions";

describe("parseCaptions on every fixture", () => {
  for (const fixture of loadMeetFixtures()) {
    it(`${fixture.file} gives ${fixture.kind === "incall-captions" ? "its caption blocks" : "no blocks"}`, () => {
      const region = findCaptionsRegion(parseHtml(fixture.html));
      const blocks = region ? parseCaptions(region) : [];
      if (fixture.kind === "incall-captions") {
        expect(blocks.length).toBeGreaterThan(0);
        for (const block of blocks) {
          expect(block.name).not.toBe("");
          expect(block.text).not.toBe("");
        }
      } else {
        expect(blocks).toEqual([]);
      }
    });
  }

  it("reads the speakers in order, oldest first, skipping the jump-to-bottom control", () => {
    const fixture = loadMeetFixtures().find(
      (f) => f.kind === "incall-captions",
    );
    const region = findCaptionsRegion(parseHtml(fixture?.html ?? ""));
    expect(region).not.toBeNull();
    const blocks = region ? parseCaptions(region) : [];
    expect(blocks.map((b) => b.name)).toEqual(["Ana Reyes", "Ben Cruz"]);
    expect(blocks[1]?.text).toBe("I can take the first item.");
  });
});

describe("parseCaptions on small regions", () => {
  const region = (inner: string) => {
    const doc = parseHtml(
      `<html><body><div id="r">${inner}</div></body></html>`,
    );
    const el = doc.getElementById("r");
    if (!el) throw new Error("test region missing");
    return el;
  };

  it("returns an empty list for an empty region", () => {
    expect(parseCaptions(region(""))).toEqual([]);
  });

  it("reads a single block without a wrapper", () => {
    const blocks = parseCaptions(
      region('<div><img alt=""><div>Ana</div><div>Hello there</div></div>'),
    );
    expect(blocks).toEqual([{ name: "Ana", text: "Hello there" }]);
  });

  it("ignores elements with no readable name and text", () => {
    const blocks = parseCaptions(
      region("<div><button>Jump to bottom</button></div><div></div>"),
    );
    expect(blocks).toEqual([]);
  });

  it("collapses whitespace in names and text", () => {
    const blocks = parseCaptions(
      region(
        "<div><div>  Ana \n Reyes </div><div> Hello \n  world </div></div>",
      ),
    );
    expect(blocks).toEqual([{ name: "Ana Reyes", text: "Hello world" }]);
  });
});

describe("CaptionTracker", () => {
  const one = (name: string, text: string): CaptionBlock[] => [{ name, text }];

  /** 30 caption mutations: three speakers, five blocks (A twice, B, C twice). */
  function runScript(tracker: CaptionTracker): CaptionEmit[] {
    const out: CaptionEmit[] = [];
    const push = (blocks: CaptionBlock[], at: number) =>
      out.push(...tracker.update(blocks, at));

    for (let i = 0; i < 6; i++) push(one("Ana", `first ${i}`), i * 300); // 0..1500
    push(one("Ana", "first 5"), 6000); // idle tick: block 1 ends
    for (let i = 0; i < 6; i++) push(one("Ana", `second ${i}`), 7000 + i * 300); // block 2
    for (let i = 0; i < 6; i++) {
      push(
        [...one("Ana", "second 5"), { name: "Ben", text: `ben ${i}` }],
        9000 + i * 300,
      ); // block 3
    }
    for (let i = 0; i < 6; i++) {
      push(
        [...one("Ben", "ben 5"), { name: "Cy", text: `cy ${i}` }],
        11000 + i * 300,
      ); // block 4
    }
    push([], 13000); // the region empties: block 4 ends
    for (let i = 0; i < 6; i++) push(one("Cy", `again ${i}`), 14000 + i * 300); // block 5
    push(one("Cy", "again 5"), 20000); // idle tick: block 5 ends
    return out;
  }

  it("emits one speaker_changed per speaker change and one caption_block per block", () => {
    const emits = runScript(new CaptionTracker());
    expect(
      emits.filter((e) => e.kind === "speaker_changed").map((e) => e.name),
    ).toEqual(["Ana", "Ben", "Cy"]);
    expect(
      emits.filter((e) => e.kind === "caption_block").map((e) => e.name),
    ).toEqual(["Ana", "Ana", "Ben", "Cy", "Cy"]);
  });

  it("never carries caption text in an emit (D13 A)", () => {
    for (const emit of runScript(new CaptionTracker())) {
      expect(Object.keys(emit)).not.toContain("text");
    }
  });

  it("reports how long a block ran", () => {
    const blocks = runScript(new CaptionTracker()).filter(
      (e) => e.kind === "caption_block",
    );
    expect(blocks[0]).toEqual({
      kind: "caption_block",
      name: "Ana",
      duration_ms: 1500,
    });
  });

  it("holds a block until 4 s pass with no change, and never repeats it", () => {
    const tracker = new CaptionTracker();
    tracker.update(one("Ana", "hello"), 0);
    expect(tracker.update(one("Ana", "hello"), 3999)).toEqual([]);
    expect(tracker.update(one("Ana", "hello"), 4000)).toEqual([
      { kind: "caption_block", name: "Ana", duration_ms: 0 },
    ]);
    expect(tracker.update(one("Ana", "hello"), 9000)).toEqual([]);
  });

  it("emits nothing when no one has spoken", () => {
    const tracker = new CaptionTracker();
    expect(tracker.update([], 0)).toEqual([]);
    expect(tracker.update([], 5000)).toEqual([]);
  });

  it("finish() closes the open block when the call ends", () => {
    const tracker = new CaptionTracker();
    tracker.update(one("Ana", "hi"), 0);
    tracker.update(one("Ana", "hi there"), 900);
    expect(tracker.finish()).toEqual([
      { kind: "caption_block", name: "Ana", duration_ms: 900 },
    ]);
    expect(tracker.finish()).toEqual([]);
  });
});
