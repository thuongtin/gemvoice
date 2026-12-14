import { describe, expect, test } from "nsh/test";
import {
  CATCH_UP_MS,
  exitEase,
  FADE_LEN,
  FrameLoop,
  GLOW_WAITING,
  glowAt,
  hasRtl,
  inkRuns,
  LiveMotion,
  type Measure,
  PILL_HEIGHT,
  PILL_MAX,
  PILL_PAD,
  rtlParagraph,
  shownRtl,
  springStep,
  stablePrefix,
  tailDelta,
  WEIGHT_NEW,
  WidthSpring,
} from "./hudMotion";

/** A stand-in for the text engine: 7 points a character, 7.5 in the running guess's weight. */
const measure: Measure = (text, weight) => Array.from(text).length * (weight === WEIGHT_NEW ? 7.5 : 7);
const FRAME = 1000 / 60;

/** A small deterministic random source for the property tests. */
function random(seed: number) {
  return (n: number) => {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return seed % n;
  };
}

function runFor(motion: LiveMotion, ms: number, each?: () => void) {
  for (let t = 0; t < ms; t += FRAME) {
    motion.step(FRAME);
    each?.();
  }
}

describe("spring", () => {
  test("a critically damped step settles in the catch-up time without overshooting", () => {
    let [x, v] = [120, 0];
    const omega = 6.64 / (CATCH_UP_MS / 1000);
    let previous = x;
    for (let t = 0; t < CATCH_UP_MS; t += FRAME) {
      [x, v] = springStep(x, v, omega, FRAME / 1000);
      expect(x >= 0).toBe(true);
      expect(x <= previous).toBe(true);
      previous = x;
    }
    expect(x < 120 * 0.02).toBe(true);
  });

  test("a long frame stays stable", () => {
    const [x] = springStep(100, 0, 40, 5);
    expect(Math.abs(x) < 1e-6).toBe(true);
  });

  test("the pill's width spring reaches its target and stops", () => {
    const spring = new WidthSpring(PILL_HEIGHT);
    let frames = 0;
    while (spring.step(146, FRAME)) frames++;
    expect(spring.value).toBe(146);
    expect(frames < 30).toBe(true);
  });
});

