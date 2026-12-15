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

/** The macOS side-specific preset. Option without a side still accepts either key. */
export const RIGHT_OPTION = { id: "right_option", label: "Right Option" } as const;

/** Shortcuts a Windows keyboard can use without recording one (F18 for a Stream Deck or a remapped key). */
export const WINDOWS_PRESETS: readonly { id: string; label: string }[] = [
  { id: "ctrl_space", label: "Ctrl+Space" },
  { id: "alt", label: "Alt" },
  { id: "f18", label: "F18" },
];

/** Direct insertion and a temporary clipboard paste are distinct Windows paths. */
export const WINDOWS_OUTPUT = {
  direct: "Direct mode in classic fields like Notepad: Automatic insertion never uses the clipboard.",
  paste: "Paste mode in Chrome, VS Code and other modern apps: GemVoice pastes at the current cursor using a temporary clipboard and restores the previous contents when possible. If Windows blocks the paste, check History. GemVoice skips the desktop and taskbar.",
};
