import { describe, expect, open, test } from "nsh/test";

describe("HudPill", () => {
  test("a circle waits for words, the line grows and stays through the release", async () => {
    const app = await open("./HudPillPreview.tsx", { platform: "macos", width: 640, height: 240 });
    const controls = ["Next", "Slow", "Stream", "Hide"];
    const texts = () => app.texts().filter((text) => !controls.includes(text) && !text.endsWith(" fps"));
    const words = () => app.accessibility("id:hud-words")?.label ?? null;
    const next = async (until: () => boolean) => {
      await app.press("text:Next");
      await app.waitUntil(until);
    };
    // Silence: an empty circle, no clock and no dot.
    expect(texts()).toEqual([]);
    expect(words()).toBe(null);
    await next(() => words() === "Xin chào");
    await next(() => words() === "Xin chào cả nhà, hôm nay mình review");
    await next(() => words()?.endsWith("những tính năng tiếng Việt mới") === true);
    const long = words();
    // Releasing the key keeps the same words and adds no label, so nothing flickers.
    await next(() => texts().length === 0);
    expect(words()).toBe(long);
    await next(() => words() === long);
    expect(texts()).toEqual([]);
    // Batch mode keeps the waveform and the clock.
    await next(() => texts().includes("0:03"));
    expect(words()).toBe(null);
    await next(() => texts().includes("No microphone input"));
  });
});
