// A throwaway app that draws `HudPill` through a Live dictation with made-up words, one step per press
// of "Next" ("Slow" plays the motion ten times slower): for HudPill.test.tsx and for screenshots in the
// `work` VM (`nsh run src/HudPillPreview.tsx`).

import { mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { HudPill, type HudPillProps } from "./HudPill";
import { HUD_SIZE, silentWave } from "./hudLayout";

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
];

function Preview() {
  const step = signal(0);
  const slow = signal(false);
  const now = () => STEPS[step()];
  return (
    <View class="flex-1 items-center justify-center gap-6 bg-ground">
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
          timeScale={slow() ? 0.1 : 1}
        />
      </View>
      <View class="flex-row gap-3">
        <Button onPress={() => step.set((step() + 1) % STEPS.length)} class="rounded-lg bg-pick px-4 py-2">
          <Text class="text-sm text-ink">Next</Text>
        </Button>
        <Button onPress={() => slow.set(!slow())} class="rounded-lg bg-pick px-4 py-2">
          <Text class="text-sm text-ink">{slow() ? "Normal" : "Slow"}</Text>
        </Button>
      </View>
    </View>
  );
}

mount(Preview);
