// The HUD's pill, in the Quiet Graphite look with a teal right cap: a small breathing circle when a Live
// dictation starts, widening around its center as words slide in from the right edge, then sliding the
// line left under a fade; a waveform in Batch mode; a check while pasting and short failure notices in
// amber. It takes plain props (no native calls), so previews and tests can draw it. Motion lives in
// `hudMotion.ts`; a frame loop runs only while something moves.

import {
  Canvas,
  type CanvasRenderingContext2D,
  cleanup,
  effect,
  OffscreenCanvas,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
} from "nsh";
import { clock } from "./format";
import { barHeight, barOpacity, HUD_SIZE, processingHeight, WAVE_BARS } from "./hudLayout";
import {
  EXIT_MS,
  exitEase,
  FrameLoop,
  glowAt,
  inkRuns,
  LiveMotion,
  type Measure,
  PILL_HEIGHT,
  PILL_PAD,
  shownRtl,
  TEXT_SIZE,
  WidthSpring,
} from "./hudMotion";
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
  /** This dictation streams to the live model: words, not a waveform. */
  live: boolean;
  /** The live transcript so far (Live mode), committed words first; empty before the first word. */
  liveText: string;
  /** How many characters (code points) at the start of `liveText` are committed. */
  liveCommitted: number;
  /** `on` while shown, `leaving` while it folds away, `rest` while ordered out (drawn still, ready for
   * the next press). */
  stage: "on" | "leaving" | "rest";
  /** Slows the motion down (previews only, to look at it frame by frame). */
  timeScale?: number;
}

const CX = HUD_SIZE.width / 2;
const CY = HUD_SIZE.height / 2;
const RADIUS = PILL_HEIGHT / 2;
/** Batch mode's waveform and clock, plus padding. */
const WAVE_WIDTH = WAVE_BARS * 2 + (WAVE_BARS - 1) * 2;
const SIDE = 14;

type Rgb = [number, number, number];
const TEAL: Rgb = [60, 200, 180];
const TEAL_HI: Rgb = [94, 234, 212];
const AMBER: Rgb = [245, 158, 11];
const AMBER_HI: Rgb = [251, 191, 36];

const rgba = (c: Rgb, a: number) => `rgba(${c[0]}, ${c[1]}, ${c[2]}, ${Math.round(Math.min(1, Math.max(0, a)) * 1000) / 1000})`;
const mix = (a: number, b: number, t: number) => a + (b - a) * t;
const mixRgba = (c1: Rgb, a1: number, c2: Rgb, a2: number, t: number) =>
  rgba([mix(c1[0], c2[0], t), mix(c1[1], c2[1], t), mix(c1[2], c2[2], t)], mix(a1, a2, t));

/** The system font's widths, from the platform's text engine (CoreText on macOS). */
let measuring: CanvasRenderingContext2D | null | undefined;
const widths = new Map<string, number>();
export const measure: Measure = (text, weight, size = TEXT_SIZE) => {
  if (text === "") return 0;
  const key = `${weight}|${size}|${text}`;
  const known = widths.get(key);
  if (known !== undefined) return known;
  if (measuring === undefined) {
    try {
      measuring = new OffscreenCanvas(1, 1).getContext("2d");
    } catch {
      measuring = null;
    }
  }
  let width = Array.from(text).length * size * 0.55;
  if (measuring) {
    measuring.font = `${weight} ${size}px system-ui`;
    width = measuring.measureText(text).width;
  }
  if (widths.size > 4000) widths.clear();
  widths.set(key, width);
  return width;
};

