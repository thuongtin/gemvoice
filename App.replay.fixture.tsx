// Keep the native status accessor and tray callbacks in the headless app's
// JS context: the test bridge cannot pass functions between engines.
import { host, signal } from "nsh";
import { Tray } from "nsh/desktop";
import { GemVoice, type MeterSample } from "gemvoice-native";
import { DEFAULT_HOTKEY, RIGHT_OPTION } from "./src/platformText";
import { connect, EMPTY_STATUS } from "./src/state";
import "./App";

// The original status stub never resolves. Connect a local reactive source instead.
const read = signal(EMPTY_STATUS);
const readMeter = signal<MeterSample>({ version: -2, elapsedMs: 0, rmsDbfs: -100, peakDbfs: -100, level: 0 });
GemVoice.status = async () => read;
GemVoice.meterSample = async () => readMeter;
connect();

let cancel: (() => void) | undefined;
Tray.set = (options) => {
  cancel = undefined;
  for (const item of options?.menu ?? []) {
    if (item && "label" in item && item.label === "Cancel" && !item.disabled) cancel = item.onSelect;
  }
};
host.on<boolean>("replay", (replaying) => {
  read.set({ ...EMPTY_STATUS, version: read().version + 1, replaying });
});
host.on("trayCancel", () => cancel?.());

// Publish the native status shape returned after successful capture and preset calls.
function updateHotkeyStatus(capturingHotkey: boolean, hotkeyLabel = read().hotkeyLabel) {
  read.set({ ...read(), version: read().version + 1, capturingHotkey, hotkeyLabel });
}

const captureHotkey = GemVoice.captureHotkey;
GemVoice.captureHotkey = (on) => {
  captureHotkey(on);
  updateHotkeyStatus(on);
};
const setPreset = GemVoice.setHotkeyPreset;
GemVoice.setHotkeyPreset = (id) => {
  setPreset(id);
  if (id === RIGHT_OPTION.id) updateHotkeyStatus(false, RIGHT_OPTION.label);
};
const reset = GemVoice.resetHotkey;
GemVoice.resetHotkey = () => {
  reset();
  updateHotkeyStatus(false, DEFAULT_HOTKEY);
};

host.on<number>("recording", (version) => {
  read.set({ ...EMPTY_STATUS, version, phase: "recording", device: "Fixture" });
});
host.on<{ version: number; elapsedMs: number }>("sample", (sample) => {
  readMeter.set({ ...readMeter(), ...sample });
});
