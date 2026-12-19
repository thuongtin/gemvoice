// Pure helpers for the Phones card in Settings: the pairing countdown, the
// QR modules and how a paired phone is described.

/** Modules of light margin around a QR code (the standard quiet zone). */
export const QR_QUIET = 4;

/** `m:ss` left in a pairing window, `0:00` once it has passed. */
export function pairingLeft(expiresMs: number, now: number): string {
  const seconds = Math.max(0, Math.ceil((expiresMs - now) / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

/** The dark modules of a QR code sent as `0`/`1` rows, as `[column, row]` pairs. */
export function qrDark(size: number, modules: string): [number, number][] {
  const out: [number, number][] = [];
  if (size <= 0 || modules.length !== size * size) return out;
  for (let i = 0; i < modules.length; i++) {
    if (modules[i] === "1") out.push([i % size, Math.floor(i / size)]);
  }
  return out;
}

/** One line under a paired phone's name. */
export function phoneLine(connected: boolean, seenMs: number, ago: (ms: number) => string): string {
  if (connected) return "Connected";
  return seenMs > 0 ? `Last connected ${ago(seenMs)}` : "Not connected yet";
}
