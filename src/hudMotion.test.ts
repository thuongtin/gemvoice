import { describe, expect, test } from "nsh/test";
import {
  DONE_EXIT_MS,
  DONE_HOLD_MS,
  DONE_MS,
  donePose,
  EXIT_MS,
  exitEase,
  FADE_LEN,
  FrameLoop,
  GLOW_WAITING,
  glowAt,
  hasRtl,
  HudPresence,
  inkRuns,
  LiveMotion,
  LoadingArc,
  LOGO_DIM,
  LOGO_GONE_SCALE,
  LOGO_OUT_MS,
  type Measure,
  pasteConfirmed,
  PILL_HEIGHT,
  PILL_MAX,
  PILL_PAD,
  rtlParagraph,
  shownRtl,
  SPIN_SPAN,
  spinAngle,
  stablePrefix,
  TAPE_ACCEL,
  TAPE_LAG,
  TAPE_SPEED,
  tailDelta,
  tapeSpeed,
  WEIGHT_NEW,
  POP_FROM,
  PopScale,
  VOICE_ATTACK_MS,
  VOICE_KICK,
  VOICE_RELEASE_MS,
  VoiceEnvelope,
  WidthSpring,
  waitingInk,
  waitingLight,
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
  test("the pill's width spring reaches its target and stops", () => {
    const spring = new WidthSpring(PILL_HEIGHT);
    let frames = 0;
    while (spring.step(146, FRAME)) frames++;
    expect(spring.value).toBe(146);
    expect(frames < 30).toBe(true);
  });
});

describe("width spring and pop scale", () => {
  test("a retarget mid-flight keeps the width and its speed", () => {
    const spring = new WidthSpring(PILL_HEIGHT);
    for (let i = 0; i < 4; i++) spring.step(200, FRAME);
    const [value, velocity] = [spring.value, spring.velocity];
    expect(value > PILL_HEIGHT && value < 200).toBe(true);
    spring.step(PILL_HEIGHT, 0);
    expect(spring.value).toBe(value);
    expect(spring.velocity).toBe(velocity);
  });

  test("the pop starts small, overshoots a little, lands on 1 and stops; reduced motion starts at 1", () => {
    const pop = new PopScale();
    pop.enter(false);
    expect(pop.value).toBe(POP_FROM);
    let top = 0;
    let frames = 0;
    while (pop.step(FRAME) && frames < 200) {
      top = Math.max(top, pop.value);
      frames++;
    }
    expect(top > 1).toBe(true);
    expect(top < 1.05).toBe(true);
    expect(pop.value).toBe(1);
    expect(frames < 60).toBe(true);
    pop.enter(true);
    expect(pop.value).toBe(1);
    expect(pop.step(FRAME)).toBe(false);
  });

  test("a restart in mid-pop does not jump the scale", () => {
    const pop = new PopScale();
    pop.enter(false);
    for (let i = 0; i < 5; i++) pop.step(FRAME);
    const before = pop.value;
    pop.enter(false);
    expect(pop.value).toBe(Math.min(before, POP_FROM));
  });
});

