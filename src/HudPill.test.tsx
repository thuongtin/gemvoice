import { describe, expect, open, test } from "nsh/test";

describe("HudPill", () => {
  test("live words slide in while recording and stay through the release", async () => {
    const app = await open("./HudPillPreview.tsx", { platform: "macos", width: 600, height: 240 });
    const words = () => app.texts().filter((text) => text !== "Next");
    const next = async (until: (texts: string[]) => boolean) => {
      await app.press("text:Next");
      await app.waitUntil(() => until(words()));
    };
    // Silence: the clock and the waveform, no words yet.
    expect(words()).toEqual(["0:03"]);
    await next((texts) => texts.length === 1 && texts[0] === "Xin chào team, hôm nay mình review");
    // A long line keeps its newest words, starting at a word; the oldest leave on the left.
    await next((texts) => texts.length === 1 && texts[0].endsWith("họp về API mới"));
    const long = words()[0];
    expect(long.startsWith("Xin")).toBe(false);
    expect(long.startsWith("request rồi deploy")).toBe(true);
    // Releasing the key keeps the same words and adds no "Transcribing" label, so nothing flickers.
    await next((texts) => texts.length === 1);
    expect(words()).toEqual([long]);
    await next((texts) => texts.includes("Pasting"));
  });
});
