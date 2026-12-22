// App-wide reactive state: the engine's status signal, the prefs and a transient notice line.

import { computed, signal } from "nsh";
import { GemVoice, type MeterSample, type Prefs, type Status } from "gemvoice-native";
import { errorText } from "./format";
import { DEFAULT_HOTKEY } from "./platformText";

/** The status shown until the engine's signal arrives. */
export const EMPTY_STATUS: Status = {
  version: -1,
  phase: "idle",
  replaying: false,
  elapsedMs: 0,
  rmsDbfs: -100,
  peakDbfs: -100,
  level: 0,
  capturingHotkey: false,
  monitoring: false,
  live: false,
  liveText: "",
  liveCommitted: 0,
  device: null,
  error: null,
  message: null,
  hotkeyLabel: DEFAULT_HOTKEY,
  keyTapActive: false,
  hudPosition: "bottom",
  latest: null,
  historyCount: 0,
  totalCostUsd: 0,
  vocabularyActive: 0,
  vocabularyTotal: 0,
  file: { running: false, sourceName: null, progress: null, error: null, result: null },
};

const live = signal<{ read: () => Status } | null>(null);
const liveMeter = signal<{ read: () => MeterSample } | null>(null);
const snapshot = computed(() => live()?.read() ?? EMPTY_STATUS);

/** History durability changes on engine edges, never on a meter tick. */
export const historyHealth = computed(() => {
  snapshot().version;
  return GemVoice.historyHealth();
});

/** Join numeric samples to the matching snapshot without crossing the native bridge again. */
export const status = computed((): Status => {
  const raw = snapshot();
  const health = raw.message === "Saved to History" ? historyHealth() : null;
  const base = !health || health.acceptedRevision === health.durableRevision
    ? raw
    : {
      ...raw,
      message: health.failed
        ? "Could not save to History. The transcript is still in memory."
        : "Saving to History...",
    };
  const meter = liveMeter()?.read();
  if (!meter || meter.version !== base.version) return base;
  const { elapsedMs, rmsDbfs, peakDbfs, level } = meter;
  return { ...base, elapsedMs, rmsDbfs, peakDbfs, level };
});

/** The engine's change counter, independent of the 50 ms meter. */
export const version = computed(() => snapshot().version);

/** Only read edit suggestions on engine changes, not on every HUD meter tick. */
export const suggestions = computed(() => {
  version();
  return GemVoice.suggestions();
});

/** The pages of the sidebar. */
export type Page = "home" | "history" | "vocabulary" | "file" | "settings";

/** The page the main window shows. */
export const page = signal<Page>("home");

/** A one-line message from the UI itself (a failed save, a finished import). */
export const notice = signal<{ text: string; error: boolean } | null>(null);

/** Shows `text` in the notice line. */
export function inform(text: string): void {
  notice.set({ text, error: false });
}

/** Copies `text` for a Copy button and says whether it worked. */
export function copyText(text: string): void {
  if (GemVoice.copy(text)) inform("Copied");
  else fail("Could not copy to the clipboard (another app may be using it)");
}

/** Shows what a failed native call threw in the notice line. */
export function fail(error: unknown): void {
  notice.set({ text: errorText(error), error: true });
}

/** Runs a native call, sending what it throws to the notice line; `undefined` when it threw. */
export function attempt<T>(call: () => T): T | undefined {
  try {
    return call();
  } catch (error) {
    fail(error);
    return undefined;
  }
}

/**
 * Runs a native call that returns nothing; whether it worked. `attempt` cannot
 * tell for these: success is `undefined` too.
 */
export function succeeds(call: () => void): boolean {
  return attempt(() => {
    call();
    return true;
  }) ?? false;
}

/** Connects to the engine's status signal once. */
export function connect(): void {
  if (live() !== null) return;
  GemVoice.meterSample()
    .then((read) => liveMeter.set({ read }))
    .catch(fail);
  GemVoice.status()
    .then((read) => live.set({ read }))
    .catch(fail);
}

/** The saved preferences, reloaded whenever the engine changes. */
export const prefs = computed<Prefs | null>(() => {
  version();
  try {
    return GemVoice.prefs();
  } catch {
    return null;
  }
});

/** Saves `patch` over the current preferences; the engine normalizes and returns them. */
export function updatePrefs(patch: Partial<Prefs>): void {
  const current = prefs();
  if (current === null) return;
  attempt(() => GemVoice.savePrefs({ ...current, ...patch }));
}

/** Whether macOS opens GemVoice at login, as the system last reported it. */
export const launchAtLogin = signal(false);

/** Windows: the login entry exists but is turned off in Startup apps. */
export const launchAtLoginBlocked = signal(false);

/** Asks the system again: the user may change it in System Settings (or Startup apps). */
export function refreshLaunchAtLogin(): void {
  GemVoice.launchAtLogin()
    .then(launchAtLogin.set)
    .catch(() => {});
  GemVoice.launchAtLoginBlocked()
    .then(launchAtLoginBlocked.set)
    .catch(() => {});
}

/** Turns launch at login on or off (Settings and the menu bar item). */
export function setLaunchAtLogin(on: boolean): void {
  GemVoice.setLaunchAtLogin(on)
    .then(() => {
      updatePrefs({ launchAtLogin: on });
      refreshLaunchAtLogin();
    })
    .catch((error) => {
      refreshLaunchAtLogin();
      fail(error);
    });
}

/**
 * Flips launch at login from what the system reports now, not from the
 * shared signal: the menu bar item opens without refreshing it, and the
 * user may have approved or removed the item in System Settings meanwhile.
 */
export function toggleLaunchAtLogin(): void {
  GemVoice.launchAtLogin()
    .then((on) => setLaunchAtLogin(!on))
    .catch(fail);
}

/** Whether the main dictation button should read Stop. */
export function isBusy(phase: string): boolean {
  return phase === "recording" || phase === "transcribing" || phase === "pasting";
}

/** Replay can be stopped without an active dictation or key listener. */
export const canCancel = computed(() => isBusy(status().phase) || status().replaying);

/** A short title for a dictation phase. */
export function phaseTitle(phase: string): string {
  switch (phase) {
    case "recording":
      return "Recording";
    case "transcribing":
      return "Transcribing";
    case "pasting":
      return "Pasting";
    case "cancelling":
      return "Cancelling";
    case "error":
      return "Error";
    default:
      return "Ready";
  }
}

/** Moves when the API key is saved or removed, so every view of the key reloads it. */
export const keyRevision = signal(1);

/** Tells the views of the API key to reload it. */
export function keyChanged(): void {
  keyRevision.set(keyRevision() + 1);
}
