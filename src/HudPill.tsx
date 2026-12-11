// The HUD's pill: a live waveform while recording, a shimmer while the transcript is on its way,
// and short failure notices. It takes plain props (no native calls), so previews and tests can draw it.

import { Text, View } from "nsh";
import { clock } from "./format";
import { barHeight, barOpacity, processingHeight, WAVE_BARS } from "./hudLayout";

const RED = "#f43f5e";
const VIOLET = "#a78bfa";

/** What the pill shows. */
export interface HudPillProps {
  /** The engine's phase (`recording`, `transcribing`, `pasting`, `error`). */
  phase: string;
  /** Recent levels (0..1), oldest first. */
  wave: number[];
  elapsedMs: number;
  error: string | null;
}

export function HudPill(props: HudPillProps) {
  return (
    <View
      class="h-12 flex-row items-center gap-3 rounded-full border border-white/10 bg-zinc-950/90 px-4"
      style={{ boxShadow: [{ x: 0, y: 6, blur: 18, color: "#00000059" }] }}
    >
      {props.phase === "error" ? <Failure text={props.error ?? ""} /> : <Live {...props} />}
    </View>
  );
}

/** Recording, transcribing or pasting. */
function Live(props: HudPillProps) {
  const recording = () => props.phase === "recording";
  return (
    <>
      {recording() ? <RecordingDot /> : <Spinner />}
      {recording() ? <Waveform levels={props.wave} /> : <Shimmer />}
      {recording() ? (
        <Text class="w-10 text-right font-mono text-sm text-white/90">{clock(props.elapsedMs)}</Text>
      ) : (
        <Text class="text-sm font-medium text-white/90">{props.phase === "pasting" ? "Pasting" : "Transcribing"}</Text>
      )}
    </>
  );
}

/** A red dot with a ring spreading out of it. */
function RecordingDot() {
  return (
    <View class="h-3 w-3 items-center justify-center">
      <View class="absolute h-3 w-3 rounded-full animate-ping" style={{ backgroundColor: RED, opacity: 0.6 }} />
      <View class="h-2.5 w-2.5 rounded-full" style={{ backgroundColor: RED }} />
    </View>
  );
}

/** A small turning ring. */
function Spinner() {
  return (
    <View
      class="h-3.5 w-3.5 rounded-full border-2"
      style={{
        borderColor: "rgba(167, 139, 250, 0.25)",
        borderTopColor: VIOLET,
        animationName: "spin",
        animationDuration: 800,
        animationTimingFunction: "linear",
        animationIterationCount: "infinite",
      }}
    />
  );
}

/** The live waveform: the newest level on the right. */
function Waveform(props: { levels: number[] }) {
  return (
    <View class="h-7 flex-row items-center gap-0.5">
      {props.levels.map((level, index) => (
        <View
          class="w-[3px] rounded-full bg-white"
          style={{
            height: barHeight(level, index),
            opacity: barOpacity(index),
            transitionProperty: "height",
            transitionDuration: 70,
            transitionTimingFunction: "ease-out",
          }}
        />
      ))}
    </View>
  );
}

/** The bars at rest, with a glow running through them while waiting. */
function Shimmer() {
  return (
    <View class="h-7 flex-row items-center gap-0.5">
      {Array.from({ length: WAVE_BARS }, (_, index) => (
        <View
          class="w-[3px] rounded-full"
          style={{
            height: processingHeight(index),
            backgroundColor: VIOLET,
            animationName: "pulse",
            animationDuration: 1100,
            animationDelay: index * 45,
            animationIterationCount: "infinite",
          }}
        />
      ))}
    </View>
  );
}

/** A failure notice, shown until the engine goes back to idle. */
function Failure(props: { text: string }) {
  return (
    <>
      <View class="h-5 w-5 items-center justify-center rounded-full" style={{ backgroundColor: RED }}>
        <Text class="text-xs font-bold text-white">!</Text>
      </View>
      <Text class="max-w-[290px] line-clamp-1 text-sm text-white/90">
        {props.text}
      </Text>
    </>
  );
}
