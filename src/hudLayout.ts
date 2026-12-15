// Pure geometry and waveform math for the floating HUD (no native calls, so they are unit tested headless).

/** A press is visible even before there is a device, a level or a clock. */
export function hudVisible(s: { phase: string; hudPosition: string; error?: string | null }): boolean {
  if (s.hudPosition === "hidden") return false;
  if (s.phase === "error") return Boolean(s.error);
  return s.phase === "recording" || s.phase === "transcribing" || s.phase === "pasting";
}

/** A rectangle in top-left screen coordinates, as `displays()` reports them. */
export interface Rect {
  origin: { x: number; y: number };
  size: { width: number; height: number };
}

/** The parts of a display the HUD needs. */
export interface Screen {
  bounds: Rect;
  visibleBounds: Rect;
  primary: boolean;
}

/** A point on the screen. */
export interface Point {
  x: number;
  y: number;
}

/** Bars in the waveform; at the 50 ms status pump they hold about 1 s of sound. */
export const WAVE_BARS = 20;
/** Shortest and tallest bar, in points. */
export const BAR_MIN = 2;
export const BAR_MAX = 18;
/** Home's microphone panel keeps a longer strip (about 3 s) of thin bars, up to 52 points tall. */
export const PANEL_BARS = 64;
export const PANEL_BAR_MIN = 3;
export const PANEL_BAR_MAX = 52;

/** Converts Cocoa's pointer (from the primary display's bottom left, y up) to top-left screen coordinates. */
export function flipPointer(pointer: Point, screens: Screen[]): Point | null {
  const primary = screens.find((s) => s.primary) ?? screens[0];
  if (!primary || !Number.isFinite(pointer.x) || !Number.isFinite(pointer.y)) return null;
  return { x: pointer.x, y: primary.bounds.origin.y + primary.bounds.size.height - pointer.y };
}

/** The display under `point`, else the primary one, else the first. */
export function screenAt(screens: Screen[], point: Point | null): Screen | undefined {
  const inside = (r: Rect, p: Point) =>
    p.x >= r.origin.x && p.x < r.origin.x + r.size.width && p.y >= r.origin.y && p.y < r.origin.y + r.size.height;
  const hit = point ? screens.find((s) => inside(s.bounds, point)) : undefined;
  return hit ?? screens.find((s) => s.primary) ?? screens[0];
}

/** The display edge the HUD sits on. */
export type HudEdge = "top" | "bottom";

/** Where a window of `size` sits: centered, `gap` inside the top (below the menu bar) or the bottom
 * (above the Dock) of the display's visible area. */
export function hudOrigin(
  screen: Screen | undefined,
  size: { width: number; height: number },
  gap: number,
  edge: HudEdge = "bottom",
): Point {
  if (!screen) return { x: 0, y: 0 };
  const area = screen.visibleBounds;
  const x = area.origin.x + (area.size.width - size.width) / 2;
  const y = edge === "top" ? area.origin.y + gap : area.origin.y + area.size.height - size.height - gap;
  return clampOrigin({ x, y }, area, size);
}

/** The HUD window: larger than the pill (40 points tall, at most 500 wide) so its bloom and shadow
 * are never cut by the window's square edges. `hud.rs` places the first frame from the panel's own size. */
export const HUD_SIZE = { width: 600, height: 88 };
/** Window gap inside the visible area's edge; with the 40 point pill centered in the 88 point window,
 * the pill sits 24 points above the Dock or below the menu bar, like Hex's HUD. Mirrored in `hud.rs`. */
export const HUD_GAP = 0;
/** How far below the pointer's tip the window starts; with the pill 24 points inside the window, the
 * pill's top sits 24 points under the tip, clear of the arrow. Mirrored in `hud.rs`. */
export const POINTER_BELOW = 0;
/** How far above the pointer's tip the window ends when it flips up near the bottom (the pill's
 * bottom then sits 24 points above it). Mirrored in `hud.rs`. */
export const POINTER_ABOVE = 0;

/** Where a window of `size` sits to follow the pointer, as Hex's "indicator follows mouse": centered
 * under the pointer, above it when there is no room below, and kept inside the visible area. Without
 * a pointer it falls back to the bottom edge. */
export function pointerOrigin(
  screen: Screen | undefined,
  pointer: Point | null,
  size: { width: number; height: number },
  gap: number,
): Point {
  if (!screen || !pointer) return hudOrigin(screen, size, gap, "bottom");
  const area = screen.visibleBounds;
  const x = pointer.x - size.width / 2;
  const bottom = area.origin.y + area.size.height;
  const below = pointer.y + POINTER_BELOW;
  const y = below + size.height <= bottom ? below : pointer.y - POINTER_ABOVE - size.height;
  return clampOrigin({ x, y }, area, size);
}

function clampOrigin(point: Point, area: Rect, size: Rect["size"]): Point {
  const axis = (value: number, low: number, high: number) => {
    const wholeLow = Math.ceil(low);
    const wholeHigh = Math.floor(high);
    return wholeLow <= wholeHigh
      ? Math.min(wholeHigh, Math.max(wholeLow, Math.round(value)))
      : Math.min(Math.max(low, high), Math.max(low, value));
  };
  return {
    x: axis(point.x, area.origin.x, area.origin.x + area.size.width - size.width),
    y: axis(point.y, area.origin.y, area.origin.y + area.size.height - size.height),
  };
}

