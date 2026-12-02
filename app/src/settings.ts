import "./styles.css";
import {
  getSettings,
  messageOf,
  type SettingsView,
  saveSettings,
  setKey,
} from "./api";
import {
  bindSegmented,
  byId,
  focusableWhenScrolling,
  markInvalid,
  setBusy,
  showMessage,
} from "./ui";

const address = byId<HTMLInputElement>("address");
const keyInput = byId<HTMLInputElement>("key");
const keySaved = byId("key-saved");
const keyReplace = byId<HTMLButtonElement>("key-replace");
const addressError = byId("address-error");
const keyError = byId("key-error");
const formError = byId("form-error");
const saved = byId("saved");
const save = byId<HTMLButtonElement>("save");
const extension = byId("extension");
const auto = bindSegmented(byId("auto"), false);
const upload = bindSegmented(byId("upload"), true);

let loaded: SettingsView | null = null;
let working = false;

function showKeyInput(): void {
  keySaved.hidden = true;
  keyInput.hidden = false;
}

function paint(view: SettingsView): void {
  loaded = view;
  address.value = view.server_url ?? "";
  auto.set(view.meet_auto_start);
  upload.set(view.upload_enabled);
  if (view.has_key) {
    keySaved.hidden = false;
    keyInput.hidden = true;
  } else {
    showKeyInput();
  }
  showMessage(keyError, view.key_error);
  extension.className = `glyph ${view.extension_connected ? "disc" : "ring"}`;
  extension.textContent = view.extension_connected
    ? "Connected"
    : "Not connected — load the extension, then reopen Chrome";
}

function clearMessages(): void {
  showMessage(addressError, null);
  showMessage(keyError, null);
  showMessage(formError, null);
  saved.hidden = true;
  markInvalid(address, false);
  markInvalid(keyInput, false);
}

async function submit(): Promise<void> {
  if (working || loaded === null) return;
  working = true;
  setBusy(save, true);
  clearMessages();
  try {
    try {
      await saveSettings({
        server_url: address.value.trim() === "" ? null : address.value.trim(),
        meet_auto_start: auto.value(),
        upload_enabled: upload.value(),
        consent_acknowledged: loaded.consent_acknowledged,
      });
    } catch (error) {
      showMessage(addressError, messageOf(error));
      markInvalid(address, true);
      address.focus();
      return;
    }
    if (!keyInput.hidden && keyInput.value.trim() !== "") {
      try {
        await setKey(keyInput.value);
        keyInput.value = "";
      } catch (error) {
        showMessage(keyError, messageOf(error));
        markInvalid(keyInput, true);
        keyInput.focus();
        return;
      }
    }
    paint(await getSettings());
    saved.hidden = false;
  } catch (error) {
    showMessage(formError, messageOf(error));
  } finally {
    working = false;
    setBusy(save, false);
  }
}

keyReplace.addEventListener("click", () => {
  showKeyInput();
  keyInput.focus();
});
save.addEventListener("click", () => void submit());

getSettings().then(
  (view) => {
    paint(view);
    focusableWhenScrolling(byId("form"), "Settings");
  },
  (error) => showMessage(formError, messageOf(error)),
);
