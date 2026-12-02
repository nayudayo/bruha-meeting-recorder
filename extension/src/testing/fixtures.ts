import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";

const FIXTURE_DIR = resolve(import.meta.dirname, "../../fixtures");
const FIXTURE_NAME =
  /^meet-(lobby|incall-captions|incall-nocaptions|ended)-.+\.html$/;

export type FixtureKind =
  | "lobby"
  | "incall-captions"
  | "incall-nocaptions"
  | "ended";

export interface MeetFixture {
  file: string;
  kind: FixtureKind;
  html: string;
}

/** Every `meet-<kind>-*.html` in `extension/fixtures`, so a real capture is tested the moment it is saved. */
export function loadMeetFixtures(): MeetFixture[] {
  return readdirSync(FIXTURE_DIR)
    .filter((file) => file.startsWith("meet-"))
    .map((file) => {
      const match = FIXTURE_NAME.exec(file);
      if (!match) {
        throw new Error(
          `fixture ${file} does not match meet-<lobby|incall-captions|incall-nocaptions|ended>-<label>.html`,
        );
      }
      return {
        file,
        kind: match[1] as FixtureKind,
        html: readFileSync(resolve(FIXTURE_DIR, file), "utf8"),
      };
    });
}

export function parseHtml(html: string): Document {
  return new DOMParser().parseFromString(html, "text/html");
}
