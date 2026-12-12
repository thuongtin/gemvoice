// Words that differ between macOS and Windows: where the key is kept, the default shortcut and the
// presets offered on Windows keyboards.

import { platform } from "nsh";

/** Whether the app runs on Windows. */
export const IS_WINDOWS = platform.os === "windows";

/** Where a saved API key lives. */
export const KEY_STORE = IS_WINDOWS ? "Windows Credential Manager" : "macOS Keychain";

/** The same, short, for badges and notices. */
export const KEY_STORE_SHORT = IS_WINDOWS ? "Credential Manager" : "Keychain";

/** The label of the default dictation shortcut. */
export const DEFAULT_HOTKEY = IS_WINDOWS ? "Ctrl+Win" : "Option";

/** Shortcuts a Windows keyboard can use without recording one (F18 for a Stream Deck or a remapped key). */
export const WINDOWS_PRESETS: readonly { id: string; label: string }[] = [
  { id: "ctrl_space", label: "Ctrl+Space" },
  { id: "alt", label: "Alt" },
  { id: "f18", label: "F18" },
];
