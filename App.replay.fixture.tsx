// Keep the native status accessor and tray callbacks in the headless app's
// JS context: the test bridge cannot pass functions between engines.
import { host, signal } from "nsh";
import { Tray } from "nsh/desktop";
import { GemVoice } from "gemvoice-native";
import { DEFAULT_HOTKEY, RIGHT_OPTION } from "./src/platformText";
import { connect, EMPTY_STATUS } from "./src/state";
import "./App";

// The original status stub never resolves. Connect a local reactive source instead.
const read = signal(EMPTY_STATUS);
GemVoice.status = async () => read;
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

// Update the fake native status after the same call the real picker makes.
const setPreset = GemVoice.setHotkeyPreset;
GemVoice.setHotkeyPreset = (id) => {
  setPreset(id);
  if (id === RIGHT_OPTION.id) read.set({ ...read(), version: read().version + 1, hotkeyLabel: RIGHT_OPTION.label });
};
const reset = GemVoice.resetHotkey;
GemVoice.resetHotkey = () => {
  reset();
  read.set({ ...read(), version: read().version + 1, hotkeyLabel: DEFAULT_HOTKEY });
};