export function HudPill(props: HudPillProps) {
  const still = () => reduceMotion();
  const line = new LiveMotion(measure, untracked(still));
  const shell = new WidthSpring(PILL_HEIGHT);
  const frame = signal(0);
  let now = 0;
  let exitFrom: number | undefined;

  /** Live words lead the pill: recording in Live mode, or words kept through the release. */
  const followsLine = () =>
    props.phase !== "error" &&
    props.live &&
    (props.phase === "recording" || !line.empty());

  /** The pill's width when it is not following the line. */
  const restingWidth = (): number => {
    if (props.phase === "error") return Math.min(220, measure(props.error ?? "", 500, 12)) + 14 + 8 + 2 * SIDE;
    if (props.phase === "pasting") return 16 + 8 + measure("Pasting", 500, 12) + 2 * SIDE;
    if (props.phase === "transcribing") return WAVE_WIDTH + 8 + measure("Transcribing", 500, 12) + 2 * SIDE;
    return WAVE_WIDTH + 8 + 32 + 2 * SIDE;
  };

  const loop = new FrameLoop((dtMs, time) => {
    const dt = dtMs * (props.timeScale ?? 1);
    now += dt;
    const moving = line.step(dt);
    let folding = false;
    if (followsLine()) shell.jump(line.width());
    else folding = shell.step(restingWidth(), dt);
    const leaving = props.stage === "leaving" && exitFrom !== undefined && now - exitFrom < EXIT_MS;
    frame.set(time);
    const breathing =
      !still() && props.stage === "on" && (props.phase === "transcribing" || (props.phase === "recording" && props.live && props.ready));
    return props.stage !== "rest" && (moving || folding || leaving || breathing);
  });
  cleanup(() => loop.stop());

  // Each change from the engine: move the targets, then let the loop carry the pill there.
  effect(() => {
    const stage = props.stage;
    const text = props.phase === "error" ? "" : props.liveText;
    const committed = props.liveCommitted;
    void props.phase;
    void props.live;
    untracked(() => {
      if (stage === "rest") {
        loop.stop();
        line.reset();
        exitFrom = undefined;
        shell.jump(followsLine() ? line.width() : restingWidth());
        frame.set(frame() + 1);
        return;
      }
      if (stage === "leaving") {
        if (exitFrom === undefined) exitFrom = now;
      } else {
        exitFrom = undefined;
        line.update(text, committed);
      }
      if (still()) {
        line.update(text, committed);
        shell.jump(followsLine() ? line.width() : restingWidth());
      }
      frame.set(frame() + 1);
      loop.start();
    });
  });

  /** 0 while shown, rising to 1 as it folds away. */
  const exit = () => {
    frame();
    if (props.stage !== "leaving" || exitFrom === undefined || still()) return 0;
    return exitEase(now - exitFrom);
  };
  const width = () => {
    frame();
    return mix(shell.value, PILL_HEIGHT, exit());
  };
  const glow = () => {
    frame();
    return glowAt({
      phase: props.phase,
      level: props.wave[props.wave.length - 1] ?? 0,
      lag: line.hidden,
      nowMs: now,
      still: still(),
      ready: props.ready,
    });
  };

  const drawShell = (cx: CanvasRenderingContext2D) => {
    const w = width();
    const g = glow();
    const error = props.phase === "error";
    const accent = error ? AMBER : TEAL;
    const accentHi = error ? AMBER_HI : TEAL_HI;
    const x0 = CX - w / 2;
    const x1 = CX + w / 2;
    const top = CY - RADIUS;
    // 0 for the circle, 1 once it is a pill: the ring's even light becomes the directional cap.
    const pill = Math.min(1, Math.max(0, (w - PILL_HEIGHT) / 80));
    const capX = x1 - RADIUS;

    // Outer bloom, focused on the right cap.
    const bloom = cx.createRadialGradient(capX + 4 * pill, CY, 0, capX + 4 * pill, CY, 44);
    bloom.addColorStop(0, rgba(accent, 0.3 * g));
    bloom.addColorStop(0.55, rgba(accent, 0.1 * g));
    bloom.addColorStop(1, rgba(accent, 0));
    cx.fillStyle = bloom;
    cx.fillRect(capX - 48, CY - 44, 96, 88);

    // The body, deep graphite, a little see-through, on a soft drop shadow.
    cx.save();
    cx.shadowColor = "rgba(0, 0, 0, 0.45)";
    cx.shadowBlur = 14;
    cx.shadowOffsetY = 4;
    cx.fillStyle = "rgba(17, 19, 23, 0.94)";
    cx.beginPath();
    cx.roundRect(x0, top, w, PILL_HEIGHT, RADIUS);
    cx.fill();
    cx.restore();

    // Inner glow behind the newest words.
    cx.save();
    cx.beginPath();
    cx.roundRect(x0, top, w, PILL_HEIGHT, RADIUS);
    cx.clip();
    cx.translate(capX, CY);
    cx.scale(1 + 1.6 * pill, 1);
    const inner = cx.createRadialGradient(0, 0, 0, 0, 0, 26);
    inner.addColorStop(0, rgba(accent, 0.22 * g));
    inner.addColorStop(1, rgba(accent, 0));
    cx.fillStyle = inner;
    cx.fillRect(-30, -24, 60, 48);
    cx.restore();

    // The hairline: faint on the left, teal toward the right cap; an even ring on the circle.
    const ring = 0.35 + 0.55 * g;
    const line2 = cx.createLinearGradient(x0, 0, x1, 0);
    line2.addColorStop(0, mixRgba(accent, ring, [255, 255, 255], 0.08, pill));
    line2.addColorStop(0.5, mixRgba(accent, ring, accent, 0.12, pill));
    line2.addColorStop(0.82, mixRgba(accent, ring, accent, 0.2 + 0.35 * g, pill));
    line2.addColorStop(1, mixRgba(accent, ring, accentHi, 0.5 + 0.5 * g, pill));
    cx.strokeStyle = line2;
    cx.lineWidth = 1;
    cx.beginPath();
    cx.roundRect(x0 + 0.5, top + 0.5, w - 1, PILL_HEIGHT - 1, RADIUS - 0.5);
    cx.stroke();

    // The lit cap: a sharper stroke with its own glow, fading in from the left.
    cx.save();
    cx.shadowColor = rgba(accent, 0.85 * g);
    cx.shadowBlur = 8;
    if (pill > 0) {
      const cap = cx.createLinearGradient(capX - 18, 0, x1, 0);
      cap.addColorStop(0, rgba(accentHi, 0));
      cap.addColorStop(1, rgba(accentHi, (0.35 + 0.65 * g) * pill));
      cx.strokeStyle = cap;
      cx.lineWidth = 1.25;
      cx.beginPath();
      cx.moveTo(capX - 18, top + 0.6);
      cx.lineTo(capX, top + 0.6);
      cx.arc(capX, CY, RADIUS - 0.6, -Math.PI / 2, Math.PI / 2);
      cx.lineTo(capX - 18, top + PILL_HEIGHT - 0.6);
      cx.stroke();
    }
    if (pill < 1) {
      cx.strokeStyle = rgba(accent, ring * (1 - pill));
      cx.lineWidth = 1.25;
      cx.beginPath();
      // The circle's even ring follows the outline as it widens and hands over to the lit cap.
      cx.roundRect(x0 + 0.6, top + 0.6, w - 1.2, PILL_HEIGHT - 1.2, RADIUS - 0.6);
      cx.stroke();
    }
    cx.restore();
  };

  /** The line, right-aligned at the inner right edge plus what is still to slide in, newest run last. */
  const drawWords = (cx: CanvasRenderingContext2D) => {
    const w = width();
    if (!words()) return;
    const x0 = CX - w / 2;
    cx.save();
    cx.beginPath();
    cx.roundRect(x0 + 1, CY - RADIUS + 1, w - 2, PILL_HEIGHT - 2, RADIUS - 1);
    cx.clip();
    cx.textBaseline = "middle";
    const runs = inkRuns(props.liveText, props.liveCommitted);
    if (shownRtl(props.liveText, props.liveCommitted)) {
      // Mirrored: a right-to-left line ends at its visual left, so it is anchored at the inner left
      // edge and new words slide in from there (one run, see `inkRuns`).
      cx.textAlign = "left";
      for (const run of runs) {
        cx.font = `${run.weight} ${TEXT_SIZE}px system-ui`;
        cx.fillStyle = run.color;
        cx.fillText(run.text, x0 + PILL_PAD - line.hidden, CY + 0.5);
      }
      cx.restore();
      return;
    }
    cx.textAlign = "right";
    let x = CX + w / 2 - PILL_PAD + line.hidden;
    for (let i = runs.length - 1; i >= 0 && x > x0; i--) {
      const run = runs[i];
      cx.font = `${run.weight} ${TEXT_SIZE}px system-ui`;
      cx.fillStyle = run.color;
      cx.fillText(run.text, x, CY + 0.5);
      x -= measure(run.text, run.weight);
    }
    cx.restore();
  };

  /** The fade over the line's oldest end (left, or right on a right-to-left line), while the line
   * slides out of the pill. */
  const wordsMask = () => {
    frame();
    const fade = line.fade();
    if (fade <= 0) return undefined;
    const w = width();
    if (shownRtl(props.liveText, props.liveCommitted)) {
      const x1 = CX + w / 2;
      return `linear-gradient(to right, rgba(0, 0, 0, 1) ${x1 - fade}px, rgba(0, 0, 0, 0) ${x1 - 2}px)`;
    }
    const x0 = CX - w / 2;
    return `linear-gradient(to right, rgba(0, 0, 0, 0) ${x0 + 2}px, rgba(0, 0, 0, 1) ${x0 + fade}px)`;
  };

  /** Words are on the pill (re-read every frame, as the line's motion is not a signal). */
  const words = () => {
    frame();
    return followsLine() && !line.empty();
  };
  const leadsLine = () => {
    frame();
    return followsLine();
  };

  const label = () => {
    frame();
    return inkRuns(props.liveText, props.liveCommitted)
      .map((run) => run.text)
      .join("");
  };

  return (
    <View
      style={{ width: HUD_SIZE.width, height: HUD_SIZE.height, opacity: 1 - exit() }}
    >
      <Canvas class="absolute inset-0" draw={drawShell} />
      {words() ? (
        <Canvas
          class="absolute inset-0"
          testID="hud-words"
          accessibilityLabel={label()}
          style={{ maskImage: wordsMask() }}
          draw={drawWords}
        />
      ) : null}
      <View class="absolute inset-0 flex-row items-center justify-center gap-2">
        {props.phase === "error" ? (
          <Failure text={props.error ?? ""} />
        ) : leadsLine() ? null : props.phase === "pasting" ? (
          <>
            <View class="h-4 w-4 items-center justify-center rounded-full bg-gem">
              <Icon src={ICONS.check} size={10} />
            </View>
            <Text class="text-xs font-medium text-ink">Pasting</Text>
          </>
        ) : props.phase === "transcribing" ? (
          <>
            <Shimmer />
            <Text class="text-xs font-medium text-ink">Transcribing</Text>
          </>
        ) : (
          <>
            <Waveform levels={props.wave} ready={props.ready} />
            <Text class="w-8 text-right font-mono text-xs text-ink">{clock(props.elapsedMs)}</Text>
          </>
        )}
      </View>
    </View>
  );
}

/** The live waveform: the newest level on the right; dim until the stream starts. */
function Waveform(props: { levels: number[]; ready: boolean }) {
  return (
    <View class="h-[18px] flex-row items-center gap-0.5" style={{ opacity: props.ready ? 1 : 0.45 }}>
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
      <Text class="max-w-[220px] line-clamp-1 text-xs font-medium text-amber-ink">{props.text}</Text>
    </>
  );
}
