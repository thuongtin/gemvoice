// Motion for the HUD pill, kept apart from drawing so it is unit tested headless: the loading arc, the
// live line's tape, the pill's width, the glow's breathing and pulsing, and the frame loop that runs
// them only while something moves.

import { liveLine, WAVE_BARS } from "./hudLayout";
import { Spring, SPRING_POP, SPRING_WIDTH } from "./spring";

/** The pill's height, and the circle's diameter before any word arrives. */
export const PILL_HEIGHT = 40;
/** Text inset from each end of the pill. */
export const PILL_PAD = 16;
/** The widest the pill gets; longer lines slide left inside it. */
export const PILL_MAX = 500;
/** How far the left edge fades a line that slides out of the pill. */
export const FADE_LEN = 56;
/** Live words, in points. */
export const TEXT_SIZE = 14;
/** The tape's cruising speed, in points per second: a chunk of words glides in over many frames. */
export const TAPE_SPEED = 260;
/** The most the tape lags behind the words it has, in seconds: past `TAPE_SPEED * TAPE_LAG` points
 * waiting, it runs faster, so fast speech never leaves the line far behind. */
export const TAPE_LAG = 0.25;
/** How fast the tape speeds up and brakes, in points per second squared: no jolt when a chunk lands,
 * no overshoot when it is all in. */
export const TAPE_ACCEL = 12000;
/** The exit: the pill folds into a circle and fades out after the paste. */
export const EXIT_MS = 180;
/** The running guess's weight; committed words are regular. */
export const WEIGHT_NEW = 600;
export const WEIGHT_SETTLED = 400;
/** Inks by age: the running guess, the last committed words, older ones. The drawn line also darkens
 * from right to left (`INK_RAMP`). */
export const INK_NEW = "#FFFFFF";
export const INK_RECENT = "#B4BAC6";
export const INK_OLD = "#8E94A0";
/** Lag past this many points jumps instead of sliding: the line never falls far behind. */
export const MAX_LAG = PILL_MAX;

/** Measures `text` in points in the system font at `weight` and `size`. */
export type Measure = (text: string, weight: number, size?: number) => number;

/** The speed the tape aims for with `backlog` points still to come in, in points per second:
 * `TAPE_SPEED`, faster as the backlog grows so it is all in within about `TAPE_LAG`. */
export function tapeSpeed(backlog: number): number {
  return Math.max(TAPE_SPEED, Math.abs(backlog) / TAPE_LAG);
}

/** One run of the line, in one weight and ink. */
export interface Run {
  text: string;
  weight: number;
  color: string;
}

/** Hebrew, Arabic, Syriac, Thaana, N'Ko and their presentation forms: scripts read right to left. */
const RTL = /[\u0590-\u08FF\uFB1D-\uFDFF\uFE70-\uFEFF]|\uD802[\uDC00-\uDFFF]|\uD83A[\uDD00-\uDDFF]/;

/** Whether `text` has right-to-left letters. Separate runs would fix their visual order left to right,
 * so such a line is drawn and measured as one run and the text engine lays it out in reading order. */
export function hasRtl(text: string): boolean {
  return RTL.test(text);
}

/** Whether the line reads right to left as a paragraph: its first letter is right to left (the first
 * strong character, as the bidi algorithm picks the base direction). Such a line ends at its visual
 * left, so the HUD anchors, slides and fades it mirrored. A left-to-right sentence with an embedded
 * Hebrew or Arabic phrase keeps the left-to-right motion. */
export function rtlParagraph(text: string): boolean {
  for (const ch of text) {
    if (RTL.test(ch)) return true;
    if (/\p{L}/u.test(ch)) return false;
  }
  return false;
}

/** The text the HUD shows for a transcript: its newest part (`hudLayout.liveLine`). Direction and run
 * splitting are decided on this, not on the whole transcript, whose start may have scrolled away. */
export function shownText(text: string, committed: number): string {
  const line = liveLine(text, committed);
  return line.older + line.recent + line.interim;
}

/** Whether the shown line is a right-to-left paragraph, so the HUD draws it mirrored. */
export function shownRtl(text: string, committed: number): boolean {
  return rtlParagraph(shownText(text, committed));
}

/** The line's runs, oldest first: older committed words, the last few committed ones, the running guess.
 * A line with right-to-left letters is one run, in the recent ink. */
