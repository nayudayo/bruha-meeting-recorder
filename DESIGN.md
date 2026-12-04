---
version: alpha
name: bruha recorder
description: "The windows of the Bruha Recorder app: the main window (Library, Record, Engines, Transcript) and the two small ones (first-run consent, settings). They inherit the bruhaOS look so the app reads as part of bruhaOS, in the same faces and the same monochrome chrome."
colors:
  primary: "#141413"
  ground: "#F1F0EC"
  paper: "#FBFAF7"
  paper-dark: "#15161A"
  sheet: "#FFFFFF"
  ink: "#141413"
  ink-2: "#48484C"
  ink-3: "#66666C"
  ember: "#FF5B23"
  focus: "#E24A12"
  danger: "#B42318"
  column: "#ECEAE4"
  ground-dark: "#0E0F12"
  sheet-dark: "#1B1C21"
  ink-dark: "#ECEAE4"
  ink-2-dark: "#BDBEC3"
  ink-3-dark: "#93949A"
  focus-dark: "#FF5B23"
  danger-dark: "#FF8A7A"
  column-dark: "#101115"
  line: "rgba(20, 20, 19, 0.12)"
  line-dark: "rgba(236, 234, 228, 0.16)"
  control-edge: "rgba(20, 20, 19, 0.52)"
  control-edge-dark: "rgba(236, 234, 228, 0.5)"
typography:
  display:
    fontFamily: TAN Garland
    fontSize: 1.625rem
    fontWeight: 400
    lineHeight: 1.22
    letterSpacing: -0.01em
  view-title:
    fontFamily: TAN Garland
    fontSize: 2rem
    fontWeight: 400
    lineHeight: 1.15
    letterSpacing: -0.01em
  clock:
    fontFamily: JetBrains Mono
    fontSize: 3.25rem
    fontWeight: 500
    lineHeight: 1
  title:
    fontFamily: Inter
    fontSize: 0.875rem
    fontWeight: 600
    lineHeight: 1.35
  body:
    fontFamily: Inter
    fontSize: 0.9375rem
    fontWeight: 400
    lineHeight: 1.55
  fine:
    fontFamily: Inter
    fontSize: 0.8125rem
    fontWeight: 400
    lineHeight: 1.55
  mono:
    fontFamily: JetBrains Mono
    fontSize: 0.875rem
    fontWeight: 400
    lineHeight: 1.4
rounded:
  sm: 10px
  full: 999px
spacing:
  xs: 4px
  sm: 8px
  md: 16px
  lg: 24px
components:
  window:
    backgroundColor: "{colors.ground}"
    textColor: "{colors.ink}"
    padding: 24px
  window-dark:
    backgroundColor: "{colors.ground-dark}"
    textColor: "{colors.ink-dark}"
    padding: 24px
  sidebar:
    backgroundColor: "{colors.column}"
    textColor: "{colors.ink-2}"
    width: 216px
  sidebar-dark:
    backgroundColor: "{colors.column-dark}"
    textColor: "{colors.ink-2-dark}"
    width: 216px
  nav-item-selected:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.ground}"
    rounded: "{rounded.sm}"
    height: 44px
  nav-item-selected-dark:
    backgroundColor: "{colors.ink-dark}"
    textColor: "{colors.ground-dark}"
    rounded: "{rounded.sm}"
    height: 44px
  card:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    rounded: "{rounded.sm}"
    padding: 18px
  card-dark:
    backgroundColor: "{colors.paper-dark}"
    textColor: "{colors.ink-dark}"
    rounded: "{rounded.sm}"
    padding: 18px
  icon-button:
    backgroundColor: "{colors.ground}"
    textColor: "{colors.ink}"
    rounded: "{rounded.full}"
    size: 44px
  progress-bar:
    backgroundColor: "{colors.ink}"
    rounded: "{rounded.full}"
    height: 6px
  button:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.ground}"
    typography: "{typography.body}"
    rounded: "{rounded.full}"
    height: 44px
  button-dark:
    backgroundColor: "{colors.ink-dark}"
    textColor: "{colors.ground-dark}"
    typography: "{typography.body}"
    rounded: "{rounded.full}"
    height: 44px
  button-ghost:
    backgroundColor: "{colors.ground}"
    textColor: "{colors.ink}"
    rounded: "{rounded.full}"
    height: 44px
  field:
    backgroundColor: "{colors.sheet}"
    textColor: "{colors.ink}"
    typography: "{typography.body}"
    rounded: "{rounded.sm}"
    height: 48px
  field-dark:
    backgroundColor: "{colors.sheet-dark}"
    textColor: "{colors.ink-dark}"
    typography: "{typography.body}"
    rounded: "{rounded.sm}"
    height: 48px
  segmented:
    backgroundColor: "{colors.column}"
    textColor: "{colors.ink-2}"
    rounded: "{rounded.full}"
    height: 44px
  segmented-pressed:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.ground}"
    rounded: "{rounded.full}"
    height: 38px
  segmented-dark:
    backgroundColor: "{colors.column-dark}"
    textColor: "{colors.ink-2-dark}"
    rounded: "{rounded.full}"
    height: 44px
  hint:
    textColor: "{colors.ink-3}"
    typography: "{typography.fine}"
  hint-dark:
    textColor: "{colors.ink-3-dark}"
    typography: "{typography.fine}"
  brand-mark:
    backgroundColor: "{colors.ember}"
    textColor: "{colors.ink}"
  focus-ring:
    backgroundColor: "{colors.focus}"
    size: 2px
  focus-ring-dark:
    backgroundColor: "{colors.focus-dark}"
    size: 2px
  footer-rule:
    backgroundColor: "{colors.line}"
    height: 1px
  footer-rule-dark:
    backgroundColor: "{colors.line-dark}"
    height: 1px
  field-edge:
    backgroundColor: "{colors.control-edge}"
    height: 1px
  field-edge-dark:
    backgroundColor: "{colors.control-edge-dark}"
    height: 1px
  error-text:
    textColor: "{colors.danger}"
    typography: "{typography.fine}"
  error-text-dark:
    textColor: "{colors.danger-dark}"
    typography: "{typography.fine}"
