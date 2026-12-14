// A throwaway app that draws `HudPill` through a Live dictation with made-up words, one step per press
// of "Next": for HudPill.test.tsx and for screenshots in the `work` VM (`nsh run src/HudPillPreview.tsx`).

import { mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { HudPill, type HudPillProps } from "./HudPill";
import { silentWave } from "./hudLayout";

const FIRST = "Xin chào team, hôm nay mình ";
const LONG = `${FIRST}review pull request rồi deploy lên production, sau đó họp về API mới`;
const BASE: HudPillProps = {
  phase: "recording",
  ready: true,
  wave: silentWave().map((_, i) => 0.3 + 0.4 * Math.abs(Math.sin(i / 2))),
  elapsedMs: 3400,
  error: null,
  liveText: "",
  liveCommitted: 0,
};

/** The steps, in order: silence, the first words, a long line, the release, the paste. */
export const STEPS: HudPillProps[] = [
  BASE,
  { ...BASE, liveText: `${FIRST}review`, liveCommitted: Array.from(FIRST).length },
  { ...BASE, liveText: LONG, liveCommitted: Array.from(LONG).length - "họp về API mới".length },
  { ...BASE, phase: "transcribing", liveText: LONG, liveCommitted: Array.from(LONG).length },
  { ...BASE, phase: "pasting" },
];

function Preview() {
  const step = signal(0);
  const now = () => STEPS[step()];
  return (
    <View class="flex-1 items-center justify-center gap-6 bg-ground">
      <View class="h-16 w-[460px] items-center justify-center">
        <HudPill
          phase={now().phase}
          ready={now().ready}
          wave={now().wave}
          elapsedMs={now().elapsedMs}
          error={now().error}
          liveText={now().liveText}
          liveCommitted={now().liveCommitted}
        />
      </View>
      <Button onPress={() => step.set((step() + 1) % STEPS.length)} class="rounded-lg bg-pick px-4 py-2">
        <Text class="text-sm text-ink">Next</Text>
      </Button>
    </View>
  );
}

mount(Preview);