describe("live line motion", () => {
  test("starts as a circle and widens around new words without a jump", () => {
    const motion = new LiveMotion(measure);
    expect(motion.width()).toBe(PILL_HEIGHT);
    motion.update("Xin chào", 0);
    // Nothing moves on the update itself: the words wait past the right edge.
    expect(motion.width()).toBe(PILL_HEIGHT);
    expect(motion.hidden).toBe(60);
    let last = motion.width();
    runFor(motion, 400, () => {
      expect(motion.width() >= last).toBe(true);
      last = motion.width();
    });
    expect(motion.settled()).toBe(true);
    expect(motion.width()).toBe(60 + 2 * PILL_PAD);
  });

  test("width stays between the circle and the widest pill, and never jumps on an update", () => {
    const next = random(7);
    const motion = new LiveMotion(measure);
    let text = "";
    for (let round = 0; round < 300; round++) {
      text += `${"abcdế ữ ộĐ".slice(0, 1 + next(9))} `;
      const committed = next(Array.from(text).length + 1);
      const before = motion.width();
      motion.update(text, committed);
      if (round > 0) expect(Math.abs(motion.width() - before) < 1e-6).toBe(true);
      runFor(motion, next(120), () => {
        expect(motion.width() >= PILL_HEIGHT).toBe(true);
        expect(motion.width() <= PILL_MAX).toBe(true);
        expect(motion.fade() >= 0 && motion.fade() <= FADE_LEN).toBe(true);
      });
    }
  });

  test("catches up within about 200 ms, faster when much is waiting, then stops", () => {
    const motion = new LiveMotion(measure);
    motion.update("one two three four five six seven", 33);
    runFor(motion, 1000);
    motion.update("one two three four five six seven eight", 33);
    expect(motion.hidden).toBe(6 * 7.5);
    runFor(motion, 200);
    expect(Math.abs(motion.hidden) < 1).toBe(true);
    runFor(motion, 200);
    expect(motion.settled()).toBe(true);
    expect(motion.step(FRAME)).toBe(false);

    // A burst of 300 points catches up in the same time.
    motion.update(`${"one two three four five six seven eight"} ${"x".repeat(40)}`, 0);
    expect(motion.hidden > 300).toBe(true);
    runFor(motion, 220);
    expect(Math.abs(motion.hidden) < 3).toBe(true);
  });

  test("never lags more than the widest pill", () => {
    const motion = new LiveMotion(measure);
    motion.update("x".repeat(150), 0);
    expect(motion.hidden <= PILL_MAX).toBe(true);
  });

  test("a SMART correction of the tail keeps the stable prefix where it is", () => {
    const next = random(11);
    const words = ["xin", "chao", "chào", "ban", "bạn", "viet", "Việt", "đội", "ngũ", "những", "ộ"];
    for (let round = 0; round < 200; round++) {
      const motion = new LiveMotion(measure);
      const head = Array.from({ length: 2 + next(6) }, () => words[next(words.length)]).join(" ");
      const before = `${head} ${words[next(words.length)]} ${words[next(words.length)]}`;
      const committedBefore = next(Array.from(before).length + 1);
      motion.update(before, committedBefore);
      runFor(motion, next(300));
      const after = `${head} ${words[next(words.length)]}`;
      const committedAfter = Math.min(committedBefore, Array.from(head).length);
      // The line is right-aligned with its right end `hidden` past the edge, so the stable prefix
      // starts at hidden - (whole width). A correction must leave that x where it was.
      const whole = (text: string, committed: number) =>
        tailDelta({ text: "", committed: 0 }, { text, committed }, measure);
      const p = stablePrefix({ text: before, committed: committedBefore }, { text: after, committed: committedAfter });
      const leftBefore = motion.hidden - whole(before, committedBefore);
      motion.update(after, committedAfter);
      expect(Math.abs(motion.hidden - whole(after, committedAfter) - leftBefore) < 1e-6).toBe(true);
      expect(Array.from(after).slice(0, p).join("")).toBe(Array.from(before).slice(0, p).join(""));
      expect(p >= 0).toBe(true);
    }
  });

  test("the stable prefix stops at a changed letter or a changed weight", () => {
    expect(stablePrefix({ text: "xin chao", committed: 0 }, { text: "xin chào", committed: 0 })).toBe(6);
    expect(stablePrefix({ text: "xin chào", committed: 4 }, { text: "xin chào", committed: 8 })).toBe(4);
    expect(stablePrefix({ text: "ok 😀 a", committed: 0 }, { text: "ok 😀 b", committed: 0 })).toBe(5);
  });

  test("the left fade grows only once the line slides out of the pill", () => {
    const motion = new LiveMotion(measure);
    motion.update("x".repeat(60), 60);
    runFor(motion, 600);
    expect(motion.fade()).toBe(0);
    motion.update("x".repeat(68), 68);
    runFor(motion, 600);
    expect(motion.width()).toBe(PILL_MAX);
    expect(motion.fade() > 0 && motion.fade() < FADE_LEN).toBe(true);
    motion.update("x".repeat(150), 150);
    runFor(motion, 1000);
    expect(motion.fade()).toBe(FADE_LEN);
  });

  test("an empty transcript folds back into the circle; reduced motion lands at once", () => {
    const motion = new LiveMotion(measure);
    motion.update("hello there", 0);
    motion.update("", 0);
    expect(motion.width()).toBe(PILL_HEIGHT);
    expect(motion.settled()).toBe(true);
    const still = new LiveMotion(measure, true);
    still.update("hello there", 0);
    expect(still.settled()).toBe(true);
    expect(still.width()).toBe(11 * 7.5 + 2 * PILL_PAD);
  });
});

describe("inks", () => {
  test("committed words and the guess get their own runs, oldest first", () => {
    const runs = inkRuns("một hai ba bốn năm sáu", 15);
    expect(runs.map((run) => run.text).join("")).toBe("một hai ba bốn năm sáu");
    expect(runs[runs.length - 1]).toEqual({ text: "năm sáu", weight: WEIGHT_NEW, color: "#FFFFFF" });
  });

  test("a right-to-left line stays one run, so the text engine keeps its reading order", () => {
    for (const text of ["שלום עולם מה שלומך", "مرحبا بالعالم كيف حالك", "ok שלום"]) {
      expect(hasRtl(text)).toBe(true);
      const runs = inkRuns(text, 6);
      expect(runs.length).toBe(1);
      expect(runs[0].text).toBe(text);
    }
    expect(hasRtl("Xin chào đội ngũ")).toBe(false);
    // The motion measures it the same way it is drawn, so the slide still lands exactly.
    const motion = new LiveMotion(measure);
    motion.update("שלום עולם", 4);
    expect(motion.hidden).toBe(motion.textWidth);
  });

  test("the paragraph direction follows the first letter", () => {
    expect(rtlParagraph("שלום עולם")).toBe(true);
    expect(rtlParagraph("  123 مرحبا ok")).toBe(true);
    expect(rtlParagraph("ok שלום")).toBe(false);
    expect(rtlParagraph("Xin chào")).toBe(false);
    expect(rtlParagraph("123 ...")).toBe(false);
  });

  test("the direction follows the shown tail once a right-to-left start scrolls away", () => {
    const english = "The new deadline is Friday and the review is next week. ".repeat(4).trim();
    const text = `שלום ${english}`;
    const committed = Array.from(text).length;
    expect(rtlParagraph(text)).toBe(true);
    // The shown line keeps only the newest words, all English: drawn left to right in age inks.
    expect(shownRtl(text, committed)).toBe(false);
    const runs = inkRuns(text, committed);
    expect(runs.length > 1).toBe(true);
    expect(runs.some((run) => hasRtl(run.text))).toBe(false);
    // The motion measures the same runs it draws, so the line settles with its newest end in view.
    const motion = new LiveMotion(measure);
    motion.update(text, committed);
    expect(motion.textWidth).toBe(runs.reduce((sum, run) => sum + measure(run.text, run.weight), 0));
    expect(shownRtl("שלום עולם", 4)).toBe(true);
  });

  test("an overflowing right-to-left line keeps its newest words in view", () => {
    // Drawn mirrored: the line's visual left (its logical end) sits at the inner left edge minus
    // `hidden`, so once the slide settles the newest words start right at that edge.
    const motion = new LiveMotion(measure);
    const long = "שלום עולם מה שלומך היום ".repeat(4).trim();
    motion.update(long, Array.from(long).length);
    runFor(motion, 400);
    const next = `${long} תודה רבה`;
    motion.update(next, Array.from(long).length);
    // Nothing on screen jumps: the old text stays where it was.
    expect(motion.hidden).toBe(measure(" תודה רבה", 400));
    runFor(motion, 400);
    expect(motion.settled()).toBe(true);
    expect(motion.overflow() > 0).toBe(true);
    expect(motion.fade() > 0).toBe(true);
    // The newest word's visual left is at the inner left edge, inside the clip.
    expect(motion.hidden).toBe(0);
  });
});