---

# Bruha Recorder

## Overview

Three windows. The main window (1100 x 720, never smaller than 800 x 600) is the app: a flat sidebar (Library, Record, Engines, Settings) and one view at a time. Library lists every meeting on this computer; Record starts, pauses and stops a recording beside an optional live transcript; Engines lists the free models with Download, Cancel, Delete and Set default; Transcript shows one recording's text with times and speaker names. The two small windows, 420 x 560 px, each one column, are the first-run consent screen ("Before you record") and Settings. All three inherit `bruhaOS/web/DESIGN.md` (decision D9 A: tokens, faces and monochrome chrome come from bruhaOS), so a person who uses bruhaOS recognises the recorder at once. The tray menu and the desktop notices are native text and have no look of their own: the operating system draws them. The tray icon is a plain microphone; red appears only on the recording icon, the one place colour means "live".

## Colors

Chrome is ink on a warm ground, in light and dark. State is never a hue: an Off | On pair inverts ink and ground, a status glyph is a filled disc (on) or a ring (off). Ember is held back for the brand mark. Danger is only for error text under a field. The same tokens, light and dark, are in `app/src/styles.css`.

## Typography

TAN Garland for the one heading, Inter for everything else, JetBrains Mono for the recorder key, the recording clock, times and sizes (tabular figures, so a clock never shakes). The faces are copied from bruhaOS (`app/src/fonts`, Inter and JetBrains Mono under the SIL Open Font License). Body 15 px; labels 14 px semibold; hints 13 px. A view title is TAN Garland at 2 rem, an empty-state title 1.375 rem. Interface copy in the main window is bare nouns and verbs ("Library", "Record", "Transcribe", "Delete"); a sentence appears only where a state needs one (an error, an empty state, a confirmation).

## Layout

The two small windows: one column, 24 px padding, 20 px between groups. The footer (primary button and its reason or status line) is pinned; the body scrolls under it with its last 24 px faded, because the scrollbar is hidden. A control row is at least 44 px tall.

The main window: a 216 px sidebar and the page, split by one hairline. The sidebar is flat, a shade off the ground (`column`), with the brand mark, the three views, then a recording pill (while a recording runs) and Settings at the foot. The selected view is the inverted pair, ink on ground. The page has 28 px above and 32 px at the sides, one view at most 960 px wide, 16 px between its parts, and its scrollbar hidden with the last 24 px faded. Below 700 px of page width (the 800 px window) the layout changes: a Library row keeps three columns with the status under the title; Record stacks the controls, the live text, then the switches so the live text stays in view; the model cards go to one column; a transcript puts the speaker's name above the text. In the dev server the window is drawn at its real size on a grey table (1100 x 720, or 800 x 600 below a 1100 px viewport).

