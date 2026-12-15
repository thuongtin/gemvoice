// Keep the native status accessor and tray callbacks in the headless app's
// JS context: the test bridge cannot pass functions between engines.
import { host, signal } from "nsh";
import { Application, Tray } from "nsh/desktop";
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
let quit: (() => void) | undefined;
Tray.set = (options) => {
  cancel = undefined;
  quit = undefined;
  for (const item of options?.menu ?? []) {
    if (item && "label" in item && item.label === "Cancel" && !item.disabled) cancel = item.onSelect;
    if (item && "label" in item && item.label === "Quit GemVoice" && !item.disabled) quit = item.onSelect;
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

let finishFlush: ((result: boolean) => void) | undefined;
let flushes = 0;
GemVoice.prepareHistoryQuit = async () => {
  const result = await new Promise<boolean>((resolve) => {
    finishFlush = resolve;
    read.set({ ...read(), message: `Fixture flush started ${++flushes}` });
  });
  if (!result) throw new Error("Fixture could not commit History");
};
Application.quit = () => read.set({ ...read(), message: "Fixture Application.quit called" });
host.on("trayQuit", () => quit?.());
host.on<boolean>("finishFlush", (result) => finishFlush?.(result));

let accepted = 0;
let durable = 0;
let writeFailed = false;
GemVoice.historyHealth = () => ({ acceptedRevision: accepted, durableRevision: durable, failed: writeFailed });
host.on<{ accepted: number; durable: number; failed: boolean }>("historyCommit", (edit) => {
  accepted = edit.accepted;
  durable = edit.durable;
  writeFailed = edit.failed;
  read.set({ ...read(), version: read().version + 1, message: "Saved to History" });
});

const fixturePage = GemVoice.historyPage;
let rejectDeletion = false;
let mutations = 0;
let finishDeletion: ((result: boolean) => void) | undefined;

function publishDeletion() {
  read.set({ ...read(), version: read().version + 1, historyCount: mutations === 0 ? 1 : 0 });
}

function acceptDeletion() {
  if (rejectDeletion) throw new Error("Fixture refused deletion before acceptance");
  accepted = ++mutations;
  publishDeletion();
  return String(accepted);
}

GemVoice.historyPage = (...args) => mutations === 0 ? fixturePage(...args) : [];
GemVoice.clearHistory = acceptDeletion;
GemVoice.deleteEntry = acceptDeletion;
GemVoice.commitHistoryRevision = async (ticket) => {
  const result = await new Promise<boolean>((resolve) => { finishDeletion = resolve; });
  if (!result || ticket !== "1" || mutations !== 1) {
    writeFailed = true;
    publishDeletion();
    throw new Error("Fixture could not commit the original deletion");
  }
  durable = accepted;
  writeFailed = false;
  publishDeletion();
};

host.on<boolean>("seedDeletion", (reject) => {
  rejectDeletion = reject;
  publishDeletion();
});
host.on<boolean>("finishDeletion", (result) => finishDeletion?.(result));