describe("glow and exit", () => {
  test("the glow stays in 0..1, pulses while finalizing and is full while pasting", () => {
    for (let t = 0; t < 3000; t += 37) {
      for (const phase of ["recording", "transcribing"]) {
        const g = glowAt({ phase, level: (t % 100) / 100, lag: t % 80, nowMs: t, still: false });
        expect(g >= 0 && g <= 1).toBe(true);
      }
    }
    const pulse = [0, 225, 450, 675].map((nowMs) => glowAt({ phase: "transcribing", level: 0, lag: 0, nowMs, still: false }));
    expect(Math.max(...pulse) - Math.min(...pulse) > 0.3).toBe(true);
    expect(glowAt({ phase: "pasting", level: 0, lag: 0, nowMs: 0, still: false })).toBe(1);
    // While the microphone starts the ring stays dim and still; once it listens it is brighter.
    const waiting = [0, 400, 800].map((nowMs) => glowAt({ phase: "recording", level: 0, lag: 0, nowMs, still: false, ready: false }));
    expect(waiting).toEqual([GLOW_WAITING, GLOW_WAITING, GLOW_WAITING]);
    expect(glowAt({ phase: "recording", level: 0, lag: 0, nowMs: 0, still: false, ready: true }) > GLOW_WAITING * 2).toBe(true);
    expect(glowAt({ phase: "transcribing", level: 0, lag: 0, nowMs: 300, still: true })).toBe(0.75);
  });

  test("the exit runs from 0 to 1", () => {
    expect(exitEase(-5)).toBe(0);
    expect(exitEase(90) > 0 && exitEase(90) < 1).toBe(true);
    expect(exitEase(500)).toBe(1);
  });
});

describe("frame loop", () => {
  /** A fake display link: frames run only when the test says. */
  function display() {
    let id = 0;
    const pending = new Map<number, (time: number) => void>();
    return {
      pending,
      raf: (cb: (time: number) => void) => {
        pending.set(++id, cb);
        return id;
      },
      caf: (handle: number) => {
        pending.delete(handle);
      },
      frame(time: number) {
        const due = [...pending.values()];
        pending.clear();
        for (const cb of due) cb(time);
      },
    };
  }

  test("runs while something moves and leaves no frame behind once it rests", () => {
    const link = display();
    let left = 3;
    const seen: number[] = [];
    const loop = new FrameLoop((dt) => {
      seen.push(dt);
      return --left > 0;
    }, link.raf, link.caf);
    loop.start();
    loop.start();
    expect(link.pending.size).toBe(1);
    for (let i = 1; i <= 5; i++) link.frame(i * FRAME);
    expect(seen.length).toBe(3);
    expect(Math.abs(seen[1] - FRAME) < 1e-6).toBe(true);
    expect(loop.running()).toBe(false);
    expect(link.pending.size).toBe(0);
  });

  test("hiding stops it at once, with no timer left", () => {
    const link = display();
    let frames = 0;
    const loop = new FrameLoop(() => {
      frames++;
      return true;
    }, link.raf, link.caf);
    loop.start();
    link.frame(16);
    link.frame(33);
    loop.stop();
    expect(loop.running()).toBe(false);
    expect(link.pending.size).toBe(0);
    link.frame(50);
    expect(frames).toBe(2);
    loop.stop();
    expect(link.pending.size).toBe(0);
  });
});
