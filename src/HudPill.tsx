// The HUD's pill, in the Quiet Graphite look: a live teal waveform while recording, a spinner while the
// transcript is on its way, a check while pasting and short failure notices. It takes plain props (no native calls), so previews and tests can draw it.

import { Text, View } from "nsh";
import { clock } from "./format";
import { barHeight, barOpacity, processingHeight, WAVE_BARS } from "./hudLayout";
import { ICONS } from "./icons";
import { Icon } from "./ui";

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
      class={`h-12 flex-row items-center gap-3 rounded-full border bg-hud px-[18px] ${
        props.phase === "error" ? "border-amber-line" : "border-pick"
      }`}
      style={{ boxShadow: [{ x: 0, y: 6, blur: 14, color: "#00000073" }] }}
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
      {props.phase === "pasting" ? (
        <>
          <View class="h-[22px] w-[22px] items-center justify-center rounded-full bg-gem">
            <Icon src={ICONS.check} />
          </View>
          <Text class="text-sm font-medium text-ink">Pasting</Text>
        </>
      ) : (
        <>
          {recording() ? <RecordingDot /> : <Spinner />}
          {recording() ? <Waveform levels={props.wave} /> : <Shimmer />}
          {recording() ? (
            <Text class="w-10 text-right font-mono text-sm text-ink">{clock(props.elapsedMs)}</Text>
          ) : (
            <Text class="text-sm font-medium text-ink">Transcribing</Text>
          )}
        </>
      )}
    </>
  );
}

/** A red dot in a soft ring, with a ring spreading out of it. */
function RecordingDot() {
  return (
    <View class="h-[18px] w-[18px] items-center justify-center rounded-full bg-rec/20">
      <View class="absolute h-2.5 w-2.5 rounded-full bg-rec/60 animate-ping" />
      <View class="h-2.5 w-2.5 rounded-full bg-rec" />
    </View>
  );
}

/** A small turning ring. */
function Spinner() {
  return (
    <View
      class="h-[18px] w-[18px] rounded-full border-[3px] border-pick"
      style={{
        borderTopColor: "#3CC8B4",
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
          class="w-[3px] rounded-full bg-gem"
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
          class="w-[3px] rounded-full bg-gem/70"
          style={{
            height: processingHeight(index),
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
      <Icon src={ICONS.warn} />
      <Text class="max-w-[290px] line-clamp-1 text-sm font-medium text-amber-ink">
        {props.text}
      </Text>
    </>
  );
}
