# Meet fixtures

The parsers in `src/parse/` run against every `meet-*.html` file in this folder. The file name
tells the tests what to expect:

| Name starts with         | Expected call state | Notes                                           |
| ------------------------ | ------------------- | ----------------------------------------------- |
| `meet-lobby`             | `not_in_call`       | Pre-join or "waiting to be let in" screen       |
| `meet-incall-captions`   | `in_call`           | Captions on, at least one caption block visible |
| `meet-incall-nocaptions` | `in_call`           | Captions off, no caption block                  |
| `meet-ended`             | `not_in_call`       | "You left the meeting" screen                   |

## Status: synthetic

Every file marked `-synthetic` was written by hand from the ideas in
[vivek-nexus/transcriptonic](https://github.com/vivek-nexus/transcriptonic) (MIT): the `call_end`
icon marks an open call, and captions live in `div[role="region"][tabindex="0"]`. No code was
copied. These files are **not** a Meet capture. Meet's real markup is unverified (plan A12), so the
selectors can be wrong until real fixtures replace these.

## How to capture a real fixture

1. Join a Meet call (or open the page you want to capture). For the captions fixture, turn
   captions on and wait for at least two people to speak.
2. Open DevTools, go to the Console and run `copy(document.documentElement.outerHTML)`.
3. Save the clipboard as `meet-<kind>-<date>.html`, for example
   `meet-incall-captions-2026-12-04.html`. Use the kinds in the table above.
4. Remove participant emails and any other personal data from the file.
5. Run `pnpm --filter extension test`. The new file is picked up automatically.

Real fixtures needed before Task 20: lobby, in call with captions, call ended.

## `sample-events.jsonl`

Eight lines in the `ExtensionMessage` v1 shape the extension sends to the app. Task 18 replays
them. No line carries caption text (D13 A: names only).
