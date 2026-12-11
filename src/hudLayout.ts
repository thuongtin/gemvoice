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
  const x = Math.round(area.origin.x + (area.size.width - size.width) / 2);
  if (edge === "top") return { x, y: Math.round(area.origin.y + gap) };
  return { x, y: Math.round(area.origin.y + area.size.height - size.height - gap) };
}

/** How far below the pointer's tip the window starts, clearing the arrow; with the pill 10 points
 * inside the window, the pill's top sits 22 points under the tip. */
export const POINTER_BELOW = 12;
/** How far above the pointer's tip the window ends when it flips up near the bottom. */
export const POINTER_ABOVE = 4;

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
  const clamp = (value: number, low: number, high: number) => Math.min(Math.max(value, low), Math.max(low, high));
  const x = clamp(pointer.x - size.width / 2, area.origin.x, area.origin.x + area.size.width - size.width);
  const bottom = area.origin.y + area.size.height;
  const below = pointer.y + POINTER_BELOW;
  const y = below + size.height <= bottom ? below : pointer.y - POINTER_ABOVE - size.height;
  return { x: Math.round(x), y: Math.round(clamp(y, area.origin.y, bottom - size.height)) };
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
