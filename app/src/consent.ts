import "./styles.css";
import { ackConsent, messageOf, saveSettings, setKey } from "./api";
import {
  bindSegmented,
  byId,
  focusableWhenScrolling,
  markInvalid,
  setBusy,
  showMessage,
} from "./ui";

const ack = byId<HTMLInputElement>("ack");
const reason = byId("reason");
const submit = byId<HTMLButtonElement>("continue");
const address = byId<HTMLInputElement>("address");
const key = byId<HTMLInputElement>("key");
const addressError = byId("address-error");
const keyError = byId("key-error");
const formError = byId("form-error");
const auto = bindSegmented(byId("auto"), false);

let working = false;

function paintGate(): void {
  submit.setAttribute("aria-disabled", String(!ack.checked));
  reason.hidden = ack.checked;
}

function clearErrors(): void {
  showMessage(addressError, null);
  showMessage(keyError, null);
  showMessage(formError, null);
  markInvalid(address, false);
  markInvalid(key, false);
}

async function submitForm(): Promise<void> {
  if (!ack.checked) {
    ack.focus();
    return;
  }
  if (working) return;
  working = true;
  setBusy(submit, true);
  clearErrors();
  try {
    try {
      await saveSettings({
        server_url: address.value.trim() === "" ? null : address.value.trim(),
        meet_auto_start: auto.value(),
        upload_enabled: true,
        consent_acknowledged: false,
      });
    } catch (error) {
      showMessage(addressError, messageOf(error));
      markInvalid(address, true);
      address.focus();
      return;
    }
    if (key.value.trim() !== "") {
      try {
        await setKey(key.value);
      } catch (error) {
        showMessage(keyError, messageOf(error));
        markInvalid(key, true);
        key.focus();
        return;
      }
    }
    try {
      await ackConsent();
    } catch (error) {
      showMessage(formError, messageOf(error));
    }
  } finally {
    working = false;
    setBusy(submit, false);
  }
}

ack.addEventListener("change", paintGate);
submit.addEventListener("click", () => void submitForm());
paintGate();
focusableWhenScrolling(byId("form"), "Before you record");
