// The floating HUD window: placed at the top or bottom of the display under the pointer, or following
// the pointer itself; it shows `HudPill` and keeps the rolling waveform the pill draws while recording.

import { computed, effect, reduceMotion, signal, untracked, View } from "nsh";
import { displays, Window, type WindowRef } from "nsh/desktop";
import { GemVoice } from "gemvoice-native";
import { HudPill, type HudPillProps } from "./HudPill";
import {
  flipPointer,
  HUD_GAP,
  HUD_SIZE,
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
import { EXIT_MS } from "./hudMotion";
import { prefs, status } from "./state";

/** How often the pill catches up with the pointer, in milliseconds (about 30 frames a second). */
const FOLLOW_MS = 33;

/** Only changes when the pill appears or goes, not on every meter tick. */
const shown = computed(() => hudVisible(status()));

/** What the pill draws, without its stage. */
type PillView = Omit<HudPillProps, "stage" | "timeScale">;

/** The pill while ordered out: a Live circle or a Batch waveform, as the setting says, so the native
 * first frame of the next press needs neither a JS layout pass nor an animation. */
function restingView(): PillView {
  return {
    phase: "recording",
    ready: false,
    wave: silentWave(),
    elapsedMs: 0,
    error: null,
    live: prefs()?.dictationMode !== "batch",
    liveText: "",
    liveCommitted: 0,
  };
}

/** The pill for the engine's current status. */
function currentView(): PillView {
  const s = status();
  return {
    phase: s.phase,
    ready: s.device != null,
    wave: wave().slice(-WAVE_BARS),
    elapsedMs: s.elapsedMs,
    error: s.error ?? null,
    live: s.live,
    liveText: s.live ? s.liveText : "",
    liveCommitted: s.liveCommitted,
  };
}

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
  if (position === "pointer") return pointerOrigin(screen, at, HUD_SIZE, HUD_GAP);
  return hudOrigin(screen, HUD_SIZE, HUD_GAP, position === "top" ? "top" : "bottom");
}

/** The rolling input levels, oldest first: kept while recording or testing the microphone, for
 * Home's microphone panel (all of them) and the pill (the newest `WAVE_BARS`). Flat while idle. */
export const wave = signal<number[]>(silentWave(PANEL_BARS));

export function Hud() {
  const win = signal<WindowRef | null>(null);
  // Windows: the shell must not take the topmost pill for a full-screen app.
  let markedNonRude = false;
  // The last view shown, kept on the pill while it folds away after the paste (or an error); the
  // panel is ordered out once it has, and the pill rests.
  let lastView: PillView | null = null;
  let wasShown = false;
  const leaving = signal<PillView | null>(null);
  effect(() => {
    if (shown()) lastView = currentView();
  });
  // Keep a single click-through NSPanel. hide() orders it out without
  // destroying its surface; show() does not focus or activate an overlay.
  effect(() => {
    const ref = win();
    if (!ref) return;
    if (!shown()) {
      const from = wasShown ? lastView : null;
      wasShown = false;
      if (!from || untracked(reduceMotion)) {
        leaving.set(null);
        ref.hide();
        return;
      }
      leaving.set(from);
      const timer = setTimeout(() => {
        ref.hide();
        leaving.set(null);
      }, EXIT_MS + 40);
      return () => clearTimeout(timer);
    }
    leaving.set(null);
    wasShown = true;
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

  const view = computed(() => leaving() ?? (shown() ? currentView() : restingView()));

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
      defaultSize={HUD_SIZE}
      ref={(node: WindowRef) => win.set(node)}
    >
      <View class="flex-1 items-center justify-center">
        {/* Keep the resting pill painted while ordered out. */}
        <HudPill
          phase={view().phase}
          ready={view().ready}
          wave={view().wave}
          elapsedMs={view().elapsedMs}
          error={view().error}
          live={view().live}
          liveText={view().liveText}
          liveCommitted={view().liveCommitted}
          stage={leaving() ? "leaving" : shown() ? "on" : "rest"}
        />
      </View>
    </Window>
  );
}
