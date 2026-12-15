// A throwaway app that draws `HudPill` through a Live dictation with made-up words, one step per press
// of "Next" ("Slow" plays the motion ten times slower): for HudPill.test.tsx and for screenshots in the
// `work` VM (`nsh run src/HudPillPreview.tsx`). "Stream" plays a Live dictation as the live model sends
// it (a short wait, then 2 to 5 words every 200 to 350 ms) and "Hide" orders the pill out; the counter
// shows the pill's animation frames per second, to measure them. "Paste" releases the key on what shows:
// the last words arrive (Finalizing), the text is pasted and the pill confirms with a check on its way
// out, timed by `HudPresence` as in Hud.tsx; "Stream" during that starts a new dictation at once.

import { cleanup, mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { HudPill, type HudPillProps } from "./HudPill";
import { HUD_SIZE, silentWave } from "./hudLayout";
import { HudPresence } from "./hudMotion";

const FIRST = "Xin chào cả nhà, ";
const MID = `${FIRST}hôm nay mình review`;
const LONG = `${MID} xong pull request, chiều nay đội ngũ sẽ họp về những tính năng tiếng Việt mới`;
const chars = (text: string) => Array.from(text).length;
const BASE: HudPillProps = {
  phase: "recording",
  ready: true,
  wave: silentWave().map((_, i) => 0.3 + 0.4 * Math.abs(Math.sin(i / 2))),
  elapsedMs: 3400,
  error: null,
  live: true,
  liveText: "",
  liveCommitted: 0,
  stage: "on",
};

/** The steps, in order: the waiting circle, the first words, a longer line, one that slides, the
 * release, the paste, then Batch mode's waveform and a failure. */
export const STEPS: HudPillProps[] = [
  BASE,
  { ...BASE, liveText: "Xin chào", liveCommitted: 0 },
  { ...BASE, liveText: MID, liveCommitted: chars(FIRST) },
  { ...BASE, liveText: LONG, liveCommitted: chars(LONG) - chars("tiếng Việt mới") },
  { ...BASE, phase: "transcribing", liveText: LONG, liveCommitted: chars(LONG) },
  { ...BASE, phase: "pasting", liveText: LONG, liveCommitted: chars(LONG) },
  { ...BASE, live: false },
  { ...BASE, phase: "error", error: "No microphone input" },
  // Hold both waits for deterministic checks even on a busy headless host.
  { ...BASE, live: false, phase: "transcribing" },
  { ...BASE, live: false, phase: "pasting" },
];

/** The streamed dictation, in the chunks the live model sends. */
const CHUNKS = [
  "Xin chào",
  "cả nhà, hôm nay",
  "mình review xong",
  "pull request, chiều",
  "nay đội ngũ sẽ họp",
  "về những tính năng",
  "tiếng Việt mới và",
  "cách đo khung hình",
  "của HUD trên máy thật.",
];
/** The wait for the stream before the first words, in milliseconds. */
const FIRST_WORDS_MS = 1200;
/** How long the last words take after the release, then the paste, in milliseconds. */
const FINALIZE_MS = 700;
const PASTE_MS = 30;

function Preview() {
  const step = signal(0);
  const slow = signal(false);
  const light = signal(false);
  const streamed = signal<HudPillProps | null>(null);
  const hidden = signal(false);
  const fps = signal(0);
  /** The released dictation, on its way out. */
  const ending = signal<HudPillProps | null>(null);
  const done = signal(false);
  let frames = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const counter = setInterval(() => {
    fps.set(frames);
    frames = 0;
  }, 1000);
  cleanup(() => {
    clearInterval(counter);
    if (timer !== undefined) clearTimeout(timer);
  });
  const scale = () => (slow() ? 10 : 1);
  const presence = new HudPresence(
    {
      set: (callback, ms) => setTimeout(callback, ms * scale()),
      clear: (id) => clearTimeout(id as ReturnType<typeof setTimeout>),
    },
    () => {
      ending.set(null);
      done.set(false);
      hidden.set(true);
    },
  );
  cleanup(() => presence.cancel());
  /** Drops any way out still playing: a new dictation starts. */
  const cut = () => {
    presence.show();
    done.set(false);
    ending.set(null);
  };

  /** Releases the key on what shows: Finalizing, the paste, then the confirmation and hidden. */
  const paste = () => {
    if (hidden() || ending()) return;
    if (timer !== undefined) clearTimeout(timer);
    const shown = now();
    const last: HudPillProps = { ...shown, phase: "transcribing", liveCommitted: chars(shown.liveText) };
    streamed.set(null);
    presence.show();
    ending.set(last);
    timer = setTimeout(() => {
      ending.set({ ...last, phase: "pasting" });
      timer = setTimeout(() => {
        timer = undefined;
        done.set(true);
        ending.set({ ...last, phase: "pasting", stage: "leaving" });
        presence.leave(true, false);
      }, PASTE_MS * scale());
    }, FINALIZE_MS * scale());
  };

  /** Plays the dictation chunk by chunk, each committing the one before, at the live model's pace. */
  const stream = () => {
    if (timer !== undefined) clearTimeout(timer);
    if (streamed()) {
      timer = undefined;
      streamed.set(null);
      return;
    }
    cut();
    hidden.set(false);
    streamed.set({ ...BASE, ready: false });
    let index = 0;
    let text = "";
    const send = () => {
      const committed = chars(text);
      text = text ? `${text} ${CHUNKS[index]}` : CHUNKS[index];
      streamed.set({ ...BASE, liveText: text, liveCommitted: committed });
      index = (index + 1) % CHUNKS.length;
      if (index === 0) text = "";
      timer = setTimeout(send, (200 + ((index * 53) % 150)) * scale());
    };
    timer = setTimeout(send, FIRST_WORDS_MS * scale());
  };
  const now = (): HudPillProps => {
    const shown = ending() ?? streamed() ?? STEPS[step()];
    return hidden() ? { ...shown, stage: "rest" } : shown;
  };
  return (
    <View
      class="flex-1 items-center justify-center gap-6 bg-ground"
      style={light() ? { backgroundColor: "#F2F2F4" } : undefined}
    >
      <View style={{ width: HUD_SIZE.width, height: HUD_SIZE.height }}>
        <HudPill
          phase={now().phase}
          ready={now().ready}
          wave={now().wave}
          elapsedMs={now().elapsedMs}
          error={now().error}
          live={now().live}
          liveText={now().liveText}
          liveCommitted={now().liveCommitted}
          stage={now().stage}
          done={done()}
          timeScale={slow() ? 0.1 : 1}
          onFrame={() => frames++}
        />
      </View>
      <Text class="font-mono text-xs text-ink">{`${fps()} fps`}</Text>
      <View class="flex-row gap-3">
        <Button onPress={() => step.set((step() + 1) % STEPS.length)} class="rounded-lg bg-pick px-4 py-2">
          <Text class="text-sm text-ink">Next</Text>
        </Button>
        <Button onPress={() => slow.set(!slow())} class="rounded-lg bg-pick px-4 py-2">
          <Text class="text-sm text-ink">{slow() ? "Normal" : "Slow"}</Text>
        </Button>
        <Button onPress={stream} class="rounded-lg bg-pick px-4 py-2">
          <Text class="text-sm text-ink">{streamed() ? "Stop" : "Stream"}</Text>
        </Button>
        <Button onPress={paste} class="rounded-lg bg-pick px-4 py-2">
          <Text class="text-sm text-ink">Paste</Text>
        </Button>
        <Button onPress={() => light.set(!light())} class="rounded-lg bg-pick px-4 py-2">
          <Text class="text-sm text-ink">{light() ? "Dark" : "Light"}</Text>
        </Button>
        <Button
          onPress={() => {
            cut();
            hidden.set(!hidden());
          }}
          class="rounded-lg bg-pick px-4 py-2"
        >
          <Text class="text-sm text-ink">{hidden() ? "Show" : "Hide"}</Text>
        </Button>
      </View>
    </View>
  );
}

mount(Preview);
