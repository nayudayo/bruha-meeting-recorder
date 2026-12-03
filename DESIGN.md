---
version: alpha
name: bruha recorder
description: The two small windows of the Bruha Recorder tray app (first-run consent, settings). They inherit the bruhaOS look so the app reads as part of bruhaOS, in the same faces and the same monochrome chrome.
colors:
  primary: "#141413"
  ground: "#F1F0EC"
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

Two windows, 420 x 560 px, each one column: the first-run consent screen ("Before you record") and Settings. They inherit `bruhaOS/web/DESIGN.md` (decision D9 A: tokens, faces and monochrome chrome come from bruhaOS), so a person who uses bruhaOS recognises the recorder at once. The tray menu and the desktop notices are native text and have no look of their own: the operating system draws them. The tray icon is a plain microphone; red appears only on the recording icon, the one place colour means "live".

## Colors

Chrome is ink on a warm ground, in light and dark. State is never a hue: an Off | On pair inverts ink and ground, a status glyph is a filled disc (on) or a ring (off). Ember is held back for the brand mark. Danger is only for error text under a field. The same tokens, light and dark, are in `app/src/styles.css`.

## Typography

TAN Garland for the one heading, Inter for everything else, JetBrains Mono for the recorder key. The faces are copied from bruhaOS (`app/src/fonts`, Inter and JetBrains Mono under the SIL Open Font License). Body 15 px; labels 14 px semibold; hints 13 px.

## Layout

One column, 24 px padding, 20 px between groups. The footer (primary button and its reason or status line) is pinned; the body scrolls under it with its last 24 px faded, because the scrollbar is hidden. A control row is at least 44 px tall.

## Elevation & Depth

None. A hairline above the footer and a faint static grain on the ground are the only texture. No shadows, no glass.

## Shapes

Fields and the checkbox row use the 10 px radius; buttons and the Off | On pair are full pills.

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
- 2026-12-04, mic recovery (Task 11): a mic error no longer ends the mic track. A gap adds two notices (`Note::MicLost`, `Note::MicBack`) and one tray line while it is open. Copy follows the plan's example text.
