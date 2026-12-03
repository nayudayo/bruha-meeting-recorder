# Chrome Web Store listing: Bruha Recorder

Paste each field into the Chrome Web Store developer dashboard. Anything in `[square brackets]` is a gap only Nayu can fill. The store strips formatting from the description, so it is plain text with line breaks.

Rules checked against Google's docs on 2026-12-04: Chrome Web Store image guide (`developer.chrome.com/docs/webstore/images`), the store listing tab, the Privacy tab, the user data policy FAQ and the publish steps.

## Package

- File: `store/bruha-recorder-extension-0.1.0.zip` (build it with `node scripts/build-store-extension.mjs`).
- Name: `Bruha Recorder`. It is the manifest `name`, so the listing name must match it.
- Version: `0.1.0`. Every later upload needs a higher version.

## Summary (the manifest `description`, 90 of 132 characters)

```
Tells the Bruha Recorder app when a Google Meet call starts and ends, and who is speaking.
```

## Category and language

- Category: Productivity.
- Language: English.

## Detailed description

```
Bruha Recorder tells the Bruha Recorder desktop app when you join or leave a Google Meet call, so the app can start and stop your recording on your own computer.

This extension doesn't record anything. It needs the Bruha Recorder app installed on the same computer (macOS, Windows or Linux). Without the app it does nothing.

WHAT IT DOES
• Sees when you join a Meet call and when you leave it.
• Reads the meeting title and the meeting code from the page.
• Reads who is speaking, and for how long, from Meet's live captions. Turn captions on in the call to get names.
• Hands those to the app on your computer.
• Puts a badge on the toolbar icon during a Meet call when the app isn't running, so you know that call isn't being recorded.

WHAT IT DOESN'T DO
• It doesn't read or keep what anyone says. It only takes names and times.
• It doesn't change anything on the Meet page.
• It doesn't record audio or video.
• It doesn't send anything over the internet. It only talks to the app on your computer.

SET UP
1. Install the Bruha Recorder app: [app download link].
2. Open the app once, then restart Chrome.
3. Add this extension.

PERMISSIONS
• Native messaging: to pass call events to the app on your computer.
• Tabs: to notice when a Meet tab closes or leaves the call page, so the call is reported as ended.
• meet.google.com: to read the call state, the title and the speaker names from the Meet page.

PRIVACY
The extension keeps nothing on disk and has no analytics. Full policy: [privacy policy URL]

SUPPORT
[support email]
```

## Single purpose (Privacy tab)

```
Tells the Bruha Recorder desktop app when a Google Meet call starts and ends, and who is speaking.
```

## Links

- Privacy policy URL: `[privacy policy URL]`. The dashboard needs a public page, and this repo is private, so `store/privacy-policy.md` has to be published on a site first.
- Homepage URL: optional. `[homepage URL]`
- Support URL: optional. `[support URL or the support email]`

## Distribution

- Visibility: Unlisted is the closest fit for staff use, so only people with the link find it. That is Nayu's call.
- Regions: all regions, unless Nayu wants fewer.

## Graphics

Files in `store/assets/`.

| Slot             | File                             | Size                                                      |
| ---------------- | -------------------------------- | --------------------------------------------------------- |
| Store icon       | `icon-128.png`                   | 128×128 PNG, 96 px artwork with 16 px transparent padding |
| Screenshot 1     | `screenshot-1-call-detected.png` | 1280×800                                                  |
| Screenshot 2     | `screenshot-2-library.png`       | 1280×800                                                  |
| Screenshot 3     | `screenshot-3-transcript.png`    | 1280×800                                                  |
| Small promo tile | `promo-small-440x280.png`        | 440×280 PNG                                               |

The store icon is also inside the zip (`icons/icon-128.png`), which the store requires. The marquee tile (1400×560) is optional and not made.

Screenshot captions, for your own notes:

1. The app starts recording when a call begins. The call's title and speakers come from the extension.
2. The app's library lists each meeting on this computer.
3. A transcript with times and speaker names.

Screenshots 2 and 3 show the desktop app, not the extension. The extension has no window of its own, so the first one shows the page the extension reads next to the app it feeds. All three use sample data, not a real meeting.
