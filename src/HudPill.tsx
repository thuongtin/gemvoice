// The HUD's pill, in the Quiet Graphite look with a teal right cap: a small circle with a teal loading arc
// when a Live dictation starts, the arc landing on the right as the circle widens around its center and
// words glide in from the right edge, then the line slides left, dark on the left and lit on the right; a
// waveform in Batch mode; a check while pasting and short failure notices in amber. It takes plain props
// (no native calls), so previews and tests can draw it. Motion lives in `hudMotion.ts`; a frame loop runs
// only while something moves.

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
import { barHeight, barOpacity, GLASS, HUD_SIZE, processingHeight, WAVE_BARS } from "./hudLayout";
import {
  type DonePose,
  DONE_MS,
  DONE_SHRINK,
  donePose,
  EXIT_MS,
  exitEase,
  FrameLoop,
  glowAt,
  INK_NEW,
  INK_OLD,
  INK_RAMP,
  INK_RECENT,
  LiveMotion,
  LoadingArc,
  type LogoPose,
  type Measure,
  PILL_HEIGHT,
  PILL_PAD,
  PopScale,
  TEXT_SIZE,
  waitingInk,
  waitingLight,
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
  /** While leaving: the text was delivered, so the pill confirms with a check before it goes. */
  done?: boolean;
  /** Slows the motion down (previews only, to look at it frame by frame). */
  timeScale?: number;
  /** Called on each animation frame (previews only, to count them). */
  onFrame?: () => void;
}

const CX = HUD_SIZE.width / 2;
const CY = HUD_SIZE.height / 2;
const RADIUS = PILL_HEIGHT / 2;
/** Batch mode's waveform and clock, plus padding. */
const WAVE_WIDTH = WAVE_BARS * 2 + (WAVE_BARS - 1) * 2;
const SIDE = 14;