## Elevation & Depth

None. A hairline above the footer and a faint static grain on the ground are the only texture. No shadows, no glass. In the main window a card or panel is a `paper` fill (one step off the ground) with a hairline; a dialog is a `sheet` fill with a stronger hairline over a dimmed ground.

## Shapes

Fields, cards, panels, dialogs and the checkbox row use the 10 px radius; buttons, the Off | On pair, the round play button and the progress bar are full pills or circles.

## Components

- **Button**: ink fill, one per window, full width. Disabled uses `aria-disabled` and half opacity so the reason stays readable under it. Busy keeps its label and shows a small ring; a second press does nothing.
- **Field**: white (sheet) fill, 1 px control edge, 48 px tall. Invalid adds the danger border and a wash, and an error line below it.
- **Off | On**: two buttons with `aria-pressed`, never a slider. The consent window has one pair (Meet auto-start, default Off). Settings has two: Meet auto-start (default Off) and "Upload after recording" (default On). The pressed button is ink on ground, inverted.
- **Key row**: the saved key shows as `bos_rec_` plus dots with a ghost "Replace" button. When the saved key cannot be read, the row keeps its place and an error line (`role="alert"`, danger text) sits under it; the key field then shows so a new key can be pasted. A key the server refuses shows the same error line under the field, with the danger border and wash on it.
- **Address field**: preset to `https://os.bruhaos.com`, and still editable. The hint under it ("Recordings upload here. Leave it empty to use https://os.bruhaos.com") is fine print, not an error. An empty box saves the default again. A rejected address puts the error line under the field and focuses it.
- **Extension status**: a status glyph and one line. A filled disc with "Connected", or a ring with "Not connected — load the extension, then reopen Chrome". Shape carries the state; the text colour does not change.
- **Saved**: a filled disc and "Saved" in the footer under the button, announced with `role="status"`.
- **Consent fields**: on the consent window the address and the key are optional, labelled "(optional)" in `ink-3`. The address placeholder shows the default, `https://os.bruhaos.com`, and an empty box uses it. The checkbox row is required and gates the one button.
- **Notices**: desktop notifications are plain sentences, one per event, in `app/src-tauri/src/engine.rs` (`Note::text`). They name the fix when there is one ("Couldn't save to the Desktop. Recording did not start.", "Meeting audio is silent — check System Audio Recording permission."). A failed mix gets one too ("Couldn't mix the audio. Uploading the two tracks instead."). A mic gap gets two, one when it opens ("Mic disconnected. Recording continues.") and one when the mic is back ("Mic back (Headset) at 12:04."), never one per retry. While the gap is open the recording menu has a line under its title: "⚠ Mic disconnected, still recording". Notices are the same on every OS. The wording that names "Windows Settings › Privacy" or "System Settings" belongs to the tray menu rows in `app/src-tauri/src/tray.rs`, not to a notice.

### Main window components

