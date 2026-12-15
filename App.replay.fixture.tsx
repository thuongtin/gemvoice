// Keep the native status accessor and tray callbacks in the headless app's
// JS context: the test bridge cannot pass functions between engines.
import { host, signal } from "nsh";
import { Tray } from "nsh/desktop";
import { GemVoice } from "gemvoice-native";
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
