import { describe, expect, test } from "nsh/test";
import { REST_DISTANCE, solveSpring, Spring, SPRING_POP, SPRING_WIDTH, springParams } from "./spring";

const SPECS = [
  { duration: 0.3, bounce: 0.4 },
  { duration: 0.2, bounce: 0 },
  { duration: 0.25, bounce: -0.5 },
];

function run(spring: Spring, seconds: number, hz: number) {
  const n = Math.round(seconds * hz);
  for (let i = 0; i < n; i++) spring.step(1 / hz);
}

describe("analytical spring", () => {
  test("the three regimes follow from bounce", () => {
    expect(springParams({ duration: 0.3, bounce: 0.4 }).zeta < 1).toBe(true);
    expect(springParams({ duration: 0.3, bounce: 0 }).zeta).toBe(1);
    expect(springParams({ duration: 0.3, bounce: -0.5 }).zeta > 1).toBe(true);
  });

  test("a step is a semigroup: two steps equal one long step", () => {
    for (const spec of SPECS) {
      const { omega, zeta } = springParams(spec);
      for (const [a, b] of [
        [0.013, 0.021],
        [0.05, 0.2],
        [0.001, 0.4],
      ]) {
        const [x1, v1] = solveSpring(40, -30, omega, zeta, a);
        const [x2, v2] = solveSpring(x1, v1, omega, zeta, b);
        const [x3, v3] = solveSpring(40, -30, omega, zeta, a + b);
        expect(Math.abs(x2 - x3) < 1e-9).toBe(true);
        expect(Math.abs(v2 - v3) < 1e-7).toBe(true);
      }
    }
  });

  test("60, 120 and 240 Hz reach the same place", () => {
    for (const spec of SPECS) {
      const at = (hz: number) => {
        const s = new Spring(0, spec);
        s.retarget(100);
        run(s, 0.25, hz);
        return s;
      };
      const [a, b, c] = [at(60), at(120), at(240)];
      expect(Math.abs(a.value - b.value) < 1e-6).toBe(true);
      expect(Math.abs(b.value - c.value) < 1e-6).toBe(true);
      expect(Math.abs(a.velocity - c.velocity) < 1e-4).toBe(true);
    }
  });

  test("bounce overshoots, critical and over damped do not", () => {
    const peak = (spec: { duration: number; bounce: number }) => {
      const s = new Spring(0, spec);
      s.retarget(100);
      let top = 0;
      for (let i = 0; i < 240; i++) {
        s.step(1 / 240);
        top = Math.max(top, s.value);
      }
      return top;
    };
    expect(peak(SPRING_POP) > 100.5).toBe(true);
    expect(peak(SPRING_WIDTH) <= 100 + 1e-9).toBe(true);
    expect(peak({ duration: 0.25, bounce: -0.5 }) <= 100 + 1e-9).toBe(true);
  });

  test("a retarget in mid-flight keeps position and velocity", () => {
    for (const spec of SPECS) {
      const s = new Spring(0, spec);
      s.retarget(100);
      run(s, 0.06, 120);
      const [value, velocity] = [s.value, s.velocity];
      s.retarget(20);
      expect(s.value).toBe(value);
      expect(s.velocity).toBe(velocity);
      s.step(0);
      expect(s.value).toBe(value);
      // A small step moves continuously, with no jump toward the new target.
      s.step(1 / 240);
      expect(Math.abs(s.value - value) < Math.abs(velocity) / 240 + 2).toBe(true);
    }
  });

  test("it settles on its target and reports rest; a long pause is stable", () => {
    for (const spec of SPECS) {
      const s = new Spring(10, spec);
      s.retarget(60);
      expect(s.settled()).toBe(false);
      run(s, 3, 60);
      expect(s.settled()).toBe(true);
      expect(Math.abs(s.value - 60) < REST_DISTANCE).toBe(true);
      const t = new Spring(0, spec);
      t.retarget(5);
      t.step(500);
      expect(Math.abs(t.value - 5) < 1e-6).toBe(true);
    }
  });

  test("jump lands at rest", () => {
    const s = new Spring(0, SPRING_POP);
    s.retarget(50);
    s.step(0.05);
    s.jump(7);
    expect([s.value, s.target, s.velocity]).toEqual([7, 7, 0]);
    expect(s.settled()).toBe(true);
  });
});