export function inkRuns(text: string, committed: number): Run[] {
  const line = liveLine(text, committed);
  const whole = line.older + line.recent + line.interim;
  if (hasRtl(whole)) return [{ text: whole, weight: WEIGHT_SETTLED, color: INK_RECENT }];
  return [
    { text: line.older, weight: WEIGHT_SETTLED, color: INK_OLD },
    { text: line.recent, weight: WEIGHT_SETTLED, color: INK_RECENT },
    { text: line.interim, weight: WEIGHT_NEW, color: INK_NEW },
  ].filter((run) => run.text !== "");
}

/** A transcript as the engine sends it: text and how many code points are committed. */
export interface Transcript {
  text: string;
  committed: number;
}

/** Where two transcripts stop agreeing, in code points: the first change of a character or of its
 * weight (committed or not). Everything before it draws the same in both. */
export function stablePrefix(a: Transcript, b: Transcript): number {
  const x = Array.from(a.text);
  const y = Array.from(b.text);
  const n = Math.min(x.length, y.length);
  let p = 0;
  while (p < n && x[p] === y[p] && (p < a.committed) === (p < b.committed)) p++;
  return p;
}

/** The width of `t` from code point `from` on, committed part regular and the rest semibold (all
 * regular on a right-to-left line, drawn as one run). */
function tailWidth(t: Transcript, from: number, measure: Measure): number {
  const chars = Array.from(t.text);
  if (hasRtl(shownText(t.text, t.committed))) {
    const tail = chars.slice(from).join("");
    return tail ? measure(tail, WEIGHT_SETTLED) : 0;
  }
  const cut = Math.min(chars.length, Math.max(from, t.committed));
  const settled = chars.slice(from, cut).join("");
  const guess = chars.slice(cut).join("");
  return (settled ? measure(settled, WEIGHT_SETTLED) : 0) + (guess ? measure(guess, WEIGHT_NEW) : 0);
}

/** How far the line's right end moves when `a` becomes `b`: what changed after their stable prefix. */
export function tailDelta(a: Transcript, b: Transcript, measure: Measure): number {
  const p = stablePrefix(a, b);
  return tailWidth(b, p, measure) - tailWidth(a, p, measure);
}

/**
 * The live line's motion, a tape. Words are drawn right-aligned at the pill's inner right edge plus
 * `hidden`, the part of the line still waiting past that edge. A new chunk adds its width to `hidden`
 * (so nothing on screen moves), and the tape feeds it in at `tapeSpeed`: letters glide in from the
 * right edge a few points a frame, the pill widens around its center until it is `PILL_MAX` wide, then
 * the line slides left. A correction of the tail moves only what follows the stable prefix, and the
 * tape keeps its speed through it. A right-to-left paragraph is the mirror image: anchored at the inner
 * left edge minus `hidden`, it slides right.
 */
export class LiveMotion {
  hidden = 0;
  velocity = 0;
  /** The drawn tail's width (at least the pill's inner width once the line is long). */
  textWidth = 0;
  // One layout per transcript revision, shared by measurement, drawing,
  // edge clipping, the fade and accessibility. No text scans on glow frames.
  runs: readonly Run[] = [];
  label = "";
  rtl = false;
  private last: Transcript = { text: "", committed: 0 };

  constructor(
    private readonly measure: Measure,
    private readonly still = false,
  ) {}

  /** Takes the engine's newest transcript. */
  update(text: string, committed: number): void {
    const next = { text, committed: Math.max(0, Math.floor(committed) || 0) };
    if (next.text === this.last.text && next.committed === this.last.committed) return;
    if (text.trim() === "") {
      this.reset();
      return;
    }
    const delta = tailDelta(this.last, next, this.measure);
    this.last = next;
    this.runs = inkRuns(text, next.committed);
    this.label = this.runs.map((run) => run.text).join("");
    this.rtl = shownRtl(text, next.committed);
    this.textWidth = this.runs.reduce((sum, run) => sum + this.measure(run.text, run.weight), 0);
    this.hidden = Math.min(MAX_LAG, Math.max(-MAX_LAG, this.hidden + delta));
    if (this.still) this.settle();
  }

