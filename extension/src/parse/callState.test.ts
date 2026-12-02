import { describe, expect, it } from "vitest";
import { loadMeetFixtures, parseHtml } from "../testing/fixtures";
import { meetSessionFromUrl, parseCallState } from "./callState";

describe("parseCallState on every fixture", () => {
  for (const fixture of loadMeetFixtures()) {
    const expected = fixture.kind.startsWith("incall")
      ? "in_call"
      : "not_in_call";
    it(`${fixture.file} is ${expected}`, () => {
      expect(parseCallState(parseHtml(fixture.html))).toBe(expected);
    });
  }
});

describe("parseCallState on small pages", () => {
  const page = (body: string) => parseHtml(`<html><body>${body}</body></html>`);

  it("returns unknown for an empty page instead of throwing", () => {
    expect(parseCallState(page(""))).toBe("unknown");
  });

  it("treats the call_end icon alone as the lobby, never as a call", () => {
    const waiting = page(
      '<span class="google-symbols">call_end</span><p>Asking to be let in</p>',
    );
    expect(parseCallState(waiting)).toBe("not_in_call");
  });

  it("needs an in-call-only icon next to call_end", () => {
    const live = page(
      '<span class="google-symbols">call_end</span><span class="google-symbols">chat</span>',
    );
    expect(parseCallState(live)).toBe("in_call");
  });

  it("recognises a join button as not in a call", () => {
    expect(parseCallState(page("<button>Ask to join</button>"))).toBe(
      "not_in_call",
    );
  });
});

describe("meetSessionFromUrl", () => {
  it("reads the meeting code from a meeting URL", () => {
    expect(meetSessionFromUrl("https://meet.google.com/abc-defg-hij")).toBe(
      "abc-defg-hij",
    );
    expect(
      meetSessionFromUrl("https://meet.google.com/abc-defg-hij?authuser=1#x"),
    ).toBe("abc-defg-hij");
  });

  it("returns null for the Meet home page, lookup links and other hosts", () => {
    expect(meetSessionFromUrl("https://meet.google.com/")).toBeNull();
    expect(meetSessionFromUrl("https://meet.google.com/landing")).toBeNull();
    expect(
      meetSessionFromUrl("https://meet.google.com/lookup/abc123"),
    ).toBeNull();
    expect(meetSessionFromUrl("https://example.com/abc-defg-hij")).toBeNull();
    expect(meetSessionFromUrl("not a url")).toBeNull();
  });
});