- **Library row**: a round play button (44 px, inverted while it plays), the title (one line, ellipsis, full title in the tooltip) over a fine line with date, length and source, a status cell, and the actions. The side columns have fixed widths so status and actions line up from row to row. Status is a glyph and a word: a disc with "Transcript", a ring with "No transcript" or "Live draft only"; the line under it says where the transcript or the recording went (the app's own sentences: "Transcript saved on this computer", "Transcript uploads after the recording upload succeeds." and so on). A running job shows a progress bar, its percent and Cancel in place of the Transcribe button. Open folder is an icon button with a label and tooltip. A row that is playing opens a seek bar and the time under it.
- **Search**: one field, matches every word against the title and the date; the match count is under the title. No match shows its own empty state with a Clear button.
- **Transcript**: Back is a plain text button, not a bordered pill. Segments are rows of time (mono), speaker name (shown when the speaker changes) and text. Copy, Open file and Transcribe again sit beside the title.
- **Record**: the idle panel holds the title field and the one ink button, Start recording. A running recording shows the clock (mono, 3.25 rem), the title, the state glyph (a disc while recording, a ring when paused or saving) and Pause or Resume beside the ink Stop. Two Off | On pairs set the live transcript for this recording and for every recording. The live panel is a log: a time and a line of text each, following the newest line unless the reader scrolls up, with the app's notice sentence above it when there is one. The "Saved" panel after a stop offers Transcribe now and Open Library.
- **Engines cards**: label, use line, size, Tagalog errors per 100 words (the figure is from the plan's research and is not re-measured here), license, and a "speed:" line that says "measured on first use" until this computer has timed a transcription, then how long an hour of audio takes here. Never an invented number. A model that is not installed has Download; one that downloads shows a progress bar, the percent of the total and Cancel; an installed one shows "Installed", Use for files, Use for live and Delete. Downloading and deleting both ask first in a dialog. The Download dialog names the size and says that the voice detector (Silero, 885 KB) downloads with the first model. The voice detector has one line under the cards.
- **Dialog**: the native `<dialog>`, centred, with a title, one or two lines, Cancel and one ink button. Delete opens with focus on Cancel.
- **Sidebar recording pill**: visible from every view while a recording runs, a glyph, the clock and the title; it opens Record.
- **Update area** (sidebar foot, between the recording pill and Settings): one of four things at a time. A "Check for updates" row (refresh icon, the same row as Settings) that shows its busy ring while it asks. After a manual check with nothing new, a disc and "Up to date (v0.1.0)" under that row. When a newer version is out, a `paper` card with a hairline: "Update available (v0.2.0)" over one ink Update button. While it installs, the same card says "Updating to v0.2.0" with a full-width bar and a mono line ("42% of 38 MB", then "Installing"); no button. While a recording runs, is paused or is being saved, the Update button is off (`aria-disabled`, half opacity) with "Finish the recording to update." under it. An error is one danger sentence under the row or card. Nothing installs without the press, and the launch check says nothing when there is nothing to offer.

## Do's and Don'ts

- Do keep one primary action per window and say why it is disabled.
- Do show state as a shape or as inverted ink, never as a new colour.
- Don't add shadows, gradients or a second accent.
- Don't put the tray menu's wording in a window, or the reverse: the menu copy lives in `app/src-tauri/src/tray.rs`, the notice copy in `engine.rs`.

## Decisions Log

- 2026-12-02, D9 A: inherit the bruhaOS look. Approved with the preview ("Go on leans").
- 2026-12-02: Meet auto-start is an Off | On button pair, not a slider (preview approval).
- 2026-12-02: the window is drawn at 420 x 560 in the Vite dev server (grey table behind it) so review screenshots show the real window size.
- 2026-12-03, reconcile (Task 19): Settings carries a second Off | On pair ("Upload after recording", default On) and an extension status glyph. Both were added after the preview and follow the same rules. The key row shows read and refusal errors under it. Notices are native text and live in `engine.rs`.
- 2026-12-03, mixed recording (Task 2): the address field starts as `https://os.bruhaos.com` instead of empty, and its hint and the consent placeholder changed to say so. This reverses the first build's "no address until the user sets one". Nayu hit the empty-address trap and asked for the preset. A failed mix adds one notice (`Note::MixFailed`).
- 2026-12-04, main window (Task 7): the app gets a main window with a flat sidebar (Library, Record, Engines, the update area, Settings) and one view at a time; Settings stays its own small window, opened from the sidebar. Tokens added to `window.css`: `--fs-h1` (2 rem) and `--side` (216 px); `paper` joins the colour list. The window was built from the dev mock (`app/src/mock.ts`) and reviewed in two capture rounds at 1100 x 720 and 800 x 600, light and dark. The Open folder button is icon-only, so four columns fit at 1100 px. Open (not built): the macOS and Windows runtime of the window, UNVERIFIED by operator decision.
- 2026-12-04, in-app updates (Task 12): the update area lives in the sidebar foot, not in Settings, because Settings is a separate small window and an offered update should show in the window people keep open. It reuses the Settings row, the ink button, the `paper` card and the progress bar; no new token. Copy follows the operator's brief: "Update available (vX.Y.Z)", "Update", "Check for updates", "Finish the recording to update." (the same sentence the Rust install command refuses with; `sentences.test.ts` keeps them equal). The window never calls the updater plugin: three app commands do (`update_status`, `update_check`, `update_install`), so the recording guard is in Rust. The mock (`?update=none|available|found|downloading|check-error|install-error`) covers every state, and `?rec=paused` with `?update=available` shows the blocked one.
- 2026-12-04, mic recovery (Task 11): a mic error no longer ends the mic track. A gap adds two notices (`Note::MicLost`, `Note::MicBack`) and one tray line while it is open. Copy follows the plan's example text.