  /** Moves `dtMs` on; true while it still moves. `velocity` is the change of `hidden` per second. */
  step(dtMs: number): boolean {
    if (this.settled()) return false;
    const dt = Math.min(Math.max(dtMs, 0), 64) / 1000;
    const dir = Math.sign(this.hidden);
    // Only speed in the backlog's direction carries over (a correction may have reversed it).
    const speed = Math.max(0, -dir * this.velocity);
    // Speeds up at `TAPE_ACCEL` to the speed the backlog asks for, holds it while the backlog drains,
    // and brakes at `TAPE_ACCEL` onto the last point: a chunk lands within about `TAPE_LAG` and never
    // overshoots.
    const want = tapeSpeed(this.hidden);
    const brake = Math.sqrt(2 * TAPE_ACCEL * Math.abs(this.hidden)) + 30;
    const next = Math.min(want > speed ? Math.min(want, speed + TAPE_ACCEL * dt) : speed, brake);
    const move = Math.min(Math.abs(this.hidden), next * dt);
    this.hidden -= dir * move;
    this.velocity = -dir * next;
    if (Math.abs(this.hidden) < 0.25) this.settle();
    return !this.settled();
  }

  settled(): boolean {
    return this.hidden === 0 && this.velocity === 0;
  }

  /** The words on screen: none, so the pill is a circle. */
  empty(): boolean {
    return this.textWidth === 0;
  }

  /** How much of the line is in view. */
  shown(): number {
    return Math.max(0, this.textWidth - this.hidden);
  }

  /** The pill's width: a circle before words, then the shown line plus padding up to `PILL_MAX`. */
  width(): number {
    if (this.empty()) return PILL_HEIGHT;
    return Math.min(PILL_MAX, Math.max(PILL_HEIGHT, this.shown() + 2 * PILL_PAD));
  }

  /** How much of the line has slid past the pill's inner left edge. */
  overflow(): number {
    return Math.max(0, this.shown() - (PILL_MAX - 2 * PILL_PAD));
  }

  /** The fade's length at the line's oldest end (left, or right on a right-to-left line): none while
   * the line fits, growing to `FADE_LEN` as it slides out. */
  fade(): number {
    const over = this.overflow();
    return over > 0 ? Math.min(FADE_LEN, PILL_PAD + over) : 0;
  }

  /** How strongly the oldest end darkens (0..1): none while the line fits, full once it has slid
   * `FADE_LEN` points out, so the dark edge comes in as smoothly as the tape. */
  darkening(): number {
    return Math.min(1, this.overflow() / FADE_LEN);
  }

  reset(): void {
    this.last = { text: "", committed: 0 };
    this.runs = [];
    this.label = "";
    this.rtl = false;
    this.textWidth = 0;
    this.settle();
  }

  private settle(): void {
    this.hidden = 0;
    this.velocity = 0;
  }
}

/** A width that springs to its target (the pill between states that are not live words). Analytical, so
 * a retarget in mid-flight (press, release, press) keeps the pill's position and speed. */
export class WidthSpring {
  private readonly spring: Spring;

  constructor(value: number) {
    this.spring = new Spring(value, SPRING_WIDTH);
  }

  get value(): number {
    return this.spring.value;
  }

  get velocity(): number {
    return this.spring.velocity;
  }

  /** Moves toward `target`; true while it still moves. */
  step(target: number, dtMs: number): boolean {
    this.spring.retarget(target);
    this.spring.step(Math.min(Math.max(dtMs, 0), 64) / 1000);
    if (this.spring.settled(0.2, 2)) {
      this.spring.jump(target);
      return false;
    }
    return true;
  }

  jump(value: number): void {
    this.spring.jump(value);
  }
}

/** The pill's scale as a dictation starts or restarts: it pops in from `POP_FROM` with a touch of bounce.
 * A press during the way out retargets from the current scale, so nothing jumps. */
export const POP_FROM = 0.9;

export class PopScale {
  private readonly spring = new Spring(1, SPRING_POP);

  get value(): number {
    return this.spring.value;
  }

  /** A dictation shows: starts small unless reduced motion asks for no motion. */
  enter(still: boolean): void {
    if (still) {
      this.spring.jump(1);
      return;
    }
    this.spring.value = Math.min(this.spring.value, POP_FROM);
    this.spring.retarget(1);
  }

  /** Moves on; true while it still moves. */
  step(dtMs: number): boolean {
    this.spring.step(Math.min(Math.max(dtMs, 0), 64) / 1000);
    if (this.spring.settled(0.002, 0.05)) {
      this.spring.jump(1);
      return false;
    }
    return true;
  }

  jump(): void {
    this.spring.jump(1);
  }
}

/** How fast the voice level rises to a louder sound, and falls back from it, in milliseconds. */
export const VOICE_ATTACK_MS = 35;
export const VOICE_RELEASE_MS = 95;
/** The extra push on a sudden rise (per unit of rise) and how long it takes to fade, in milliseconds. */
export const VOICE_KICK = 0.25;
export const VOICE_KICK_MS = 60;

