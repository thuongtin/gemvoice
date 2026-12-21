// Pure formatting helpers shared by the screens (no native calls, so they are unit tested headless).

/** `m:ss` for a duration in milliseconds; negative or non-finite values read as zero. */
export function clock(ms: number): string {
  const total = Number.isFinite(ms) && ms > 0 ? Math.floor(ms / 1000) : 0;
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  return `${minutes}:${seconds < 10 ? "0" : ""}${seconds}`;
}

/** A short duration: `850 ms`, `4.2 s`, `2:05`. */
export function duration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "0 ms";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)} s`;
  return clock(ms);
}

/** A dollar amount small enough for per-request costs: `$0.000123`, `$0.0123`, `$1.23`. */
export function usd(amount: number): string {
  if (!Number.isFinite(amount) || amount <= 0) return "$0.00";
  if (amount < 0.01) return `$${amount.toFixed(6)}`;
  if (amount < 1) return `$${amount.toFixed(4)}`;
  return `$${amount.toFixed(2)}`;
}

/** Relative time against `now`: `just now`, `5 min ago`, `3 h ago`, then the local date. */
export function ago(timestampMs: number, now: number): string {
  const delta = Math.max(0, now - timestampMs);
  if (delta < 45_000) return "just now";
  if (delta < 3_600_000) return `${Math.round(delta / 60_000)} min ago`;
  if (delta < 86_400_000) return `${Math.round(delta / 3_600_000)} h ago`;
  const date = new Date(timestampMs);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

/** The local time of day as `HH:MM`. */
export function timeOfDay(timestampMs: number): string {
  const date = new Date(timestampMs);
  const pad = (n: number) => (n < 10 ? `0${n}` : `${n}`);
  return `${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

const WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** The local calendar day of a timestamp, as a number that sorts and compares (`20261211`). */
export function dayKey(timestampMs: number): number {
  const date = new Date(timestampMs);
  return date.getFullYear() * 10_000 + (date.getMonth() + 1) * 100 + date.getDate();
}

/** A heading for the local day of `timestampMs`: `Today`, `Yesterday`, then `Monday, Dec 8`. */
export function dayLabel(timestampMs: number, now: number): string {
  const day = dayKey(timestampMs);
  if (day === dayKey(now)) return "Today";
  const yesterday = new Date(now);
  yesterday.setDate(yesterday.getDate() - 1);
  if (day === dayKey(yesterday.getTime())) return "Yesterday";
  const date = new Date(timestampMs);
  const label = `${WEEKDAYS[date.getDay()]}, ${MONTHS[date.getMonth()]} ${date.getDate()}`;
  return date.getFullYear() === new Date(now).getFullYear() ? label : `${label}, ${date.getFullYear()}`;
}

/** Items split into runs that share a key, in their original order (history grouped by day). */
export function groupBy<T, K>(items: readonly T[], key: (item: T) => K): { key: K; items: T[] }[] {
  const groups: { key: K; items: T[] }[] = [];
  for (const item of items) {
    const k = key(item);
    const last = groups[groups.length - 1];
    if (last && last.key === k) last.items.push(item);
    else groups.push({ key: k, items: [item] });
  }
  return groups;
}

/** The level meter's fill in percent (0 to 100) for a level between 0 and 1. */
export function meterPercent(level: number): number {
  if (!Number.isFinite(level)) return 0;
  return Math.round(Math.min(1, Math.max(0, level)) * 100);
}

/** A dBFS reading for people: `-23 dB`, or `silent` at the floor. */
export function decibels(dbfs: number): string {
  if (!Number.isFinite(dbfs) || dbfs <= -99) return "silent";
  return `${Math.round(dbfs)} dB`;
}

/** Language codes typed as `en, vi` into a clean list, without blanks or duplicates. */
export function parseLanguages(text: string): string[] {
  const seen = new Set<string>();
  for (const part of text.split(/[\s,;]+/)) {
    const code = part.trim();
    if (code.length > 0) seen.add(code);
  }
  return [...seen];
}

/** "Sounds like" spellings typed as `ốc cà, o ca`: trimmed, without blanks. */
export function parseSpellings(text: string): string[] {
  return text
    .split(/[,;\n]+/)
    .map((part) => part.trim().replace(/\s+/g, " "))
    .filter((part) => part.length > 0);
}

/**
 * The base name of a path, for titles and default export names. A backslash
 * separates only in a Windows path (`C:\...`, `\\server`): macOS names may hold one.
 */
export function baseName(path: string): string {
  const parts = path.split(/^(?:[A-Za-z]:|\\\\)/.test(path) ? /[\\/]/ : "/");
  return parts[parts.length - 1] || path;
}

/** `name.ext` with the extension replaced, for export file names. */
export function withExtension(name: string, extension: string): string {
  const base = baseName(name);
  const dot = base.lastIndexOf(".");
  const stem = dot > 0 ? base.slice(0, dot) : base;
  return `${stem || "transcript"}.${extension}`;
}

/** A human label for a permission state reported by the engine. */
export function accessLabel(state: string): string {
  switch (state) {
    case "granted":
      return "Granted";
    case "denied":
      return "Not allowed";
    default:
      return "Not asked yet";
  }
}

/** The message of whatever a native call threw. */
export function errorText(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === "string") return error;
  return "Something went wrong";
}

/** A tab of a transcribed file's output. */
export type OutputTab = "text" | "timed" | "srt" | "json";

/** Every output tab, with the extension its export uses. */
export const FILE_VIEWS: readonly { value: OutputTab; label: string; extension: string }[] = [
  { value: "text", label: "Text", extension: "txt" },
  { value: "timed", label: "Timestamps", extension: "txt" },
  { value: "srt", label: "SRT", extension: "srt" },
  { value: "json", label: "JSON", extension: "json" },
];

/** The tabs a result offers: timed views only exist with diarization. */
export function fileViews(mode: string): readonly { value: OutputTab; label: string; extension: string }[] {
  return mode === "diarization" ? FILE_VIEWS : FILE_VIEWS.filter((v) => v.value === "text" || v.value === "json");
}

/** The tab to show and export: a choice the result does not offer falls back to Text. */
export function shownView(mode: string, view: OutputTab): OutputTab {
  return fileViews(mode).some((v) => v.value === view) ? view : "text";
}