type Rgb = [number, number, number];
const TEAL: Rgb = [60, 200, 180];
const TEAL_HI: Rgb = [110, 231, 216];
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
  const arc = new LoadingArc();
  const pop = new PopScale();
  let wasOn = false;
  const frame = signal(0);
  let now = 0;
  let exitFrom: number | undefined;

  /** Live words lead the pill: recording in Live mode, or words kept through the release. */
  const followsLine = () =>
    props.phase !== "error" &&
    props.live &&
    (props.phase === "recording" || !line.empty());

  /** A Live dictation waiting for its first words: the loading arc turns. */
  const loading = () => props.phase === "recording" && props.live && line.empty();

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
    const popping = pop.step(dt);
    let folding = false;
    if (followsLine()) shell.jump(line.width());
    else folding = shell.step(restingWidth(), dt);
    const leaving =
      props.stage === "leaving" && exitFrom !== undefined && now - exitFrom < (props.done ? DONE_MS : EXIT_MS);
    frame.set(time);
    props.onFrame?.();
    const breathing =
      !still() &&
      props.stage === "on" &&
      (props.phase === "recording" || props.phase === "transcribing" || props.phase === "pasting" || arc.landingAt(now));
    return props.stage !== "rest" && (moving || folding || leaving || breathing || popping);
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
      if (stage === "on" && !wasOn) pop.enter(still());
      wasOn = stage === "on";
      if (stage === "rest") {
        pop.jump();
        loop.stop();
        line.reset();
        arc.reset();
        exitFrom = undefined;
        shell.jump(followsLine() ? line.width() : restingWidth());
        frame.set(frame() + 1);
        return;
      }
      if (stage === "leaving") {
        if (exitFrom === undefined) exitFrom = now;
      } else {
        if (exitFrom !== undefined) {
          // A new dictation cuts the last one's way out: it starts from the empty circle at once.
          line.reset();
          arc.reset();
          shell.jump(PILL_HEIGHT);
        }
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

  /** The paste confirmation, while it plays. */
  const confirming = (): DonePose | null => {
    frame();
    if (props.stage !== "leaving" || !props.done || exitFrom === undefined) return null;
    return donePose(now - exitFrom, still());
  };
  /** How far the words and labels have faded as the pill folds into the check. */
  const contentFade = () => Math.min(1, (confirming()?.fold ?? 0) * 1.8);

  /** 0 while shown, rising to 1 as it folds away. */
  const exit = () => {
    frame();
    const done = confirming();
    if (done) return done.exit;
    if (props.stage !== "leaving" || exitFrom === undefined || still()) return 0;
    return exitEase(now - exitFrom);
  };
  const width = () => {
    frame();
    const done = confirming();
    if (done) return mix(shell.value, PILL_HEIGHT, done.fold);
    return mix(shell.value, PILL_HEIGHT, exit());
  };
  const glow = () => {
    frame();
    if (confirming()) return 1;
    return glowAt({
      phase: props.phase,
      level: props.wave[props.wave.length - 1] ?? 0,
      lag: line.hidden,
      nowMs: now,
      still: still(),
      ready: props.ready,
    });
  };

  /** The light ring: the loading arc, then the lit right cap it lands on. */
  const pose = () => {
    frame();
    // Confirming: the cap's half ring closes into the whole ring round the check.
    const done = confirming();
    // It closes over the last circle's width of the fold, so it never shows as a ring inside the pill.
    if (done) {
      const round = Math.min(1, Math.max(0, 1 - (width() - PILL_HEIGHT) / PILL_HEIGHT));
      return { angle: 0, span: Math.PI * (1 + round * round), cap: 1 };
    }
    if (still() && !loading()) return { angle: 0, span: Math.PI, cap: 1 };
    return arc.pose(now, loading());
  };

  /** The GemVoice mark while waiting for words (Live only), fading as they come. */
  const logo = (): LogoPose => {
    frame();
    if (props.phase === "error" || !props.live) return { alpha: 0, scale: 1 };
    return arc.logo(now, loading(), still());
  };

  /** Where the drawn words begin (left) or, on a right-to-left line, end: the mark never shows past it. */
  const wordsEdge = (w: number): { left: number; right: number } => {
    const x0 = CX - w / 2;
    if (line.empty()) return { left: x0, right: x0 + w };
    if (line.rtl) {
      return { left: x0 + PILL_PAD - line.hidden + line.textWidth + 3, right: x0 + w };
    }
    return { left: x0, right: CX + w / 2 - PILL_PAD + line.hidden - line.textWidth - 3 };
  };

  const drawShell = (cx: CanvasRenderingContext2D) => {
    const done = confirming();
    const shrink = (1 - DONE_SHRINK * (done?.exit ?? 0)) * pop.value;
    cx.save();
    if (shrink !== 1) {
      cx.translate(CX, CY);
      cx.scale(shrink, shrink);
      cx.translate(-CX, -CY);
    }
    drawBody(cx, done?.flash ?? 0);
    const mark = logo();
    const edge = wordsEdge(width());
    // The mark fades as the first letters come near its middle, and is clipped where they are.
    const room = Math.min(1, Math.max(0, Math.min(edge.right - CX, CX - edge.left) / 10));
    if (mark.alpha * room > 0.01) {
      cx.save();
      cx.beginPath();
      cx.rect(edge.left, 0, edge.right - edge.left, HUD_SIZE.height);
      cx.clip();
      drawMark(cx, CX, CY, { alpha: mark.alpha * room, scale: mark.scale });
      cx.restore();
    }
    // The check sits in the closing ring, which is the cap until the pill is round.
    if (done && done.check > 0) drawCheck(cx, CX + width() / 2 - RADIUS, CY, done.check);
    cx.restore();
  };

  const drawBody = (cx: CanvasRenderingContext2D, flash: number) => {
    const w = width();
    const g = glow();
    const { angle, span, cap } = pose();
    const error = props.phase === "error";
    const accent = error ? AMBER : TEAL;
    const accentHi = error ? AMBER_HI : TEAL_HI;
    const x0 = CX - w / 2;
    const x1 = CX + w / 2;
    const top = CY - RADIUS;
    const capX = x1 - RADIUS;
    // The light never drops below most of its strength: the right end stays lit as in the reference.
    const lit = 0.7 + 0.3 * g;

    // Outer bloom around the light's head: it turns with the loading arc and settles on the right cap.
    // Its radius keeps it inside the panel, so it never shows a square edge.
    const k = RADIUS * 0.55 * (1 - cap) + 6 * cap;
    const bx = capX + Math.cos(angle) * k;
    const by = CY + Math.sin(angle) * k * (1 - cap);
    const br = mix(30, 44, cap) + 6 * flash;
    const bloom = cx.createRadialGradient(bx, by, 0, bx, by, br);
    bloom.addColorStop(0, rgba(accent, mix(0.2, 0.34, cap) * lit * (1 + 0.8 * flash)));
    bloom.addColorStop(0.5, rgba(accent, mix(0.07, 0.12, cap) * lit * (1 + 0.8 * flash)));
    bloom.addColorStop(1, rgba(accent, 0));
    cx.fillStyle = bloom;
    cx.fillRect(bx - br, by - br, 2 * br, 2 * br);

    // The body: one smoked graphite layer on two tight shadows, a contact line and a short ambient one.
    const bodyFill = mixRgba([12, 14, 18], GLASS.body.alpha, [10, 12, 16], GLASS.body.alpha, cap);
    for (const shadow of [GLASS.ambient, GLASS.contact]) {
      cx.save();
      cx.shadowColor = `rgba(0, 0, 0, ${shadow.alpha})`;
      cx.shadowBlur = shadow.blur;
      cx.shadowOffsetY = shadow.offsetY;
      cx.fillStyle = bodyFill;
      cx.beginPath();
      cx.roundRect(x0, top, w, PILL_HEIGHT, RADIUS);
      cx.fill();
      cx.restore();
    }

    // The dark seal just outside the body, so the edge stays sharp on a white page.
    cx.strokeStyle = `rgba(0, 0, 0, ${GLASS.seal.alpha})`;
    cx.lineWidth = GLASS.seal.width;
    cx.beginPath();
    cx.roundRect(x0 - 0.5, top - 0.5, w + 1, PILL_HEIGHT + 1, RADIUS + 0.5);
    cx.stroke();

    // The inner top highlight: a thin light inside the top edge that fades down the sides.
    const inset = GLASS.highlight.inset;
    const sheen = cx.createLinearGradient(0, top, 0, top + PILL_HEIGHT * GLASS.highlight.fade);
    sheen.addColorStop(0, `rgba(255, 255, 255, ${GLASS.highlight.alpha})`);
    sheen.addColorStop(1, "rgba(255, 255, 255, 0)");
    cx.strokeStyle = sheen;
    cx.lineWidth = 1;
    cx.beginPath();
    cx.roundRect(x0 + inset, top + inset, w - 2 * inset, PILL_HEIGHT - 2 * inset, RADIUS - inset);
    cx.stroke();

    // Light spilling in from the right cap over its last third, gone by the middle.
    if (cap > 0) {
      cx.save();
      cx.beginPath();
      cx.roundRect(x0, top, w, PILL_HEIGHT, RADIUS);
      cx.clip();
      const reach = Math.max(PILL_HEIGHT, 0.35 * w);
      const spill = cx.createLinearGradient(x1, 0, x1 - reach, 0);
      spill.addColorStop(0, rgba(accent, 0.34 * lit * cap));
      spill.addColorStop(0.45, rgba(accentHi, 0.18 * lit * cap));
      spill.addColorStop(1, rgba(accentHi, 0));
      cx.fillStyle = spill;
      cx.fillRect(x1 - reach, top, reach, PILL_HEIGHT);
      cx.translate(capX + 6, CY);
      cx.scale(1.4, 1);
      const inner = cx.createRadialGradient(0, 0, 0, 0, 0, 24);
      inner.addColorStop(0, rgba(accentHi, 0.16 * lit * cap));
      inner.addColorStop(1, rgba(accentHi, 0));
      cx.fillStyle = inner;
      cx.fillRect(-26, -22, 52, 44);
      cx.restore();
    }

    // The hairline: dim over the left ~60 %, teal and bright over the right end. A faint even ring on
    // the loading circle.
    const ringFaint = (c: Rgb, a: number) => mixRgba([255, 255, 255], 0.08, c, a, cap);
    const hair = cx.createLinearGradient(x0, 0, x1, 0);
    hair.addColorStop(0, ringFaint([255, 255, 255], 0.06));
    hair.addColorStop(0.58, ringFaint(accent, 0.08));
    hair.addColorStop(0.78, ringFaint(accent, 0.55 * lit));
    hair.addColorStop(0.9, ringFaint(accent, 0.95 * lit));
    hair.addColorStop(1, ringFaint(accentHi, lit));
    cx.strokeStyle = hair;
    cx.lineWidth = 1;
    cx.beginPath();
    cx.roundRect(x0 + 0.5, top + 0.5, w - 1, PILL_HEIGHT - 1, RADIUS - 0.5);
    cx.stroke();

    // The light ring itself, one arc in a conic gradient: from its fading tail to its bright head while
    // loading, evenly lit once it is the right half ring (the cap), with a soft wide glow under it.
    const r = RADIUS - 0.75;
    const from = angle - span / 2;
    cx.lineCap = "butt";
    for (const [width, strength] of [
      [7, 0.16 * (1 + 1.2 * flash)],
      [1.75, 1],
    ]) {
      const light = cx.createConicGradient(from, capX, CY);
      const stops = 12;
      for (let i = 0; i <= stops; i++) {
        const u = i / stops;
        const a = mix(0.04 + 0.96 * u ** 1.3, 1, cap) * lit * strength;
        const hi = mix(u, 1 - Math.abs(2 * u - 1), cap);
        light.addColorStop((u * span) / (2 * Math.PI), mixRgba(accent, a, accentHi, a, hi));
      }
      // A closed ring has no tail to fade.
      if (span < 2 * Math.PI - 0.01) light.addColorStop(Math.min(1, span / (2 * Math.PI) + 0.001), rgba(accent, 0));
      cx.strokeStyle = light;
      cx.lineWidth = width;
      cx.beginPath();
      // A closed ring is one round path, so no seam shows where its ends would meet.
      if (span < 2 * Math.PI - 0.01) cx.arc(capX, CY, r, from, from + span);
      else cx.arc(capX, CY, r, 0, 2 * Math.PI);
      cx.stroke();
    }
    // A steady line can otherwise look hung during a long final or a
    // paced paste. Keep the highlight on the rim, away from the words.
    const light = waitingLight(props.phase, now, still() || props.stage !== "on");
    if (light !== null && cap === 1) {
      const angle = Math.PI * (light - 0.5);
      const half = Math.min(0.28, Math.PI * Math.min(light, 1 - light));
      cx.strokeStyle = rgba([232, 255, 252], Math.sin(Math.PI * light));
      cx.lineWidth = 2.5;
      cx.beginPath();
      cx.arc(capX, CY, r, angle - half, angle + half);
      cx.stroke();
    }
    // The cap runs on a little along the top and bottom edges, fading to the left, glow and line alike
    // so the glow has no hard edge where the arc ends.
    if (cap > 0 && w > PILL_HEIGHT) {
      const run = Math.min(22, w - PILL_HEIGHT);
      for (const [width, strength] of [
        [7, 0.16],
        [1.5, 0.95],
      ]) {
        const tail = cx.createLinearGradient(capX - run, 0, capX, 0);
        tail.addColorStop(0, rgba(accent, 0));
        tail.addColorStop(1, rgba(accent, strength * lit * cap));
        cx.strokeStyle = tail;
        cx.lineWidth = width;
        cx.beginPath();
        cx.moveTo(capX - run, top + 0.75);
        cx.lineTo(capX, top + 0.75);
        cx.moveTo(capX - run, top + PILL_HEIGHT - 0.75);
        cx.lineTo(capX, top + PILL_HEIGHT - 0.75);
        cx.stroke();
      }
    }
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
    const { runs, rtl } = line;
    // Settled words brighten from the oldest end to the newest, white by the lit cap; the running
    // guess is white.
    const ramp = rtl ? cx.createLinearGradient(x0 + w, 0, x0, 0) : cx.createLinearGradient(x0, 0, x0 + w, 0);
    ramp.addColorStop(0, INK_OLD);
    ramp.addColorStop(0.6, INK_RECENT);
    ramp.addColorStop(0.92, INK_NEW);
    if (rtl) {
      // Mirrored: a right-to-left line ends at its visual left, so it is anchored at the inner left
      // edge and new words slide in from there (one run, see `inkRuns`).
      cx.textAlign = "left";
      for (const run of runs) {
        cx.font = `${run.weight} ${TEXT_SIZE}px system-ui`;
        cx.fillStyle = ramp;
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
      cx.fillStyle = run.color === INK_NEW ? INK_NEW : ramp;
      cx.fillText(run.text, x, CY + 0.5);
      x -= measure(run.text, run.weight);
    }
    cx.restore();
  };

  /** The dark over the line's oldest end (left, or right on a right-to-left line) while the line
   * slides out of the pill: `INK_RAMP`, coming in as the line overflows. */
  const wordsMask = () => {
    frame();
    const dark = line.darkening();
    if (dark <= 0) return undefined;
    const w = width();
    const rtl = line.rtl;
    const stops = INK_RAMP.map(([at, alpha]) => {
      const x = rtl ? CX + w / 2 - at * w : CX - w / 2 + at * w;
      return { x: Math.round(x * 10) / 10, alpha: Math.round(mix(1, alpha, dark) * 1000) / 1000 };
    });
    if (rtl) stops.reverse();
    return `linear-gradient(to right, ${stops.map((s) => `rgba(0, 0, 0, ${s.alpha}) ${s.x}px`).join(", ")})`;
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

  // One display-link clock for the shell and all the waiting bars.
  const drawWaiting = (cx: CanvasRenderingContext2D) => {
    frame();
    const frozen = still() || props.stage !== "on";
    for (let i = 0; i < WAVE_BARS; i++) {
      const h = processingHeight(i);
      cx.fillStyle = rgba(TEAL, waitingInk(i, now, frozen));
      cx.beginPath();
      cx.roundRect(i * 4, (18 - h) / 2, 2, h, 1);
      cx.fill();
    }
  };

  const label = () => {
    frame();
    return line.label;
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
          style={{ maskImage: wordsMask(), opacity: 1 - contentFade() }}
          draw={drawWords}
        />
      ) : null}
      <View class="absolute inset-0 flex-row items-center justify-center gap-2" style={{ opacity: 1 - contentFade() }}>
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
            <Canvas testID="hud-wait" style={{ width: WAVE_WIDTH, height: 18 }} draw={drawWaiting} />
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

/** The GemVoice mark (`src/icons/logo.svg`: a cut gem outline holding a sound wave), drawn as vectors
 * centered at `x`, `y`, so it stays sharp at any scale. */
function drawMark(cx: CanvasRenderingContext2D, x: number, y: number, pose: LogoPose) {
  const a = pose.alpha;
  cx.save();
  cx.translate(x, y);
  cx.scale(0.9 * pose.scale, 0.9 * pose.scale);
  cx.lineJoin = "round";
  cx.lineCap = "round";
  const outline = () => {
    cx.beginPath();
    cx.moveTo(-6, -7);
    cx.lineTo(6, -7);
    cx.lineTo(10, -3);
    cx.lineTo(10, 3);
    cx.lineTo(6, 7);
    cx.lineTo(-6, 7);
    cx.lineTo(-10, 3);
    cx.lineTo(-10, -3);
    cx.closePath();
  };
  const wave = () => {
    cx.beginPath();
    for (const [bx, half] of [
      [-2.5, 2],
      [0, 4],
      [2.5, 2],
    ]) {
      cx.moveTo(bx, -half);
      cx.lineTo(bx, half);
    }
  };
  // A soft glow under the mark, then the mark itself.
  cx.strokeStyle = rgba(TEAL, 0.14 * a);
  cx.lineWidth = 4.5;
  outline();
  cx.stroke();
  cx.strokeStyle = rgba(TEAL, a);
  cx.lineWidth = 1.5;
  outline();
  cx.stroke();
  cx.strokeStyle = rgba(TEAL_HI, a);
  cx.lineWidth = 1.8;
  wave();
  cx.stroke();
  cx.fillStyle = rgba(TEAL_HI, a);
  for (const dx of [-5, 5]) {
    cx.beginPath();
    cx.arc(dx, 0, 0.9, 0, 2 * Math.PI);
    cx.fill();
  }
  cx.restore();
}

/** The paste check, drawn in up to `progress` (0..1) of its length, centered at `x`, `y`. */
function drawCheck(cx: CanvasRenderingContext2D, x: number, y: number, progress: number) {
  const points: [number, number][] = [
    [-5.5, 0.5],
    [-1.75, 4.25],
    [6, -4.25],
  ];
  const lengths = points.slice(1).map(([px, py], i) => Math.hypot(px - points[i][0], py - points[i][1]));
  const left = (lengths[0] + lengths[1]) * Math.min(1, Math.max(0, progress));
  cx.save();
  cx.translate(x, y);
  cx.lineJoin = "round";
  cx.lineCap = "round";
  const path = () => {
    cx.beginPath();
    cx.moveTo(points[0][0], points[0][1]);
    let remaining = left;
    for (let i = 1; i < points.length && remaining > 0; i++) {
      const [ax, ay] = points[i - 1];
      const [px, py] = points[i];
      const t = Math.min(1, remaining / lengths[i - 1]);
      cx.lineTo(ax + (px - ax) * t, ay + (py - ay) * t);
      remaining -= lengths[i - 1];
    }
  };
  cx.strokeStyle = rgba(TEAL, 0.2);
  cx.lineWidth = 6;
  path();
  cx.stroke();
  cx.strokeStyle = rgba(TEAL_HI, 1);
  cx.lineWidth = 2.25;
  path();
  cx.stroke();
  cx.restore();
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

/** A failure notice, shown until the engine goes back to idle. */
function Failure(props: { text: string }) {
  return (
    <>
      <Icon src={ICONS.warn} size={14} />
      <Text class="max-w-[220px] line-clamp-1 text-xs font-medium text-amber-ink">{props.text}</Text>
    </>
  );
}