/**
 * The voice level the pill's indicators draw: a fast attack and a smooth release, plus a short kick on a
 * sudden rise so a syllable lands. Exact in time (exponential smoothing), so frame rate does not change
 * it. Reduced motion shows the raw level.
 */
export class VoiceEnvelope {
  value = 0;
  kick = 0;
  private raw = 0;

  /** Takes the newest level (0..1) `dtMs` after the last; returns the level to draw (0..1). */
  step(level: number, dtMs: number, still = false): number {
    const input = Math.min(1, Math.max(0, Number.isFinite(level) ? level : 0));
    const dt = Math.min(Math.max(dtMs, 0), 1000);
    if (still) {
      this.value = input;
      this.kick = 0;
      this.raw = input;
      return input;
    }
    const tau = input > this.value ? VOICE_ATTACK_MS : VOICE_RELEASE_MS;
    this.value += (input - this.value) * (1 - Math.exp(-dt / tau));
    this.kick = Math.max(this.kick * Math.exp(-dt / VOICE_KICK_MS), VOICE_KICK * Math.max(0, input - this.raw));
    this.raw = input;
    return Math.min(1, this.value + this.kick);
  }

  reset(): void {
    this.value = 0;
    this.kick = 0;
    this.raw = 0;
  }
}

/** The words' alpha from the line's oldest end (0) to the pill's middle (1), once the line overflows:
 * stops as [fraction of the pill's width, alpha]. The ink also brightens toward the newest words. */
export const INK_RAMP: [number, number][] = [
  [0.01, 0],
  [0.11, 0.25],
  [0.22, 0.45],
  [0.4, 1],
];

/** One turn of the loading arc, in milliseconds. */
export const SPIN_MS = 900;
/** The loading arc's length, in radians (about 110 degrees). */
export const SPIN_SPAN = (110 * Math.PI) / 180;
/** The longest the arc takes to land on the right cap when the first words arrive, in milliseconds. */
export const LAND_MS = 360;

/** The loading arc's angle at `nowMs` (radians, clockwise from the right, ever increasing). */
export function spinAngle(nowMs: number): number {
  return (2 * Math.PI * nowMs) / SPIN_MS;
}

/** Where the light ring stands: the middle of its arc (radians, clockwise from the right), its length,
 * and `cap` (0..1), how far it has become the pill's lit right cap. */
export interface ArcPose {
  angle: number;
  span: number;
  cap: number;
}

/**
 * The loading arc: while a Live dictation waits for its first words, a teal arc runs round the circle;
 * when they arrive it keeps turning forward, braking onto the right (a whole number of turns), and
 * opens into the half ring that is the pill's lit right cap, so the light never jumps.
 */
export class LoadingArc {
  private landing: { from: number; to: number; at: number; ms: number } | undefined;
  private spun = false;

  /** The pose at `nowMs`; `loading` while no words have come. */
  pose(nowMs: number, loading: boolean): ArcPose {
    if (loading) {
      this.landing = undefined;
      this.spun = true;
      return { angle: spinAngle(nowMs), span: SPIN_SPAN, cap: 0 };
    }
    if (!this.spun) return { angle: 0, span: Math.PI, cap: 1 };
    if (this.landing === undefined) {
      const from = spinAngle(nowMs);
      // Land forward at the spin's own speed or faster, never backward.
      const turn = 2 * Math.PI;
      const to = Math.ceil((from + (turn * 120) / SPIN_MS) / turn) * turn;
      const ms = Math.min(LAND_MS, (2 * (to - from) * SPIN_MS) / turn);
      this.landing = { from, to, at: nowMs, ms };
    }
    const { from, to, at, ms } = this.landing;
    const t = Math.min(1, Math.max(0, (nowMs - at) / ms));
    if (t >= 1) return { angle: 0, span: Math.PI, cap: 1 };
    const out = 1 - (1 - t) * (1 - t);
    return { angle: from + (to - from) * out, span: SPIN_SPAN + (Math.PI - SPIN_SPAN) * out, cap: out };
  }

