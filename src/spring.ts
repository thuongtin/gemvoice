// An analytical spring for the HUD's motion, set by `duration` and `bounce` as in SwiftUI. The three
// damping regimes (under, critical, over) are solved in closed form, so a step is exact for any frame
// length: `step(a)` then `step(b)` lands where `step(a + b)` does (a semigroup), the path is the same at
// 60, 120 or 240 Hz, and a retarget in mid-flight keeps position and velocity.

/** How a spring behaves: it takes about `duration` seconds for one natural period; `bounce` is 0 for
 * a critically damped spring, positive for an overshooting one (0.5 is lively, near 1 rings on) and
 * negative for a sluggish, overdamped one (-0.5 is slow, -1 very slow). */
export interface SpringSpec {
  duration: number;
  bounce: number;
}

/** The pill's width: critically damped, never overshoots a word. */
export const SPRING_WIDTH: SpringSpec = { duration: 0.21, bounce: 0 };
/** The pill's entrance and restart scale: a touch of overshoot. */
export const SPRING_POP: SpringSpec = { duration: 0.32, bounce: 0.22 };

/** Below this position error (points or scale units) and speed the spring counts as at rest. */
export const REST_DISTANCE = 0.05;
export const REST_SPEED = 0.5;

/** The undamped angular frequency and damping ratio for a spec. */
export function springParams(spec: SpringSpec): { omega: number; zeta: number } {
  const duration = Math.max(spec.duration, 1e-3);
  const bounce = Math.min(Math.max(spec.bounce, -0.999), 0.999);
  const zeta = bounce >= 0 ? 1 - bounce : 1 / (1 + bounce);
  return { omega: (2 * Math.PI) / duration, zeta };
}

/** One exact step of a spring's displacement `x` from its target and velocity `v` over `dt` seconds.
 * Returns the new displacement and velocity. */
export function solveSpring(x: number, v: number, omega: number, zeta: number, dt: number): [number, number] {
  if (dt <= 0) return [x, v];
  if (Math.abs(zeta - 1) < 1e-6) {
    const decay = Math.exp(-omega * dt);
    const b = v + omega * x;
    return [(x + b * dt) * decay, (v - omega * b * dt) * decay];
  }
  if (zeta < 1) {
    const damp = zeta * omega;
    const wd = omega * Math.sqrt(1 - zeta * zeta);
    const decay = Math.exp(-damp * dt);
    const cos = Math.cos(wd * dt);
    const sin = Math.sin(wd * dt);
    const b = (v + damp * x) / wd;
    return [decay * (x * cos + b * sin), decay * (v * cos - ((omega * omega * x + damp * v) / wd) * sin)];
  }
  const root = omega * Math.sqrt(zeta * zeta - 1);
  const r1 = -zeta * omega + root;
  const r2 = -zeta * omega - root;
  const c2 = (v - r1 * x) / (r2 - r1);
  const c1 = x - c2;
  const e1 = Math.exp(r1 * dt);
  const e2 = Math.exp(r2 * dt);
  return [c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2];
}

/** A value that moves to its target as a spring does. `retarget` changes the target only, so position
 * and velocity carry on: rapid press, release, press never jumps a pixel. */
export class Spring {
  velocity = 0;
  target: number;

  constructor(
    public value: number,
    private spec: SpringSpec,
  ) {
    this.target = value;
  }

  /** Moves `dtSeconds` on. Exact: no step size makes it drift or blow up. */
  step(dtSeconds: number): void {
    const { omega, zeta } = springParams(this.spec);
    const [x, v] = solveSpring(this.value - this.target, this.velocity, omega, zeta, dtSeconds);
    this.value = this.target + x;
    this.velocity = v;
  }

  /** Aims at a new target from the current position and velocity. */
  retarget(target: number): void {
    this.target = target;
  }

  /** Whether it is at rest on its target. */
  settled(distance = REST_DISTANCE, speed = REST_SPEED): boolean {
    return Math.abs(this.value - this.target) < distance && Math.abs(this.velocity) < speed;
  }

  /** Lands on `value` at once, at rest. */
  jump(value: number): void {
    this.value = value;
    this.target = value;
    this.velocity = 0;
  }
}
