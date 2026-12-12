// The floating HUD window: placed at the top or bottom of the display under the pointer, or following
// the pointer itself; it shows `HudPill` and keeps the rolling waveform the pill draws while recording.

import { computed, effect, signal, untracked, View } from "nsh";
import { displays, Window, type WindowRef } from "nsh/desktop";
import { GemVoice } from "gemvoice-native";
import { HudPill } from "./HudPill";
import {
  flipPointer,
  hudOrigin,
  hudVisible,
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

/** Only changes when the pill appears or goes, not on every meter tick. */
const shown = computed(() => hudVisible(status()));

/** The position setting, without the meter ticks. */
const mode = computed(() => status().hudPosition);

/** The pointer in top-left screen coordinates, or `null` when the platform does not tell. */
function pointer(screens: Screen[]): { x: number; y: number } | null {
  try {
    return flipPointer(GemVoice.pointerLocation(), screens);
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

/** The rolling input levels, oldest first: kept while recording or testing the microphone, for
 * Home's microphone panel (all of them) and the pill (the newest `WAVE_BARS`). Flat while idle. */
export const wave = signal<number[]>(silentWave(PANEL_BARS));

export function Hud() {
  const win = signal<WindowRef | null>(null);
  // Windows: the shell must not take the topmost pill for a full-screen app.
  let markedNonRude = false;
  // Keep a single click-through NSPanel. hide() orders it out without
  // destroying its surface; show() does not focus or activate an overlay.
  effect(() => {
    const ref = win();
    if (!ref) return;
    if (!shown()) {
      ref.hide();
      return;
    }
    const screens = displays();
    const position = mode();
    const initial = originFor(position, screens, pointer(screens));
    ref.setBounds({ origin: initial, animated: false });
    ref.show();
    if (!markedNonRude) {
      markedNonRude = true;
      GemVoice.hudReady();
    }
    if (position !== "pointer") return;
    let last = initial;
    const timer = setInterval(() => {
      const at = pointer(screens);
      if (!at) return;
      const origin = originFor(position, screens, at);
      if (origin.x === last.x && origin.y === last.y) return;
      last = origin;
      ref.setBounds({ origin, animated: false });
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
      title="GemVoice HUD"
      kind="overlay"
      level="floating"
      workspaces="all"
      transparent
      shadow={false}
      focusable={false}
      activate={false}
      defaultSize={SIZE}
      ref={(node: WindowRef) => win.set(node)}
    >
      <View class="flex-1 items-center justify-center">
        {/* Keep the resting pill painted while ordered out. The native
            first frame needs neither a JS layout pass nor an animation. */}
        <HudPill
          phase={shown() ? status().phase : "recording"}
          ready={shown() && status().device != null}
          wave={shown() ? wave().slice(-WAVE_BARS) : silentWave()}
          elapsedMs={shown() ? status().elapsedMs : 0}
          error={status().error ?? null}
        />
      </View>
    </Window>
  );
}
