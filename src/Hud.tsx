// The floating HUD window: placed at the top or bottom of the display under the pointer, or following
// the pointer itself; it shows `HudPill` and keeps the rolling waveform the pill draws while recording.

import { computed, effect, signal, untracked, View } from "nsh";
import { displays, Window, type WindowRef } from "nsh/desktop";
import { GemVoice } from "gemvoice-native";
import { HudPill } from "./HudPill";
import {
  flipPointer,
  hudOrigin,
  PANEL_BARS,
  type Point,
  pointerOrigin,
  pushLevel,
  type Screen,
  screenAt,
  silentWave,
  WAVE_BARS,
} from "./hudLayout";
import { status } from "./state";

/** The window is larger than the pill so its shadow has room. */
const SIZE = { width: 320, height: 56 };
/** Window gap inside the visible area's edge; with the 36 point pill centered in the window, the pill
 * sits 24 points above the Dock or below the menu bar, like Hex's HUD. */
const GAP = 14;
/** How often the pill catches up with the pointer, in milliseconds (about 30 frames a second). */
const FOLLOW_MS = 33;

/** Whether the pill should be on screen. */
export function hudVisible(): boolean {
  const s = status();
  if (s.hudPosition === "hidden") return false;
  if (s.phase === "error") return Boolean(s.error);
  return s.phase === "recording" || s.phase === "transcribing" || s.phase === "pasting";
}

/** Only changes when the pill appears or goes, not on every meter tick. */
const shown = computed(() => hudVisible());

/** The position setting, without the meter ticks. */
const mode = computed(() => status().hudPosition);

/** The pointer in top-left screen coordinates, or `null` when the platform does not tell. */
function pointer(): { x: number; y: number } | null {
  try {
    return flipPointer(GemVoice.pointerLocation(), displays());
  } catch {
    return null;
  }
}

/** Where the window goes for `position` with the pointer at `at`, on the display under it. */
function originFor(position: string, screens: Screen[], at: Point | null): Point {
  const screen = screenAt(screens, at);
  if (position === "pointer") return pointerOrigin(screen, at, SIZE, GAP);
  return hudOrigin(screen, SIZE, GAP, position === "top" ? "top" : "bottom");
}

/** Where the window opens: placed again each time the pill appears. */
const placement = computed(() => {
  shown();
  const screens = displays();
  const position = mode();
  return untracked(() => originFor(position, screens, pointer()));
});

/** The rolling input levels, oldest first: kept while recording or testing the microphone, for
 * Home's microphone panel (all of them) and the pill (the newest `WAVE_BARS`). Flat while idle. */
export const wave = signal<number[]>(silentWave(PANEL_BARS));

export function Hud() {
  const win = signal<WindowRef | null>(null);
  // In pointer mode the window keeps moving with the pointer while the pill is on screen.
  effect(() => {
    const ref = win();
    if (!ref || !shown() || mode() !== "pointer") return;
    const screens = untracked(displays);
    let last = "";
    const timer = setInterval(() => {
      const at = pointer();
      if (!at) return;
      const origin = pointerOrigin(screenAt(screens, at), at, SIZE, GAP);
      const key = `${origin.x},${origin.y}`;
      if (key === last) return;
      last = key;
      try {
        ref.setBounds({ origin });
      } catch {
        // The window closed between ticks; the next opening hands over a new ref.
      }
    }, FOLLOW_MS);
    return () => clearInterval(timer);
  });
  let listening = false;
  effect(() => {
    const s = status();
    const now = s.phase === "recording" || s.monitoring;
    if (now !== listening) wave.set(silentWave(PANEL_BARS));
    listening = now;
    if (now) wave.set(pushLevel(untracked(wave), s.level, PANEL_BARS));
  });

  return (
    <Window
      id="hud"
      kind="overlay"
      open={shown()}
      level="floating"
      workspaces="all"
      transparent
      shadow={false}
      focusable={false}
      activate={false}
      defaultSize={SIZE}
      defaultPosition={placement()}
      ref={(node: WindowRef) => win.set(node)}
    >
      <View class="flex-1 items-center justify-center">
        <HudPill phase={status().phase} wave={wave().slice(-WAVE_BARS)} elapsedMs={status().elapsedMs} error={status().error ?? null} />
      </View>
    </Window>
  );
}
