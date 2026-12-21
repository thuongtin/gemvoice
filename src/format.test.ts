import { describe, expect, test } from "nsh/test";
import {
  accessLabel,
  ago,
  baseName,
  clock,
  dayKey,
  dayLabel,
  decibels,
  duration,
  errorText,
  groupBy,
  fileViews,
  meterPercent,
  parseLanguages,
  parseSpellings,
  shownView,
  timeOfDay,
  usd,
  withExtension,
} from "./format";

describe("format", () => {
  test("clock and duration", () => {
    expect(clock(0)).toBe("0:00");
    expect(clock(65_400)).toBe("1:05");
    expect(clock(-5)).toBe("0:00");
    expect(clock(Number.NaN)).toBe("0:00");
    expect(duration(850)).toBe("850 ms");
    expect(duration(4200)).toBe("4.2 s");
    expect(duration(125_000)).toBe("2:05");
  });

  test("usd keeps small costs readable", () => {
    expect(usd(0)).toBe("$0.00");
    expect(usd(0.000123)).toBe("$0.000123");
    expect(usd(0.0123)).toBe("$0.0123");
    expect(usd(1.234)).toBe("$1.23");
  });

  test("ago", () => {
    const now = 1_765_000_000_000;
    expect(ago(now - 10_000, now)).toBe("just now");
    expect(ago(now - 5 * 60_000, now)).toBe("5 min ago");
    expect(ago(now - 3 * 3_600_000, now)).toBe("3 h ago");
    expect(ago(now + 1000, now)).toBe("just now");
    // An early morning and a late evening are the same local day, whatever the time zone.
    const later = new Date(2026, 0, 20).getTime();
    expect(ago(new Date(2026, 0, 5, 0, 30).getTime(), later)).toBe("2026-01-05");
    expect(ago(new Date(2026, 0, 5, 23, 30).getTime(), later)).toBe("2026-01-05");
  });

  test("meter and decibels clamp", () => {
    expect(meterPercent(0.5)).toBe(50);
    expect(meterPercent(2)).toBe(100);
    expect(meterPercent(-1)).toBe(0);
    expect(meterPercent(Number.POSITIVE_INFINITY)).toBe(0);
    expect(decibels(-100)).toBe("silent");
    expect(decibels(-23.4)).toBe("-23 dB");
  });

  test("languages parse into a clean list", () => {
    expect(parseLanguages(" vi, en;en  fr ")).toEqual(["vi", "en", "fr"]);
    expect(parseLanguages("")).toEqual([]);
  });

  test("spellings", () => {
    expect(parseSpellings(" ốc cà,  o   ca ;\n,")).toEqual(["ốc cà", "o ca"]);
    expect(parseSpellings("")).toEqual([]);
  });

  test("file names", () => {
    expect(baseName("/a/b/talk.m4a")).toBe("talk.m4a");
    expect(baseName("C:\\Users\\me\\talk.m4a")).toBe("talk.m4a");
    expect(baseName("\\\\nas\\share\\talk.m4a")).toBe("talk.m4a");
    expect(baseName("/a/b/one\\two.m4a")).toBe("one\\two.m4a");
    expect(withExtension("/a/b/talk.m4a", "srt")).toBe("talk.srt");
    expect(withExtension("notes", "txt")).toBe("notes.txt");
    expect(withExtension(".hidden", "txt")).toBe(".hidden.txt");
  });

  test("labels and errors", () => {
    expect(accessLabel("granted")).toBe("Granted");
    expect(accessLabel("denied")).toBe("Not allowed");
    expect(accessLabel("not_determined")).toBe("Not asked yet");
    expect(errorText(new Error("boom"))).toBe("boom");
    expect(errorText("plain")).toBe("plain");
    expect(errorText(42)).toBe("Something went wrong");
  });

  test("days and times in local time", () => {
    const now = new Date(2026, 11, 11, 15, 30).getTime();
    expect(timeOfDay(new Date(2026, 11, 11, 9, 5).getTime())).toBe("09:05");
    expect(dayKey(now)).toBe(20261211);
    expect(dayLabel(new Date(2026, 11, 11, 0, 1).getTime(), now)).toBe("Today");
    expect(dayLabel(new Date(2026, 11, 10, 23, 59).getTime(), now)).toBe("Yesterday");
    expect(dayLabel(new Date(2026, 11, 8, 12, 0).getTime(), now)).toBe("Tuesday, Dec 8");
    expect(dayLabel(new Date(2025, 0, 2, 12, 0).getTime(), now)).toBe("Thursday, Jan 2, 2025");
    const newYear = new Date(2027, 0, 1, 8, 0).getTime();
    expect(dayLabel(new Date(2026, 11, 31, 22, 0).getTime(), newYear)).toBe("Yesterday");
  });

  test("groupBy keeps runs in order", () => {
    const groups = groupBy([1, 1, 2, 3, 3, 1], (n) => n);
    expect(groups.map((g) => g.key)).toEqual([1, 2, 3, 1]);
    expect(groups[0].items).toEqual([1, 1]);
    expect(groupBy([], (n: number) => n)).toEqual([]);
  });

  test("file output tabs follow the result's mode", () => {
    expect(fileViews("diarization").map((v) => v.value)).toEqual(["text", "timed", "srt", "json"]);
    expect(fileViews("vocabulary").map((v) => v.value)).toEqual(["text", "json"]);
    expect(shownView("vocabulary", "srt")).toBe("text");
    expect(shownView("vocabulary", "timed")).toBe("text");
    expect(shownView("vocabulary", "json")).toBe("json");
    expect(shownView("diarization", "srt")).toBe("srt");
  });
});
