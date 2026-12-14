// The HUD's pill, in the Quiet Graphite look: a live teal waveform while recording (or, in Live mode,
// the words as they are heard, sliding left), a spinner while the transcript is on its way, a check while
// pasting and short failure notices. It takes plain props (no native calls), so previews and tests can draw it.

import { Text, View } from "nsh";
import { clock } from "./format";
import { barHeight, barOpacity, liveLine, processingHeight, WAVE_BARS } from "./hudLayout";
import { ICONS } from "./icons";
import { Icon } from "./ui";

/** What the pill shows. */
export interface HudPillProps {
  /** The engine's phase (`recording`, `transcribing`, `pasting`, `error`). */
  phase: string;
  /** The requested stream has started. */
  ready: boolean;
  /** Recent levels (0..1), oldest first. */
  wave: number[];
  elapsedMs: number;
  error: string | null;
  /** The live transcript so far (Live mode), committed words first; empty before the first word. */
  liveText: string;
  /** How many characters (code points) at the start of `liveText` are committed. */
  liveCommitted: number;
}

export function HudPill(props: HudPillProps) {
  return (
    <View
      class={`h-9 flex-row items-center gap-2 rounded-full border bg-hud px-3 ${
        props.phase === "error" ? "border-amber-line" : words(props) ? "border-gem/30" : "border-pick"
      }`}
      style={{
        boxShadow: [
          { x: 0, y: 4, blur: 10, color: "#00000066" },
          // A faint teal glow while words come in.
          { x: 0, y: 0, blur: 12, color: words(props) ? "#3CC8B426" : "#00000000" },
        ],
      }}
    >
      {props.phase === "error" ? <Failure text={props.error ?? ""} /> : <Live {...props} />}
    </View>
  );
}

/** Live words are on the pill: recording or transcribing with some text heard. */
function words(props: HudPillProps): boolean {
  return (props.phase === "recording" || props.phase === "transcribing") && props.liveText.trim() !== "";
}

/** Recording, transcribing or pasting. */
function Live(props: HudPillProps) {
  const recording = () => props.phase === "recording";
  return (
    <>
      {words(props) ? (
        <>
          {recording() ? <RecordingDot /> : <Spinner />}
          <Words text={props.liveText} committed={props.liveCommitted} />
        </>
      ) : props.phase === "pasting" ? (
        <>
          <View class="h-4 w-4 items-center justify-center rounded-full bg-gem">
            <Icon src={ICONS.check} size={10} />
          </View>
          <Text class="text-xs font-medium text-ink">Pasting</Text>
        </>
      ) : (
        <>
          {recording() ? (
            props.ready ? <RecordingDot /> : <View class="h-3.5 w-3.5 rounded-full border-2 border-ink-3" />
          ) : <Spinner />}
          {recording() ? <Waveform levels={props.wave} /> : <Shimmer />}
          {recording() ? (
            <Text class="w-8 text-right font-mono text-xs text-ink">{clock(props.elapsedMs)}</Text>
          ) : (
            <Text class="text-xs font-medium text-ink">Transcribing</Text>
          )}
        </>
      )}
    </>
  );
}

/** The newest words on one right-aligned line: the running guess bold and bright, committed words in
 * softer inks, older words leaving on the left under a fade into the pill. The text keeps its place
 * from recording to transcribing, so the pill does not flicker when the key is released. */
function Words(props: { text: string; committed: number }) {
  const line = () => liveLine(props.text, props.committed);
  return (
    <View class="max-w-[352px] flex-row justify-end overflow-hidden">
      <Text
        class="line-clamp-1 text-[13px] text-ink-2"
        style={{ textOverflow: "ellipsis-start" }}
      >
        {line().older}
        <Text class="text-ink-soft">{line().recent}</Text>
        <Text class="font-semibold text-ink">{line().interim}</Text>
      </Text>
      {line().clipped ? (
        <View
          class="absolute bottom-0 left-0 top-0 w-10"
          style={{ backgroundImage: "linear-gradient(to right, #1C1D21, #1C1D2100)" }}
        />
      ) : null}
    </View>
  );
}

/** A red dot in a soft ring, with a ring spreading out of it. */
function RecordingDot() {
  return (
    <View class="h-3.5 w-3.5 items-center justify-center rounded-full bg-rec/20">
      <View class="absolute h-2 w-2 rounded-full bg-rec/60 animate-ping" />
      <View class="h-2 w-2 rounded-full bg-rec" />
    </View>
  );
}

/** A small turning ring. */
function Spinner() {
  return (
    <View
      class="h-3.5 w-3.5 rounded-full border-2 border-pick"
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
    <View class="h-[18px] flex-row items-center gap-0.5">
      {props.levels.map((level, index) => (
        <View
          class="w-0.5 rounded-full bg-gem"
          style={{
            height: barHeight(level, index),
            opacity: barOpacity(index),
          }}
        />
      ))}
    </View>
  );
}

/** The bars at rest, with a glow running through them while waiting. */
function Shimmer() {
  return (
    <View class="h-[18px] flex-row items-center gap-0.5">
      {Array.from({ length: WAVE_BARS }, (_, index) => (
        <View
          class="w-0.5 rounded-full bg-gem/70"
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
      <Icon src={ICONS.warn} size={14} />
      <Text class="max-w-[220px] line-clamp-1 text-xs font-medium text-amber-ink">
        {props.text}
      </Text>
    </>
  );
}
