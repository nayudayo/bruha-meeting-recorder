import { describe, expect, it } from "vitest";
import { loadMeetFixtures, parseHtml } from "../testing/fixtures";
import { parseTitle } from "./title";

const URL_ABC = "https://meet.google.com/abc-defg-hij";

describe("parseTitle on every fixture", () => {
  for (const fixture of loadMeetFixtures()) {
    it(`${fixture.file} gives a non-empty title`, () => {
      const title = parseTitle(parseHtml(fixture.html), URL_ABC);
      expect(title).toBeTruthy();
    });
  }

  it("uses the meeting name when the page carries one", () => {
    const fixture = loadMeetFixtures().find(
      (f) => f.kind === "incall-captions",
    );
    expect(fixture).toBeDefined();
    expect(parseTitle(parseHtml(fixture?.html ?? ""), URL_ABC)).toBe(
      "Weekly sync",
    );
  });
});

describe("parseTitle on small pages", () => {
  const titled = (title: string) =>
    parseHtml(`<html><head><title>${title}</title></head><body></body></html>`);

  it("falls back to the meeting code when Meet has no name", () => {
    expect(parseTitle(titled("Meet – abc-defg-hij"), URL_ABC)).toBe(
      "abc-defg-hij",
    );
    expect(parseTitle(titled("Meet"), URL_ABC)).toBe("abc-defg-hij");
  });

  it("strips the Meet suffix from the tab title", () => {
    expect(parseTitle(titled("Design review - Google Meet"), URL_ABC)).toBe(
      "Design review",
    );
  });

  it("returns null when there is neither a name nor a meeting code", () => {
    expect(parseTitle(titled("Meet"), "https://meet.google.com/")).toBeNull();
  });
});