/** A silent waveform. */
export function silentWave(bars = WAVE_BARS): number[] {
  return new Array<number>(bars).fill(0);
}

/** The waveform after one more reading: the newest level enters on the right and the oldest leaves on the left. */
export function pushLevel(history: number[], level: number, bars = WAVE_BARS): number[] {
  const clean = Number.isFinite(level) ? Math.min(1, Math.max(0, level)) : 0;
  const next = [...history, clean];
  if (next.length >= bars) return next.slice(next.length - bars);
  return [...silentWave(bars - next.length), ...next];
}

/**
 * A bar's height for a meter level (0..1 over -60..0 dBFS). Room noise
 * (below about -48 dBFS) stays flat and speech (-35 to -12 dBFS) fills
 * most of the height; the bars taper toward both ends of the pill.
 */
export function barHeight(level: number, index: number, bars = WAVE_BARS): number {
  const taper = 0.6 + 0.4 * Math.sin((Math.PI * (index + 0.5)) / bars);
  return Math.round(BAR_MIN + (BAR_MAX - BAR_MIN) * voiced(level) * taper);
}

/** A bar's height in Home's microphone panel: the same noise floor as the pill, without the taper. */
export function panelBarHeight(level: number): number {
  return Math.round(PANEL_BAR_MIN + (PANEL_BAR_MAX - PANEL_BAR_MIN) * voiced(level));
}

/** How much of a meter level (0..1) is speech rather than room noise, eased so quiet syllables still show. */
function voiced(level: number): number {
  const clean = Number.isFinite(level) ? level : 0;
  return Math.pow(Math.min(1, Math.max(0, (clean - 0.2) / 0.6)), 0.85);
}

/** Older bars fade out toward the left. */
export function barOpacity(index: number, bars = WAVE_BARS): number {
  if (bars <= 1) return 1;
  return Math.round((0.3 + (0.7 * index) / (bars - 1)) * 100) / 100;
}

/** The resting shape the bars take while the transcript is on its way: a gentle double hump. */
export function processingHeight(index: number, bars = WAVE_BARS): number {
  const wave = 0.5 + 0.5 * Math.sin((2 * Math.PI * 2 * index) / bars - Math.PI / 2);
  return Math.round(BAR_MIN + (BAR_MAX * 0.45 - BAR_MIN) * wave);
}

/** Characters of live transcript the pill draws: always wider than the pill, so the line can slide. */
export const LIVE_CHARS = 160;
/** The last three committed words, which keep a brighter ink than the older ones. */
const RECENT_WORDS = /(?:\S+\s*){1,3}$/;

/** The tail of a live transcript the pill shows, in three inks: older committed words (dimmest),
 * the last few committed words, and the running guess the model may still revise (brightest). */
export interface LiveLine {
  older: string;
  recent: string;
  interim: string;
  /** Words before `older` were left out, so the left edge fades. */
  clipped: boolean;
}

/** The newest `maxChars` characters of `text` (whose first `committedChars` characters, counted in
 * code points as the engine counts them, are committed), starting at a word when one starts in that
 * window, split by ink. Older words leave on the left as new ones arrive on the right. */
export function liveLine(text: string, committedChars: number, maxChars = LIVE_CHARS): LiveLine {
  const chars = Array.from(text);
  const committed = Math.min(chars.length, Math.max(0, Math.floor(committedChars) || 0));
  const space = (c: string | undefined) => c !== undefined && /\s/.test(c);
  let start = Math.max(0, chars.length - Math.max(1, maxChars));
  if (start > 0) {
    let word = start;
    while (word < chars.length && !space(chars[word - 1])) word++;
    if (word < chars.length) start = word;
  }
  while (start < chars.length && space(chars[start])) start++;
  const cut = Math.max(start, committed);
  const settled = chars.slice(start, cut).join("");
  const recent = RECENT_WORDS.exec(settled)?.[0] ?? "";
  return {
    older: settled.slice(0, settled.length - recent.length),
    recent,
    interim: chars.slice(cut).join(""),
    clipped: chars.slice(0, start).some((c) => !space(c)),
  };
}

/** The pill's glass (Smoked Obsidian): one uniform smoked body, a thin light along the inside of the top
 * edge, a thin dark seal just outside, and two tight shadows (a contact line and a short ambient one),
 * so the pill reads sharp on a white page and on a dark one. Blurs stay far inside the window's
 * 24 point margin, so no shadow is ever cut square. */
export const GLASS = {
  body: { alpha: 0.94 },
  /** The inner top highlight: strongest at the top edge, gone by `fade` of the height. */
  highlight: { alpha: 0.2, fade: 0.55, inset: 1.5 },
  /** The dark ring drawn just outside the body. */
  seal: { alpha: 0.6, width: 1 },
  contact: { alpha: 0.5, blur: 2, offsetY: 1 },
  ambient: { alpha: 0.28, blur: 10, offsetY: 3 },
};

/** The farthest a glass shadow reaches below the pill, in points. */
export function glassReach(): number {
  return Math.max(GLASS.contact.blur + GLASS.contact.offsetY, GLASS.ambient.blur + GLASS.ambient.offsetY);
}
