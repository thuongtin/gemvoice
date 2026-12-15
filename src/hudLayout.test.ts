import { describe, expect, test } from "nsh/test";
import {
  BAR_MAX,
  BAR_MIN,
  barHeight,
  barOpacity,
  flipPointer,
  GLASS,
  glassReach,
  HUD_GAP,
  HUD_SIZE,
  hudOrigin,
  hudVisible,
  LIVE_CHARS,
  liveLine,
  PANEL_BAR_MAX,
  PANEL_BAR_MIN,
  panelBarHeight,
  pointerOrigin,
  processingHeight,
  pushLevel,
  screenAt,
  silentWave,
  WAVE_BARS,
} from "./hudLayout";
import { PILL_HEIGHT } from "./hudMotion";

const rect = (x: number, y: number, width: number, height: number) => ({ origin: { x, y }, size: { width, height } });

/** A 1512x982 laptop as primary, and a 2560x1440 display on its right whose top is 200 points higher. */
const LAPTOP = { bounds: rect(0, 0, 1512, 982), visibleBounds: rect(0, 33, 1512, 880), primary: true };
const EXTERNAL = { bounds: rect(1512, -200, 2560, 1440), visibleBounds: rect(1512, -175, 2560, 1415), primary: false };
const SCREENS = [LAPTOP, EXTERNAL];

describe("hud layout", () => {
  test("the press is visible before audio; cancellation and error expiry hide it", () => {
    for (const hudPosition of ["pointer", "bottom", "top"]) {
      const visible = (phase: string, error?: string) => hudVisible({ phase, hudPosition, error });
      expect(visible("recording")).toBe(true);
      expect(visible("cancelling")).toBe(false);
      expect(visible("error", "Open failed")).toBe(true);
      expect(visible("error")).toBe(false);
      expect(visible("idle")).toBe(false);
    }
    for (const phase of ["recording", "transcribing", "pasting", "error"]) {
      expect(hudVisible({ phase, hudPosition: "hidden", error: "Open failed" })).toBe(false);
    }
  });

  test("pointer flips from Cocoa coordinates and picks its display", () => {
    expect(flipPointer({ x: 100, y: 982 }, SCREENS)).toEqual({ x: 100, y: 0 });
    const onExternal = flipPointer({ x: 2000, y: 1100 }, SCREENS);
    expect(onExternal).toEqual({ x: 2000, y: -118 });
    expect(screenAt(SCREENS, onExternal)).toBe(EXTERNAL);
    expect(screenAt(SCREENS, { x: 9000, y: 9000 })).toBe(LAPTOP);
    expect(screenAt(SCREENS, null)).toBe(LAPTOP);
    expect(flipPointer({ x: Number.NaN, y: 0 }, SCREENS)).toBe(null);
    expect(flipPointer({ x: 0, y: 0 }, [])).toBe(null);
  });

  test("the window sits centered above the visible area's bottom", () => {
    expect(hudOrigin(LAPTOP, { width: 360, height: 72 }, 12)).toEqual({ x: 576, y: 829 });
    expect(hudOrigin(EXTERNAL, { width: 360, height: 72 }, 12)).toEqual({ x: 2612, y: 1156 });
    expect(hudOrigin(undefined, { width: 360, height: 72 }, 12)).toEqual({ x: 0, y: 0 });
    expect(hudOrigin(LAPTOP, { width: 360, height: 72 }, 12, "top")).toEqual({ x: 576, y: 45 });
    expect(hudOrigin(EXTERNAL, { width: 360, height: 72 }, 12, "top")).toEqual({ x: 2612, y: -163 });
  });

  test("the window follows the pointer and stays inside the visible area", () => {
    const size = { width: 360, height: 72 };
    expect(pointerOrigin(LAPTOP, { x: 700, y: 400 }, size, 12)).toEqual({ x: 520, y: 400 });
    // Near the bottom it flips above the pointer.
    expect(pointerOrigin(LAPTOP, { x: 700, y: 880 }, size, 12)).toEqual({ x: 520, y: 808 });
    // Near the left and right edges it slides along, never off the display.
    expect(pointerOrigin(LAPTOP, { x: 5, y: 400 }, size, 12)).toEqual({ x: 0, y: 400 });
    expect(pointerOrigin(LAPTOP, { x: 1510, y: 400 }, size, 12)).toEqual({ x: 1152, y: 400 });
    // Under the menu bar it stays below it.
    expect(pointerOrigin(LAPTOP, { x: 700, y: 5 }, size, 12)).toEqual({ x: 520, y: 33 });
    expect(pointerOrigin(EXTERNAL, { x: 2000, y: -118 }, size, 12)).toEqual({ x: 1820, y: -118 });
    // No pointer: the bottom edge.
    expect(pointerOrigin(LAPTOP, null, size, 12)).toEqual(hudOrigin(LAPTOP, size, 12));
  });

  test("fractional work areas never round the HUD outside a safe edge", () => {
    const display = { ...EXTERNAL, visibleBounds: rect(-799.6, -120.4, 800.1, 720.2) };
    const size = { width: 600, height: 88 };
    expect(pointerOrigin(display, { x: -900, y: -250 }, size, 0)).toEqual({ x: -799, y: -120 });
    expect(hudOrigin(display, size, 0, "bottom").y).toBe(511);
    expect(hudOrigin({ ...display, visibleBounds: rect(10, 20, 300, 50) }, size, 0)).toEqual({ x: 10, y: 20 });
  });

  test("the waveform rolls left and keeps its length", () => {
    let wave = silentWave();
    expect(wave.length).toBe(WAVE_BARS);
    wave = pushLevel(wave, 0.7);
    expect(wave.length).toBe(WAVE_BARS);
    expect(wave[WAVE_BARS - 1]).toBe(0.7);
    wave = pushLevel(wave, 2);
    expect(wave[WAVE_BARS - 1]).toBe(1);
    expect(wave[WAVE_BARS - 2]).toBe(0.7);
    expect(pushLevel([], Number.NaN, 4)).toEqual([0, 0, 0, 0]);
    expect(pushLevel([0.1, 0.2, 0.3, 0.4], 0.5, 4)).toEqual([0.2, 0.3, 0.4, 0.5]);
  });

  test("bars stay flat on room noise and fill on speech", () => {
    const middle = Math.floor(WAVE_BARS / 2);
    expect(barHeight(0, middle)).toBe(BAR_MIN);
    expect(barHeight(0.15, middle)).toBe(BAR_MIN);
    expect(barHeight(1, middle)).toBeLessThanOrEqual(BAR_MAX);
    expect(barHeight(0.75, middle)).toBeGreaterThan(barHeight(0.45, middle));
    expect(barHeight(1, 0)).toBeLessThan(barHeight(1, middle));
    expect(barHeight(Number.NaN, middle)).toBe(BAR_MIN);
  });

  test("the panel's bars share the noise floor and use their own range", () => {
    expect(panelBarHeight(0)).toBe(PANEL_BAR_MIN);
    expect(panelBarHeight(0.15)).toBe(PANEL_BAR_MIN);
    expect(panelBarHeight(1)).toBe(PANEL_BAR_MAX);
    expect(panelBarHeight(0.75)).toBeGreaterThan(panelBarHeight(0.45));
    expect(panelBarHeight(Number.NaN)).toBe(PANEL_BAR_MIN);
  });

  test("older bars fade and the resting shape stays in range", () => {
    expect(barOpacity(0)).toBe(0.3);
    expect(barOpacity(WAVE_BARS - 1)).toBe(1);
    expect(barOpacity(0, 1)).toBe(1);
    for (let i = 0; i < WAVE_BARS; i++) {
      expect(processingHeight(i)).toBeGreaterThanOrEqual(BAR_MIN);
      expect(processingHeight(i)).toBeLessThanOrEqual(BAR_MAX);
    }
  });
});

