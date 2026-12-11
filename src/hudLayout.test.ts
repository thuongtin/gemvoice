import { describe, expect, test } from "nsh/test";
import {
  BAR_MAX,
  BAR_MIN,
  barHeight,
  barOpacity,
  flipPointer,
  hudOrigin,
  hudVisible,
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
    expect(pointerOrigin(LAPTOP, { x: 700, y: 400 }, size, 12)).toEqual({ x: 520, y: 412 });
    // Near the bottom it flips above the pointer.
    expect(pointerOrigin(LAPTOP, { x: 700, y: 880 }, size, 12)).toEqual({ x: 520, y: 804 });
    // Near the left and right edges it slides along, never off the display.
    expect(pointerOrigin(LAPTOP, { x: 5, y: 400 }, size, 12)).toEqual({ x: 0, y: 412 });
    expect(pointerOrigin(LAPTOP, { x: 1510, y: 400 }, size, 12)).toEqual({ x: 1152, y: 412 });
    // Under the menu bar it stays below it.
    expect(pointerOrigin(LAPTOP, { x: 700, y: 5 }, size, 12)).toEqual({ x: 520, y: 33 });
    expect(pointerOrigin(EXTERNAL, { x: 2000, y: -118 }, size, 12)).toEqual({ x: 1820, y: -106 });
    // No pointer: the bottom edge.
    expect(pointerOrigin(LAPTOP, null, size, 12)).toEqual(hudOrigin(LAPTOP, size, 12));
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