describe("voice envelope", () => {
  test("it attacks faster than it releases", () => {
    const rise = new VoiceEnvelope();
    rise.step(1, VOICE_ATTACK_MS);
    const attack = rise.value;
    const fall = new VoiceEnvelope();
    fall.value = 1;
    fall.step(0, VOICE_ATTACK_MS);
    expect(attack > 0.6).toBe(true);
    expect(fall.value > 0.6).toBe(true);
    const slow = new VoiceEnvelope();
    slow.value = 1;
    slow.step(0, VOICE_RELEASE_MS);
    expect(Math.abs(slow.value - Math.exp(-1)) < 1e-9).toBe(true);
    expect(Math.abs(attack - (1 - Math.exp(-1))) < 1e-9).toBe(true);
    expect(attack < 1 - slow.value + 1e-9).toBe(true);
  });

  test("the same time passes the same at any frame rate", () => {
    const at = (hz: number) => {
      const e = new VoiceEnvelope();
      for (let i = 0; i < hz / 10; i++) e.step(0.8, 1000 / hz);
      return e.value;
    };
    expect(Math.abs(at(60) - at(240)) < 1e-9).toBe(true);
  });

  test("a sudden rise kicks and the kick fades; the output stays in 0..1", () => {
    const e = new VoiceEnvelope();
    const first = e.step(1, FRAME);
    expect(Math.abs(e.kick - VOICE_KICK) < 1e-6).toBe(true);
    expect(first <= 1).toBe(true);
    for (let i = 0; i < 30; i++) e.step(1, FRAME);
    expect(e.kick < 1e-3).toBe(true);
    for (const level of [-5, 7, Number.NaN, 0.5]) {
      const out = e.step(level, FRAME);
      expect(out >= 0 && out <= 1).toBe(true);
    }
  });

  test("reduced motion passes the raw level, and reset clears it", () => {
    const e = new VoiceEnvelope();
    expect(e.step(0.7, FRAME, true)).toBe(0.7);
    expect(e.step(0.1, FRAME, true)).toBe(0.1);
    e.step(1, FRAME);
    e.reset();
    expect([e.value, e.kick]).toEqual([0, 0]);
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

  test("a new five-word chunk glides in over many frames, evenly and without overshoot, then stops", () => {
    const motion = new LiveMotion(measure);
    motion.update("xin chào cả nhà", 15);
    runFor(motion, 1000);
    motion.update("xin chào cả nhà hôm nay mình review xong", 15);
    const chunk = motion.hidden;
    expect(chunk).toBe(Array.from(" hôm nay mình review xong").length * 7.5);
    const moves: number[] = [];
    let before = motion.hidden;
    while (motion.step(FRAME)) {
      // Never past the edge: the tape only feeds in what is waiting.
      expect(motion.hidden >= 0 && motion.hidden < before).toBe(true);
      moves.push(before - motion.hidden);
      before = motion.hidden;
    }
    moves.push(before);
    // Not one or two frames: the chunk comes in over about a quarter second at 60 fps.
    expect(moves.length >= 10).toBe(true);
    expect(moves.length * FRAME <= 350).toBe(true);
    for (const move of moves) expect(move > 0 && move <= (tapeSpeed(chunk) * FRAME) / 1000 + 1e-9).toBe(true);
    // Evenly: from one frame to the next the speed changes by at most the tape's acceleration.
    const jolt = (TAPE_ACCEL * FRAME * FRAME) / 1e6 + 1e-9;
    for (let i = 1; i < moves.length - 1; i++) expect(Math.abs(moves[i] - moves[i - 1]) <= jolt).toBe(true);
    expect(motion.hidden).toBe(0);
    expect(motion.settled()).toBe(true);
    expect(motion.step(FRAME)).toBe(false);
  });

  test("the tape cruises at its speed and aims faster with a backlog", () => {
    expect(tapeSpeed(60)).toBe(TAPE_SPEED);
    expect(tapeSpeed(400)).toBe(400 / TAPE_LAG);
    expect(tapeSpeed(-400)).toBe(tapeSpeed(400));
    expect(tapeSpeed(1)).toBe(TAPE_SPEED);
    let last = 0;
    for (let b = 0; b <= 600; b += 3) {
      const v = tapeSpeed(b);
      expect(v >= last).toBe(true);
      last = v;
    }
  });

  test("streamed chunks of 2 to 5 words every 200 to 350 ms are all in view within about 350 ms", () => {
    const next = random(5);
    const words = ["xin", "chào", "cả", "nhà", "hôm", "nay", "mình", "review", "những", "tính", "năng", "tiếng", "Việt"];
    for (let round = 0; round < 20; round++) {
      const motion = new LiveMotion(measure);
      let text = "";
      let now = 0;
      let at = 0;
      // Each chunk's arrival time and where the line's end then was, in points of the whole line.
      const chunks: { at: number; end: number }[] = [];
      let total = 0;
      let revealed = 0;
      let worst = 0;
      while (now < 6000) {
        if (now >= at && at < 5000) {
          const add = Array.from({ length: 2 + next(4) }, () => words[next(words.length)]).join(" ");
          const grown = text ? `${text} ${add}` : add;
          total += measure(Array.from(grown).slice(Array.from(text).length).join(""), WEIGHT_NEW);
          text = grown;
          motion.update(text, 0);
          chunks.push({ at: now, end: total });
          at += 200 + next(151);
        }
        motion.step(FRAME);
        now += FRAME;
        revealed = total - motion.hidden;
        while (chunks.length > 0 && revealed >= chunks[0].end - 1e-6) {
          worst = Math.max(worst, now - chunks[0].at);
          chunks.shift();
        }
      }
      expect(chunks.length).toBe(0);
      expect(worst <= 370).toBe(true);
    }
  });

  test("a running tape stops with its frame loop when the HUD hides", () => {
    let id = 0;
    const pending = new Map<number, (time: number) => void>();
    const motion = new LiveMotion(measure);
    const loop = new FrameLoop(
      (dt) => motion.step(dt),
      (cb) => {
        pending.set(++id, cb);
        return id;
      },
      (handle) => {
        pending.delete(handle);
      },
    );
    motion.update("một hai ba bốn năm", 0);
    loop.start();
    for (let i = 1; i <= 5; i++) for (const [key, cb] of [...pending]) (pending.delete(key), cb(i * FRAME));
    expect(motion.hidden > 0).toBe(true);
    expect(loop.running()).toBe(true);
    loop.stop();
    expect(loop.running()).toBe(false);
    expect(pending.size).toBe(0);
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
    runFor(motion, 1000);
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

describe("loading arc", () => {
  test("the spin angle only grows, one turn per period", () => {
    let last = -Infinity;
    for (let t = 0; t < 5000; t += 7) {
      const a = spinAngle(t);
      expect(a > last).toBe(true);
      last = a;
    }
  });

  test("spins while waiting, then lands forward on the right cap and opens into it", () => {
    const arc = new LoadingArc();
    let last = -Infinity;
    for (let t = 0; t < 1300; t += FRAME) {
      const pose = arc.pose(t, true);
      expect(pose.cap).toBe(0);
      expect(pose.span).toBe(SPIN_SPAN);
      expect(pose.angle > last).toBe(true);
      last = pose.angle;
    }
    // The first words: the arc keeps turning forward, never back, and its light grows into the cap.
    let cap = 0;
    let span = SPIN_SPAN;
    let t = 1300;
    for (; arc.landingAt(t) || t === 1300; t += FRAME) {
      const pose = arc.pose(t, false);
      expect(pose.angle >= last).toBe(true);
      expect(pose.cap >= cap && pose.span >= span).toBe(true);
      last = pose.angle;
      cap = pose.cap;
      span = pose.span;
    }
    expect(t - 1300 <= 400).toBe(true);
    // Landed: a whole number of turns, so the head is at the right, as the half ring of the cap.
    expect(Math.abs(Math.cos(last) - 1) < 0.02).toBe(true);
    expect(arc.pose(t, false)).toEqual({ angle: 0, span: Math.PI, cap: 1 });
    // A new dictation spins again; a HUD that never loaded shows the cap at once.
    arc.reset();
    expect(arc.pose(t, true).cap).toBe(0);
    expect(new LoadingArc().pose(10, false)).toEqual({ angle: 0, span: Math.PI, cap: 1 });
  });
});

describe("loading logo", () => {
  test("breathes with the arc while waiting, at full size and never below its dim alpha", () => {
    const arc = new LoadingArc();
    let low = 1;
    let high = 0;
    for (let t = 0; t < 1800; t += FRAME) {
      arc.pose(t, true);
      const logo = arc.logo(t, true);
      expect(logo.scale).toBe(1);
      expect(logo.alpha >= LOGO_DIM - 1e-9 && logo.alpha <= 1 + 1e-9).toBe(true);
      low = Math.min(low, logo.alpha);
      high = Math.max(high, logo.alpha);
    }
    // It breathes once per turn of the arc.
    expect(high - low > 0.25).toBe(true);
    // Reduced motion: the mark stands still at full strength.
    expect(arc.logo(500, true, true)).toEqual({ alpha: 1, scale: 1 });
  });

  test("shrinks and fades out within LOGO_OUT_MS of the first words, never coming back", () => {
    const arc = new LoadingArc();
    for (let t = 0; t <= 900; t += FRAME) arc.pose(t, true);
    let alpha = 1;
    let scale = 1;
    const start = 900;
    for (let t = start; t <= start + LOGO_OUT_MS + 3 * FRAME; t += FRAME / 2) {
      arc.pose(t, false);
      const logo = arc.logo(t, false);
      expect(logo.alpha <= alpha + 1e-9 && logo.scale <= scale + 1e-9).toBe(true);
      expect(logo.scale >= LOGO_GONE_SCALE - 1e-9).toBe(true);
      alpha = logo.alpha;
      scale = logo.scale;
      if (t >= start + LOGO_OUT_MS) expect(logo.alpha).toBe(0);
    }
    // Halfway it is clearly fading, so the change is seen rather than cut.
    arc.reset();
    for (let t = 0; t <= 900; t += FRAME) arc.pose(t, true);
    arc.pose(900, false);
    const half = arc.logo(900 + LOGO_OUT_MS / 2, false);
    expect(half.alpha > 0.1 && half.alpha < 0.5).toBe(true);
    // A HUD that never loaded, or reduced motion, shows no mark once words come.
    expect(new LoadingArc().logo(10, false).alpha).toBe(0);
    expect(arc.logo(901, false, true).alpha).toBe(0);
  });
});

describe("paste confirmation", () => {
  test("folds, draws the check and flashes the ring, holds it in view, then shrinks and fades", () => {
    let last = donePose(0);
    expect(last.fold).toBe(0);
    expect(last.check).toBe(0);
    expect(last.exit).toBe(0);
    let peak = 0;
    for (let t = 0; t <= DONE_MS + 40; t += FRAME / 4) {
      const pose = donePose(t);
      for (const v of [pose.fold, pose.check, pose.flash, pose.exit]) expect(v >= 0 && v <= 1).toBe(true);
      expect(pose.fold >= last.fold && pose.check >= last.check && pose.exit >= last.exit).toBe(true);
      peak = Math.max(peak, pose.flash);
      last = pose;
    }
    expect(peak > 0.95).toBe(true);
    // The check is whole, the ring closed and nothing fades for at least 280 ms of the hold.
    const whole = 260;
    expect(donePose(whole).check > 0.99 && donePose(whole).fold > 0.99).toBe(true);
    expect(donePose(DONE_HOLD_MS).exit).toBe(0);
    expect(DONE_HOLD_MS >= 280 && DONE_HOLD_MS <= 360).toBe(true);
    expect(DONE_EXIT_MS >= 160 && DONE_EXIT_MS <= 200).toBe(true);
    // The flash is over before the exit begins; the exit ends at DONE_MS.
    expect(donePose(DONE_HOLD_MS).flash).toBe(0);
    expect(donePose(DONE_MS).exit).toBe(1);
    // Reduced motion: the check at once, gone after the hold.
    expect(donePose(0, true)).toEqual({ fold: 1, check: 1, flash: 0, exit: 0 });
    expect(donePose(DONE_MS, true).exit).toBe(1);
  });

  test("confirms only a delivered text", () => {
    for (const message of ["Pasted", "Inserted into the app", "Copied to the clipboard"]) {
      expect(pasteConfirmed({ phase: "idle", message })).toBe(true);
    }
    for (const message of [
      "Cancelled",
      "Copied to the clipboard; allow Accessibility to paste automatically",
      "Could not use the clipboard",
      "Saved to History",
      "",
    ]) {
      expect(pasteConfirmed({ phase: "idle", message })).toBe(false);
    }
    expect(pasteConfirmed({ phase: "pasting", message: "Pasted" })).toBe(false);
    expect(pasteConfirmed({ phase: "idle", message: null })).toBe(false);
  });
});

describe("hud presence", () => {
  /** A fake clock with real ordering: `advance` runs what falls due. */
  function clock() {
    let now = 0;
    let id = 0;
    const due = new Map<number, { at: number; cb: () => void }>();
    return {
      due,
      timers: {
        set: (cb: () => void, ms: number) => {
          due.set(++id, { at: now + ms, cb });
          return id;
        },
        clear: (handle: unknown) => {
          due.delete(handle as number);
        },
      },
      advance(ms: number) {
        now += ms;
        for (const [key, t] of [...due.entries()].sort((a, b) => a[1].at - b[1].at)) {
          if (t.at <= now && due.delete(key)) t.cb();
        }
      },
    };
  }

  test("finalizing, then the paste confirmation, then hidden with no timer left", () => {
    const c = clock();
    let orderedOut = 0;
    const presence = new HudPresence(c.timers, () => orderedOut++);
    presence.show();
    expect(presence.stage).toBe("on");
    presence.leave(true, false);
    expect(presence.stage).toBe("leaving");
    expect(presence.done).toBe(true);
    c.advance(DONE_MS);
    expect(orderedOut).toBe(0);
    c.advance(40);
    expect(orderedOut).toBe(1);
    expect(presence.stage).toBe("rest");
    expect(presence.pending()).toBe(false);
    expect(c.due.size).toBe(0);
    // A second leave without a show does nothing.
    presence.leave(true, false);
    expect(c.due.size).toBe(0);
  });

  test("a new press during the confirmation cuts it, and the old timer never hides the new HUD", () => {
    for (const at of [0, 1, DONE_HOLD_MS / 2, DONE_HOLD_MS, DONE_MS - 1, DONE_MS + 39]) {
      const c = clock();
      let orderedOut = 0;
      const presence = new HudPresence(c.timers, () => orderedOut++);
      presence.show();
      presence.leave(true, false);
      c.advance(at);
      presence.show();
      expect(presence.stage).toBe("on");
      expect(presence.done).toBe(false);
      expect(presence.pending()).toBe(false);
      c.advance(10 * DONE_MS);
      expect(orderedOut).toBe(0);
      expect(presence.stage).toBe("on");
      // The new dictation still leaves on its own schedule.
      presence.leave(false, false);
      c.advance(EXIT_MS + 40);
      expect(orderedOut).toBe(1);
      expect(c.due.size).toBe(0);
    }
  });

  test("a cancel folds quickly; reduced motion without a paste goes at once; cancel leaves no timer", () => {
    const c = clock();
    let orderedOut = 0;
    const presence = new HudPresence(c.timers, () => orderedOut++);
    presence.show();
    presence.leave(false, true);
    expect(orderedOut).toBe(1);
    expect(c.due.size).toBe(0);
    presence.show();
    presence.leave(false, false);
    expect(presence.done).toBe(false);
    presence.cancel();
    expect(c.due.size).toBe(0);
    c.advance(DONE_MS * 2);
    expect(orderedOut).toBe(1);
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

describe("end processing", () => {
  test("the waiting cue moves during both waits, not on errors, idle or reduced motion", () => {
    for (const phase of ["transcribing", "pasting"]) {
      expect(waitingLight(phase, 0, false)).toBe(0);
      expect(waitingLight(phase, 450, false)).toBe(0.5);
      expect(waitingLight(phase, 900, false)).toBe(0);
      expect(waitingLight(phase, 450, true)).toBe(null);
    }
    for (const phase of ["recording", "idle", "error"]) expect(waitingLight(phase, 450, false)).toBe(null);
    expect(waitingInk(0, 0, false)).toBe(1);
    expect(waitingInk(0, 450, false)).toBe(0.3);
    expect(waitingInk(10, 450, false)).toBe(1);
    for (let i = 0; i < 20; i++) expect(waitingInk(i, i * 31, true)).toBe(0.7);
  });

  test("a long final reuses its layout on frames and repeated meter ticks, never across a reset", () => {
    const line = new LiveMotion(measure);
    const text = "word ".repeat(500) + "שלום";
    line.update(text, 0);
    const runs = line.runs;
    runFor(line, 4300, () => {
      line.update(text, 0);
      expect(line.runs === runs).toBe(true);
    });
    expect(line.label.endsWith("שלום")).toBe(true);
    expect(line.rtl).toBe(false);
    line.update("שלום", 0);
    expect(line.rtl).toBe(true);
    line.update("hello", 0);
    expect(line.runs[0].weight).toBe(WEIGHT_NEW);
    line.update("hello", 5);
    expect(line.runs[0].weight).toBe(400);
    line.reset();
    expect(line.label).toBe("");
    expect(line.runs.length).toBe(0);
    expect(line.rtl).toBe(false);
  });
});
