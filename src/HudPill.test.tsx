import { describe, expect, open, test } from "nsh/test";

describe("HudPill", () => {
  test("a circle waits for words, the line grows and stays through the release", async () => {
    const app = await open("./HudPillPreview.tsx", { platform: "macos", width: 640, height: 240 });
    const controls = ["Next", "Slow", "Stream", "Paste", "Hide", "Show", "Stop", "Light", "Dark"];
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

  test("Batch keeps an explicit waiting cue until delivery and stops frames when hidden", async () => {
    const app = await open("./HudPillPreview.tsx", { platform: "macos", width: 640, height: 240 });
    for (let i = 0; i < 6; i++) await app.press("text:Next");
    await app.waitUntil(() => app.texts().includes("0:03"));
    await app.press("text:Next");
    await app.waitUntil(() => app.texts().includes("No microphone input"));
    await app.press("text:Next");
    await app.waitUntil(() => app.texts().includes("Transcribing"));
    await app.press("text:Next");
    await app.waitUntil(() => app.texts().includes("Pasting"));
    await app.press("text:Paste");
    await app.waitUntil(() => app.texts().includes("Show"), { timeout: 4000 });
    await app.waitUntil(() => app.texts().includes("0 fps"), { timeout: 3000 });
  });

  test("the paste confirms, hides the pill and leaves no frame; the next dictation stays shown", async () => {
    const app = await open("./HudPillPreview.tsx", { platform: "macos", width: 640, height: 240 });
    const words = () => app.accessibility("id:hud-words")?.label ?? null;
    const shows = () => app.texts().includes("Hide");
    const fps = () => Number(app.texts().find((text) => text.endsWith(" fps"))?.split(" ")[0] ?? NaN);
    await app.press("text:Next");
    await app.waitUntil(() => words() === "Xin chào");
    await app.press("text:Paste");
    // Finalizing, the paste and the confirmation play out, then the pill is ordered out.
    await app.waitUntil(() => !shows(), { timeout: 4000 });
    expect(words()).toBe(null);
    // Hidden: the frame counter falls to 0 within its next second.
    await app.waitUntil(() => fps() === 0, { timeout: 3000 });
    // The next dictation shows again and no timer left from the last one hides it.
    await app.press("text:Stream");
    await app.waitUntil(() => app.texts().includes("Stop") && shows());
    const start = Date.now();
    await app.waitUntil(() => Date.now() - start > 1500, { timeout: 3000 });
    expect(shows()).toBe(true);
    await app.press("text:Stop");
  });
});