/** A 1000 point tall primary display and, on its left, the display `hud.rs`'s test uses: Cocoa's
 * visible frame (-1000, -100, 1000x800) is (-1000, 300, 1000x800) from the top left. */
const COCOA_PRIMARY = { bounds: rect(0, 0, 1440, 1000), visibleBounds: rect(0, 25, 1440, 975), primary: true };
const COCOA_LEFT = { bounds: rect(-1000, 280, 1000, 840), visibleBounds: rect(-1000, 300, 1000, 800), primary: false };

describe("hud layout matches hud.rs", () => {
  test("the first native frame lands where the overlay puts it", () => {
    const screens = [COCOA_PRIMARY, COCOA_LEFT];
    // A window's top-left origin as Cocoa's bottom-left one.
    const cocoa = (p: { x: number; y: number }) => ({ x: p.x, y: 1000 - p.y - HUD_SIZE.height });
    const pointerAt = (x: number, y: number) => {
      const at = flipPointer({ x, y }, screens);
      return cocoa(pointerOrigin(screenAt(screens, at), at, HUD_SIZE, HUD_GAP));
    };
    expect(HUD_SIZE).toEqual({ width: 600, height: 88 });
    expect(cocoa(hudOrigin(COCOA_LEFT, HUD_SIZE, HUD_GAP))).toEqual({ x: -800, y: -100 });
    expect(cocoa(hudOrigin(COCOA_LEFT, HUD_SIZE, HUD_GAP, "top"))).toEqual({ x: -800, y: 612 });
    expect(pointerAt(-400, 350)).toEqual({ x: -700, y: 262 });
    expect(pointerAt(-990, -95)).toEqual({ x: -1000, y: -95 });
    expect(pointerAt(-10, 600)).toEqual({ x: -600, y: 512 });
  });

  test("the pill keeps 24 points from the Dock and the menu bar", () => {
    const pillInset = (HUD_SIZE.height - PILL_HEIGHT) / 2;
    expect(HUD_GAP + pillInset).toBe(24);
  });
});