  /** The GemVoice mark in the loading circle at `nowMs` (call after `pose`): breathing with the spin
   * while waiting, then shrinking and fading out over `LOGO_OUT_MS` as the first words arrive. */
  logo(nowMs: number, loading: boolean, still = false): LogoPose {
    if (loading) {
      if (still) return { alpha: 1, scale: 1 };
      return { alpha: LOGO_DIM + (1 - LOGO_DIM) * (0.5 + 0.5 * Math.cos(spinAngle(nowMs))), scale: 1 };
    }
    if (still || !this.spun || this.landing === undefined) return { alpha: 0, scale: LOGO_GONE_SCALE };
    const t = Math.min(1, Math.max(0, (nowMs - this.landing.at) / LOGO_OUT_MS));
    const out = 1 - (1 - t) * (1 - t);
    return { alpha: (1 - t) * (1 - t), scale: 1 - (1 - LOGO_GONE_SCALE) * out };
  }

  /** The arc is still landing on the cap (the frame loop runs meanwhile). */
  landingAt(nowMs: number): boolean {
    return this.landing !== undefined && nowMs - this.landing.at < this.landing.ms;
  }

  /** A new dictation spins again. */
  reset(): void {
    this.landing = undefined;
    this.spun = false;
  }
}

/** How long the GemVoice mark takes to shrink and fade out once the first words arrive, in milliseconds. */
export const LOGO_OUT_MS = 120;
/** The mark's faintest point while it breathes with the spin. */
export const LOGO_DIM = 0.7;
/** The mark's size as it disappears, against its size in the circle. */
export const LOGO_GONE_SCALE = 0.6;

/** The GemVoice mark's alpha (0..1) and scale. */
export interface LogoPose {
  alpha: number;
  scale: number;
}

/** The ring's dim light while the microphone starts: the press is seen, speaking can wait. */
export const GLOW_WAITING = 0.2;

/** The glow's strength (0..1) at `nowMs`: dim while the microphone starts (`ready` false), breathing
 * with the microphone before words, brighter while words arrive, a soft pulse while the last words are
 * on their way, full while pasting. */
export function glowAt(state: {
  phase: string;
  level: number;
  lag: number;
  nowMs: number;
  still: boolean;
  ready?: boolean;
}): number {
  const voiced = Math.min(1, Math.max(0, (state.level - 0.2) / 0.6));
  if (state.phase === "pasting" || state.phase === "error") return 1;
  if (state.phase === "recording" && state.ready === false) return GLOW_WAITING;
  if (state.still) return 0.75;
  if (state.phase === "transcribing") return 0.6 + 0.4 * (0.5 + 0.5 * Math.sin((2 * Math.PI * state.nowMs) / 900));
  const breath = 0.5 + 0.5 * Math.sin((2 * Math.PI * state.nowMs) / 1600);
  const arriving = Math.min(1, Math.abs(state.lag) / 40);
  return Math.min(1, 0.45 + 0.2 * breath + 0.35 * Math.max(voiced, arriving));
}

/** Indeterminate activity, never an estimate of network progress. The
 * bright spot travels along the cap and fades at both ends of the arc. */
export function waitingLight(phase: string, nowMs: number, still: boolean): number | null {
  if (still || (phase !== "transcribing" && phase !== "pasting")) return null;
  return (nowMs % 900) / 900;
}

/** Brightness of a Batch bar as the wave crosses it. */
export function waitingInk(index: number, nowMs: number, still: boolean): number {
  if (still) return 0.7;
  const wave = 0.5 + 0.5 * Math.cos(2 * Math.PI * (nowMs / 900 - index / WAVE_BARS));
  return 0.3 + 0.7 * wave * wave;
}

/** The exit's progress (0..1) eased in: the pill folds and fades. */
export function exitEase(elapsedMs: number): number {
  const t = Math.min(1, Math.max(0, elapsedMs / EXIT_MS));
  return t * t;
}

/** The paste confirmation: the pill folds into the circle while its ring closes and flashes, a check
 * draws in, it stays in view until `DONE_HOLD_MS`, then shrinks and fades over `DONE_EXIT_MS`. The text
 * is already pasted when it starts: the confirmation never holds the paste back. */
export const DONE_FOLD_MS = 200;
export const DONE_HOLD_MS = 340;
export const DONE_EXIT_MS = 180;
export const DONE_MS = DONE_HOLD_MS + DONE_EXIT_MS;
/** How much smaller the check circle gets as it fades out. */
export const DONE_SHRINK = 0.14;

/** Where the paste confirmation stands, each 0..1: `fold` (pill to circle, the ring closing), `check`
 * (how much of the check is drawn), `flash` (the ring's extra light) and `exit` (shrink and fade). */
export interface DonePose {
  fold: number;
  check: number;
  flash: number;
  exit: number;
}

