// The floating HUD window: placed at the top or bottom of the display under the pointer, or following
// the pointer itself; it shows `HudPill` and keeps the rolling waveform the pill draws while recording.

import { cleanup, computed, effect, reduceMotion, signal, untracked, View } from "nsh";
import { displays, Window, type WindowRef } from "nsh/desktop";
import { GemVoice, type HudFeedback } from "gemvoice-native";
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
import { HudPresence, pasteConfirmed, VoiceEnvelope } from "./hudMotion";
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
    live: prefs()?.dictationMode === "live" && (!prefs()?.tinyAsr || !!prefs()?.tinyLanguage),
    liveText: "",
    liveCommitted: 0,
  };
}

/** The pill for the engine's current status. */
function currentView(feedback: HudFeedback): PillView {
  const s = status();
  return {
    phase: s.phase,
    ready: feedback.ready,
    wave: wave().slice(-WAVE_BARS),
    elapsedMs: s.elapsedMs,
    error: s.error ?? null,
    live: s.live,
    liveText: s.live ? feedback.text : "",
    liveCommitted: feedback.committed,
  };
}

/** The position setting, without the meter ticks. */
const mode = computed(() => status().hudPosition);
const immediateHide = computed(() => status().phase === "cancelling" || mode() === "hidden");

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
  const readFeedback = signal<{ read: () => HudFeedback } | null>(null);
  const feedback = () => readFeedback()?.read() ?? { ready: false, generation: 0, text: "", committed: 0 };
  const generation = computed(() => feedback().generation);
  GemVoice.hudFeedback().then((read) => readFeedback.set({ read })).catch(() => {});

  // Windows: the shell must not take the topmost pill for a full-screen app.
  let markedNonRude = false;
  // The last view shown, kept on the pill while it plays its way out after the dictation (the paste
  // confirmation, or the fold); the panel is ordered out once it has, and the pill rests.
  let lastView: PillView | null = null;
  let wasShown = false;
  let orderedIn = false;
  let last: Point | null = null;
  const leaving = signal<PillView | null>(null);
  const done = signal(false);
  const presence = new HudPresence(
    { set: (callback, ms) => setTimeout(callback, ms), clear: (id) => clearTimeout(id as ReturnType<typeof setTimeout>) },
    () => {
      if (!GemVoice.hideHud()) win()?.hide();
      orderedIn = false;
      last = null;
      leaving.set(null);
      done.set(false);
    },
  );
  cleanup(() => presence.cancel());
  effect(() => {
    if (shown()) lastView = currentView(feedback());
  });
  // Keep a single click-through NSPanel. hide() orders it out without
  // destroying its surface; show() does not focus or activate an overlay.
  effect(() => {
    const ref = win();
    if (!ref) return;
    if (!shown()) {
      if (immediateHide()) {
        wasShown = false;
        presence.rest();
        return;
      }
      const from = wasShown ? lastView : null;
      wasShown = false;
      if (!from) {
        presence.rest();
        return;
      }
      const confirmed = pasteConfirmed(untracked(status));
      done.set(confirmed);
      leaving.set(from);
      presence.leave(confirmed, untracked(reduceMotion));
      return;
    }
    // A new dictation cuts the last one's way out, timer and all.
    presence.show();
    done.set(false);
    leaving.set(null);
    wasShown = true;
    const position = mode();
    generation();
    const place = (pointerTick: boolean) => {
      if (GemVoice.placeHud(pointerTick)) return;
      const screens = displays();
      const at = pointer(screens);
      if (pointerTick && !at) return;
      const origin = originFor(position, screens, at);
      if (origin.x !== last?.x || origin.y !== last?.y) {
        ref.setBounds({ origin, animated: false });
        last = origin;
      }
      if (!orderedIn) {
        ref.show();
        orderedIn = true;
        if (!markedNonRude) {
          markedNonRude = true;
          GemVoice.hudReady();
        }
      }
    };
    place(false);
    if (position !== "pointer") return;
    const timer = setInterval(() => place(true), FOLLOW_MS);
    return () => clearInterval(timer);
  });
  let listening = false;
  // The level the pill and the microphone panel draw: fast attack, smooth release, a kick on a rise.
  // It only runs on the engine's meter ticks, which exist only while recording or testing the microphone.
  const voice = new VoiceEnvelope();
  let lastTick = 0;
  effect(() => {
    const s = status();
    const now = (s.phase === "recording" || s.monitoring) && feedback().ready;
    if (now !== listening) {
      wave.set(silentWave(PANEL_BARS));
      voice.reset();
      lastTick = 0;
    }
    listening = now;
    if (!now) return;
    const at = Date.now();
    const level = voice.step(s.level, lastTick === 0 ? 0 : at - lastTick, untracked(reduceMotion));
    lastTick = at;
    wave.set(pushLevel(untracked(wave), level, PANEL_BARS));
  });

  const view = computed(() => leaving() ?? (shown() ? currentView(feedback()) : restingView()));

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
          done={done()}
        />
      </View>
    </Window>
  );
}