describe("live line", () => {
  test("splits a short transcript into its inks", () => {
    const text = "Xin chào team, hôm nay deploy lên production";
    const committed = Array.from("Xin chào team, hôm nay ").length;
    expect(liveLine(text, committed)).toEqual({
      older: "Xin chào ",
      recent: "team, hôm nay ",
      interim: "deploy lên production",
      clipped: false,
    });
    expect(liveLine(text, 0)).toEqual({ older: "", recent: "", interim: text, clipped: false });
    expect(liveLine(text, 999)).toEqual({
      older: "Xin chào team, hôm nay ",
      recent: "deploy lên production",
      interim: "",
      clipped: false,
    });
    expect(liveLine("", 3)).toEqual({ older: "", recent: "", interim: "", clipped: false });
  });

  test("older words leave on the left at a word start", () => {
    const text = "one two three four five six seven eight nine ten eleven twelve thirteen";
    const line = liveLine(text, 0, 20);
    expect(line).toEqual({ older: "", recent: "", interim: "eleven twelve thirteen".slice(7), clipped: true });
    const long = "a".repeat(30);
    expect(liveLine(long, 0, 10).interim).toBe("a".repeat(10));
  });

  test("counts code points as the engine does", () => {
    // An emoji is two UTF-16 units but one character for the engine.
    const text = "ok 😀 xong rồi";
    expect(liveLine(text, 5)).toEqual({ older: "", recent: "ok 😀 ", interim: "xong rồi", clipped: false });
  });

  test("for any transcript the line is its tail, bounded, in order and split at the commit", () => {
    let seed = 42;
    const next = (n: number) => {
      seed = (seed * 1103515245 + 12345) % 2147483648;
      return seed % n;
    };
    const pool = ["Xin", "chào", "deploy", "API", "lên", "production,", "😀", "a", "rất-dài-không-cách", "  ", "\n"];
    for (let run = 0; run < 500; run++) {
      const words = Array.from({ length: next(30) }, () => pool[next(pool.length)]);
      const text = words.join(next(2) ? " " : "");
      const chars = Array.from(text);
      const committed = next(chars.length + 3) - 1;
      const max = 1 + next(LIVE_CHARS + 10);
      const line = liveLine(text, committed, max);
      const shown = line.older + line.recent + line.interim;
      const shownChars = Array.from(shown);
      expect(text.endsWith(shown)).toBe(true);
      expect(shownChars.length).toBeLessThanOrEqual(max);
      expect(line.clipped).toBe(shownChars.length < chars.length && chars.slice(0, chars.length - shownChars.length).some((c) => /\S/.test(c)));
      const uncommitted = chars.slice(Math.min(chars.length, Math.max(0, committed))).join("");
      expect(uncommitted.endsWith(line.interim)).toBe(true);
      if (shownChars.length > Array.from(uncommitted).length) expect(line.interim).toBe(uncommitted);
      expect(/^\s/.test(shown)).toBe(false);
      expect((line.recent.match(/\S+/g) ?? []).length).toBeLessThanOrEqual(3);
    }
  });
});

describe("glass", () => {
  test("shadows are tight and stay inside the window's margin", () => {
    const margin = (HUD_SIZE.height - PILL_HEIGHT) / 2;
    expect(GLASS.contact.blur < GLASS.ambient.blur).toBe(true);
    expect(GLASS.ambient.blur <= 12).toBe(true);
    // Reach below the pill, plus the blur's own spread, never gets to the panel's edge.
    expect(glassReach() + GLASS.ambient.blur < margin).toBe(true);
  });

  test("a bright top highlight fades out, and a dark seal outlines the body", () => {
    expect(GLASS.highlight.alpha > 0 && GLASS.highlight.alpha <= 0.3).toBe(true);
    expect(GLASS.highlight.fade > 0 && GLASS.highlight.fade < 1).toBe(true);
    expect(GLASS.seal.alpha > GLASS.highlight.alpha).toBe(true);
    expect(GLASS.body.alpha > 0.9).toBe(true);
  });
});
