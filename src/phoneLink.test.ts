import { describe, expect, test } from "nsh/test";
import { pairingLeft, phoneLine, qrDark } from "./phoneLink";

describe("phone link helpers", () => {
  test("the pairing countdown rounds up and stops at zero", () => {
    expect(pairingLeft(300_000, 0)).toBe("5:00");
    expect(pairingLeft(61_001, 0)).toBe("1:02");
    expect(pairingLeft(500, 0)).toBe("0:01");
    expect(pairingLeft(0, 10)).toBe("0:00");
  });

  test("QR rows become dark cells and a malformed matrix draws nothing", () => {
    expect(qrDark(2, "1001")).toEqual([
      [0, 0],
      [1, 1],
    ]);
    expect(qrDark(3, "1001")).toEqual([]);
    expect(qrDark(0, "")).toEqual([]);
  });

  test("a phone says whether it is connected", () => {
    const ago = () => "2 min ago";
    expect(phoneLine(true, 5, ago)).toBe("Connected");
    expect(phoneLine(false, 5, ago)).toBe("Last connected 2 min ago");
    expect(phoneLine(false, 0, ago)).toBe("Not connected yet");
  });
});