const unit = (x: number) => Math.min(1, Math.max(0, x));
const easeOut = (t: number) => 1 - (1 - t) ** 3;

/** The paste confirmation `elapsedMs` after the paste. Reduced motion shows the check at once and hides
 * it after the hold. */
export function donePose(elapsedMs: number, still = false): DonePose {
  const exitT = unit((elapsedMs - DONE_HOLD_MS) / DONE_EXIT_MS);
  if (still) return { fold: 1, check: 1, flash: 0, exit: exitT >= 1 ? 1 : 0 };
  const rise = 70;
  const flash = elapsedMs < rise ? unit(elapsedMs / rise) : unit(1 - (elapsedMs - rise) / (DONE_HOLD_MS - rise));
  return {
    fold: easeOut(unit(elapsedMs / DONE_FOLD_MS)),
    check: easeOut(unit((elapsedMs - 90) / 170)),
    flash: flash * flash * (3 - 2 * flash),
    exit: exitT * exitT,
  };
}

/** The engine's closing messages for a delivered text (runner.rs on macOS, `paste::message` on Windows). */
const DELIVERED = ["Pasted", "Inserted into the app", "Copied to the clipboard"];

/** Whether the engine's closing message says the text reached the user (pasted, typed, or copied when
 * no field had focus): the HUD then confirms with a check. A cancel, an error, a copy that needs
 * Accessibility or a text kept only in History just folds. */
export function pasteConfirmed(s: { phase: string; message?: string | null }): boolean {
  if (s.phase !== "idle" || !s.message) return false;
  return DELIVERED.includes(s.message);
}

/** Timers, injectable so tests run on a fake clock. */
export interface Timers {
  set(callback: () => void, ms: number): unknown;
  clear(id: unknown): void;
}

/**
 * When the HUD's panel goes: it shows while a dictation runs, then plays its way out (the fold, or the
 * paste confirmation) and only then is ordered out. A new dictation during that cuts it at once and
 * cancels its timer, so the old dictation can never order out the new one's HUD.
 */
export class HudPresence {
  stage: "on" | "leaving" | "rest" = "rest";
  /** The way out is the paste confirmation. */
  done = false;
  private timer: unknown;

  constructor(
    private readonly timers: Timers,
    private readonly orderOut: () => void,
  ) {}

  /** A dictation shows: any way out still playing stops here. */
  show(): void {
    this.cancel();
    this.stage = "on";
    this.done = false;
  }

  /** The dictation ended; `done` when its text was delivered. */
  leave(done: boolean, still: boolean): void {
    if (this.stage !== "on") return;
    const ms = done ? DONE_MS : still ? 0 : EXIT_MS;
    if (ms === 0) {
      this.rest();
      return;
    }
    this.stage = "leaving";
    this.done = done;
    this.timer = this.timers.set(() => {
      this.timer = undefined;
      this.rest();
    }, ms + 40);
  }

  /** Ordered out at once. */
  rest(): void {
    this.cancel();
    this.stage = "rest";
    this.done = false;
    this.orderOut();
  }

  /** A way out is still timed. */
  pending(): boolean {
    return this.timer !== undefined;
  }

  /** Drops a timed way out without ordering anything out (the HUD is going away). */
  cancel(): void {
    if (this.timer !== undefined) this.timers.clear(this.timer);
    this.timer = undefined;
  }
}

/** A `requestAnimationFrame` loop that runs while its frame callback says it moves, and not at all
 * otherwise: no timer exists while the HUD is hidden or at rest. */
export class FrameLoop {
  private id: number | undefined;
  private last: number | undefined;

  constructor(
    private readonly onFrame: (dtMs: number, nowMs: number) => boolean,
    private readonly raf: (callback: (time: number) => void) => number = (cb) => requestAnimationFrame(cb),
    private readonly caf: (id: number) => void = (id) => cancelAnimationFrame(id),
  ) {}

  running(): boolean {
    return this.id !== undefined;
  }

  start(): void {
    if (this.id !== undefined) return;
    this.last = undefined;
    this.id = this.raf(this.tick);
  }

  stop(): void {
    if (this.id !== undefined) this.caf(this.id);
    this.id = undefined;
  }

  private tick = (time: number): void => {
    this.id = undefined;
    const dt = this.last === undefined ? 1000 / 60 : time - this.last;
    this.last = time;
    if (this.onFrame(dt, time)) this.id = this.raf(this.tick);
  };
}
