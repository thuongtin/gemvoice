// The floating HUD window: placed at the top or bottom of the display under the pointer, it shows
// `HudPill` and keeps the rolling waveform the pill draws while recording.

import { computed, effect, signal, untracked, View } from "nsh";
import { displays, Window } from "nsh/desktop";
import { GemVoice } from "gemvoice-native";
import { HudPill } from "./HudPill";
import { flipPointer, type HudEdge, hudOrigin, pushLevel, screenAt, silentWave } from "./hudLayout";
import { status } from "./state";

/** The window is larger than the pill so its shadow has room. */
const SIZE = { width: 360, height: 72 };
/** Window gap inside the visible area's edge; with the pill centered in the window, the pill sits
 * 24 points above the Dock or below the menu bar, like Hex's HUD. */
const GAP = 12;

/** Whether the pill should be on screen. */
export function hudVisible(): boolean {
  const s = status();
  if (s.hudPosition === "hidden") return false;
  if (s.phase === "error") return Boolean(s.error);
  return s.phase === "recording" || s.phase === "transcribing" || s.phase === "pasting";
}

/** Only changes when the pill appears or goes, not on every meter tick. */
const shown = computed(() => hudVisible());

/** The edge setting, without the meter ticks. */
const edge = computed<HudEdge>(() => (status().hudPosition === "top" ? "top" : "bottom"));

/** The pointer in top-left screen coordinates, or `null` when the platform does not tell. */
function pointer(): { x: number; y: number } | null {
  try {
    return flipPointer(GemVoice.pointerLocation(), displays());
  } catch {
    return null;
  }
}

/** Where the window opens: placed again each time the pill appears, on the display under the pointer. */
const placement = computed(() => {
  shown();
  const screens = displays();
  const side = edge();
  return untracked(() => hudOrigin(screenAt(screens, pointer()), SIZE, GAP, side));
});

export function Hud() {
  const wave = signal<number[]>(silentWave());
  let recording = false;
  effect(() => {
    const s = status();
    const now = s.phase === "recording";
    if (now && !recording) wave.set(silentWave());
    recording = now;
    if (now) wave.set(pushLevel(untracked(wave), s.level));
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
    >
      <View class="flex-1 items-center justify-center">
        <HudPill phase={status().phase} wave={wave()} elapsedMs={status().elapsedMs} error={status().error ?? null} />
      </View>
    </Window>
  );
}
