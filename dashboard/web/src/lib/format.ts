// Formatting helpers. Missing values become "—"; never a made-up number.

export const DASH = "—";

const abs = new Intl.DateTimeFormat(undefined, {
  year: "numeric",
  month: "short",
  day: "numeric",
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  timeZoneName: "short",
});
const shortDate = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" });

export function parseTime(value: string | null | undefined): Date | null {
  if (!value) return null;
  const d = new Date(value);
  return Number.isNaN(d.getTime()) ? null : d;
}

export function absoluteTime(value: string | null | undefined): string {
  const d = parseTime(value);
  return d ? abs.format(d) : DASH;
}

export function dayLabel(d: Date): string {
  return shortDate.format(d);
}

export function relativeTime(value: string | null | undefined, now: number = Date.now()): string {
  const d = parseTime(value);
  if (!d) return DASH;
  const diff = Math.round((d.getTime() - now) / 1000);
  const a = Math.abs(diff);
  const fmt = (n: number, unit: string) => {
    const v = Math.round(n);
    const s = `${v} ${unit}${v === 1 ? "" : "s"}`;
    return diff < 0 ? `${s} ago` : `in ${s}`;
  };
  if (a < 45) return diff < 0 ? "just now" : "in a few seconds";
  if (a < 3600) return fmt(a / 60, "minute");
  if (a < 86400) return fmt(a / 3600, "hour");
  if (a < 86400 * 30) return fmt(a / 86400, "day");
  if (a < 86400 * 365) return fmt(a / (86400 * 30), "month");
  return fmt(a / (86400 * 365), "year");
}

export function duration(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return DASH;
  if (ms < 1000) return `${Math.round(ms)} ms`;
  const s = ms / 1000;
  if (s < 60) return `${s < 10 ? s.toFixed(1) : Math.round(s)} s`;
  const m = Math.floor(s / 60);
  const rs = Math.round(s % 60);
  if (m < 60) return rs ? `${m} min ${rs} s` : `${m} min`;
  const h = Math.floor(m / 60);
  const rm = m % 60;
  return rm ? `${h} h ${rm} min` : `${h} h`;
}

export function bytes(n: number | null | undefined): string {
  if (n === null || n === undefined || !Number.isFinite(n)) return DASH;
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = n;
  let i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  return `${i === 0 ? v : v.toFixed(v < 10 ? 1 : 0)} ${units[i]}`;
}

/** `"30 2 * * *" — next occurrence 2026-12-26T02:30:00+00:00` → the ISO time. */
export function nextOccurrence(next: string | null | undefined): string | null {
  if (!next) return null;
  const m = /next occurrence (\S+)/.exec(next);
  return m?.[1] && parseTime(m[1]) ? m[1] : null;
}

export function shortId(id: string, keep = 12): string {
  return id.length > keep + 1 ? `${id.slice(0, keep)}…` : id;
}

export function titleCase(s: string): string {
  return s.replace(/[-_]/g, " ").replace(/^\w/, (c) => c.toUpperCase());
}

/** True when the time is in the future (wall clock; for display only). */
export function isFuture(value: string | null | undefined): boolean {
  const t = parseTime(value);
  return t !== null && t.getTime() > Date.now();
}

/** The epoch milliseconds `days` days ago. */
export function daysAgo(days: number): number {
  return Date.now() - days * 86_400_000;
}
