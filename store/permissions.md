# Permission justifications and data use

Paste these into the Privacy tab of the Chrome Web Store dashboard. They match `extension/manifest.json` as built into the zip: permissions `nativeMessaging` and `tabs`, host access `https://meet.google.com/*`, and one content script on the same host. The store build changes only `key`, which it drops.

## Single purpose

```
Tells the Bruha Recorder desktop app when a Google Meet call starts and ends, and who is speaking.
```

## Justification: nativeMessaging

```
The extension's one job is to tell the Bruha Recorder desktop app, running on the same computer, that a Google Meet call started or ended and who is speaking. Native messaging is the only way an extension can reach an app on the computer. The extension connects to one host only, named com.bruha.recorder, and the host accepts connections from this extension only. Without this permission the extension can't deliver anything and does nothing.
```

## Justification: tabs

```
The extension needs to know when a Meet tab closes or moves to a different page, because that ends the call. It listens to the tab-closed and tab-address-changed events and compares the new address with the meeting code it was tracking, so it can tell the app the call ended. It doesn't list, read or store any other tabs.
```

## Justification: host access to https://meet.google.com/*

```
The extension reads the Google Meet page to see whether you are in a call, to read the meeting title, and to read the names of the people speaking from Meet's live captions. It runs only on meet.google.com. It reads the page and changes nothing on it. It never reads the words in the captions, only the speaker names and how long each one spoke.
```

## Remote code

```
No, I am not using remote code.
```

Checked on the built files: `background.js` and `content.js` hold no `fetch`, `XMLHttpRequest`, `WebSocket`, `eval`, `new Function` or `importScripts`, and the manifest has no `content_security_policy` override. Everything the extension runs is in the zip.

## Data usage (the disclosure checkboxes)

The extension handles these types of user data. It passes them only to the Bruha Recorder app on the same computer, and keeps none of them.

| Dashboard category                  | What the extension handles                                                   |
| ----------------------------------- | ---------------------------------------------------------------------------- |
| Personally identifiable information | The names of people speaking, as shown in Meet's captions                    |
| Website content and resources       | The meeting title and which captions are on screen, to get the speaker names |
| Web browsing activity               | The Meet meeting code in the page address, and when a call starts and ends   |

It doesn't handle: health, financial or payment information, authentication information, form data, personal communications (the words people say), user-generated content or location.

Tick these three and nothing else. The dashboard then asks you to certify three statements. All three hold:

- The data isn't sold to third parties.
- The data isn't used or transferred for anything unrelated to the single purpose.
- The data isn't used or transferred to decide creditworthiness or for lending.

Google's user data policy counts data handled only on the device too, so the policy has to cover it. `store/privacy-policy.md` does.

## What the app does with it

The separate desktop app writes the speaker names and times beside the recording, in a folder on the user's own computer. If the user turned on upload and set a recorder key, the app can send the recording and that speaker file to bruhaOS at the address the user set. The extension sends nothing over the network itself. The privacy policy says this in plain words, because a reviewer who installs both will see it.

## Review risks to know about

1. **In-product disclosure.** Google's policy asks for a disclosure inside the product before the user agrees to data handling. The extension has no window, so the only consent screen is the app's "Before you record" window. If the reviewer rejects on this, the fix is a one-time page in the extension that states the data use and has an Accept button. That is a new feature, so it needs its own task.
2. **The app is required.** The extension does nothing alone. The description says so in its second paragraph, so a reviewer who can't install the app knows why. Give the reviewer the app link and a short note in the dashboard's test instructions box: install the app, restart Chrome, join a Meet call.
3. **Review friction on `tabs`.** A reviewer can ask whether `tabs` can be dropped. It can't without losing the call-ended signal when a tab navigates away, which is why the justification names that case.
4. **The screenshots show the app, not the extension.** The extension has no window, so a reviewer can call the screenshots unrepresentative. The extension's only job is to detect the call and pass the title and speaker names to the desktop app, and the screenshots show that result. Screenshot 1 puts a call page beside the app it feeds. The call page is a generic stand-in drawn from the extension's test markup, with no Google logo and none of Meet's real layout, so it doesn't pass for a Google screenshot. Say the same in the dashboard's test instructions box: the extension has no window of its own, and what it does appears in the desktop app.
