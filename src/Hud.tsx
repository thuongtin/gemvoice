// The floating recording pill: an overlay window at the bottom center of the primary display.

import { Text, View } from "nsh";
import { displays, Window } from "nsh/desktop";
import { clock, meterPercent } from "./format";
import { status } from "./state";

const WIDTH = 240;
const HEIGHT = 52;
const MARGIN = 72;

/** Where the pill sits: centered, `MARGIN` above the bottom of the primary display's visible area. */
export function hudPosition(): { x: number; y: number } {
  const all = displays();
  const screen = all.find((d) => d.primary) ?? all[0];
  if (!screen) return { x: 0, y: 0 };
  const area = screen.visibleBounds;
  return {
    x: Math.round(area.origin.x + (area.size.width - WIDTH) / 2),
    y: Math.round(area.origin.y + area.size.height - HEIGHT - MARGIN),
  };
}

/** Whether the pill should be on screen. */
export function hudVisible(): boolean {
  const s = status();
  return s.showHud && (s.phase === "recording" || s.phase === "transcribing" || s.phase === "pasting");
}

export function Hud() {
  return (
    <Window
      id="hud"
      kind="overlay"
      open={hudVisible()}
      level="floating"
      transparent
      defaultSize={{ width: WIDTH, height: HEIGHT }}
      defaultPosition={hudPosition()}
    >
      <View class="flex-1 items-center justify-center">
        <View class="h-11 flex-row items-center gap-3 rounded-full bg-zinc-900/90 px-4 shadow-lg">
          <View
            class={
              status().phase === "recording"
                ? "h-2.5 w-2.5 rounded-full bg-red-500 animate-pulse"
                : "h-2.5 w-2.5 rounded-full bg-violet-400 animate-pulse"
            }
          />
          {status().phase === "recording" ? (
            <>
              <Bars level={status().level} />
              <Text class="font-mono text-sm text-white">{clock(status().elapsedMs)}</Text>
            </>
          ) : (
            <Text class="text-sm text-white">{status().phase === "pasting" ? "Pasting..." : "Transcribing..."}</Text>
          )}
        </View>
      </View>
    </Window>
  );
}

const BAR_WEIGHTS = [0.45, 0.75, 1, 0.8, 0.55, 0.9, 0.65];

/** A small bar graph that follows the input level. */
function Bars(props: { level: number }) {
  return (
    <View class="h-6 flex-row items-center gap-0.5">
      {BAR_WEIGHTS.map((weight) => (
        <View
          class="w-1 rounded-full bg-white"
          style={{ height: Math.max(3, Math.round((meterPercent(props.level) / 100) * 22 * weight)) }}
        />
      ))}
    </View>
  );
}
