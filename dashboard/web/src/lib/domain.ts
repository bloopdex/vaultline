import type { HealthState, HistoryOp, Operation, Status } from "./types";

const ORDER: Record<HealthState, number> = { ok: 0, unknown: 1, warn: 2, fail: 3 };

/** The worst of several health states; no input is "unknown", never "ok". */
export function worstState(states: Array<HealthState | undefined>): HealthState {
  const known = states.filter((s): s is HealthState => !!s);
  if (known.length === 0) return "unknown";
  return known.reduce((a, b) => (ORDER[b] > ORDER[a] ? b : a));
}

export const STATE_LABEL: Record<HealthState, string> = {
  ok: "Healthy",
  warn: "Warning",
  fail: "Failing",
  unknown: "Unknown",
};

/** Verification levels, as docs/verification.md defines them. */
export const LEVELS: Record<number, { short: string; meaning: string }> = {
  1: { short: "L1", meaning: "The backup command succeeded" },
  2: { short: "L2", meaning: "Repository integrity checked (restic check)" },
  3: { short: "L3", meaning: "The repository still holds the recorded snapshot" },
  4: { short: "L4", meaning: "File sources restored and matched the live files" },
  5: { short: "L5", meaning: "SQLite databases restored and passed integrity_check" },
  6: { short: "L6", meaning: "Full recovery rehearsal with application checks" },
};

export function levelNumber(value: string | number | null | undefined): number | null {
  if (value === null || value === undefined) return null;
  if (typeof value === "number") return value;
  const m = /^L?(\d)$/.exec(value);
  return m ? Number(m[1]) : null;
}

/** Plain-language explanations of Vaultline's error categories (docs/exit-codes.md). */
export const CATEGORY_HELP: Record<string, string> = {
  credentials:
    "A secret is missing or the repository rejected it. Check the password source named in the configuration on the server.",
  "lock-busy":
    "Another Vaultline run holds the lock (a scheduled backup, or someone using the CLI). Wait for it to finish and try again.",
  "verification-failed":
    "The data or the repository is suspect. Run a verification from the CLI and inspect the repository before relying on these snapshots.",
  "repository-missing": "The repository does not exist at the configured location.",
  dependency: "restic is missing on the server or older than 0.17.1.",
  timeout: "A step took longer than its configured limit.",
  partial: "The operation finished but something is missing: some source items could not be read.",
  interrupted: "The operation was stopped by a signal before it finished.",
  config: "The configuration is invalid. Run `vaultline validate` on the server.",
  usage: "The request was not valid for this command.",
  "restore-conflict": "Existing files are in the way. Nothing was written. Choose an overwrite mode or clear the destination.",
  "source-unreadable": "A source path could not be read.",
  "dump-failed": "A database dump failed.",
  "hook-failed": "A configured hook command failed.",
  io: "A file could not be read or written on the server.",
  operational: "The operation failed. The message above has the details.",
  internal: "Vaultline hit an internal error. The server log has details.",
};

export function categoryHelp(category: string | null | undefined): string | null {
  if (!category) return null;
  return CATEGORY_HELP[category] ?? null;
}

export const KIND_LABEL: Record<string, string> = {
  backup: "Backup",
  verify: "Verification",
  "restore-preview": "Restore preview",
  restore: "Restore",
  prune: "Retention (prune)",
  import: "Import",
  "state-rebuild": "State rebuild",
  unlock: "Unlock",
};
export const kindLabel = (k: string) => KIND_LABEL[k] ?? k;

export type Tone = "ok" | "warn" | "fail" | "unknown" | "info" | "running";

export function opTone(status: string | null | undefined): Tone {
  switch (status) {
    case "success":
      return "ok";
    case "failed":
      return "fail";
    case "partial":
    case "interrupted":
      return "warn";
    case "running":
      return "running";
    default:
      return "unknown";
  }
}

export function opStatusLabel(status: string | null | undefined): string {
  switch (status) {
    case "success":
      return "Succeeded";
    case "failed":
      return "Failed";
    case "partial":
      return "Partial";
    case "interrupted":
      return "Interrupted";
    case "running":
      return "Running";
    default:
      return status ? status : "Unknown";
  }
}

/** A live operation's displayed status. */
export function liveStatus(op: Operation): string {
  if (op.state === "running") return "running";
  return op.outcome ?? (op.error ? "failed" : "unknown");
}

export interface AppOp extends HistoryOp {
  app: string;
}

/** The time an operation is sorted and charted by: its start, or its end for imported rows. */
export function opTime(op: HistoryOp): string | null {
  return op.started_at ?? op.ended_at ?? null;
}

export function sortOps<T extends HistoryOp>(ops: T[]): T[] {
  return [...ops].sort((a, b) => (opTime(b) ?? "").localeCompare(opTime(a) ?? ""));
}

export interface DayBucket {
  day: string;
  date: Date;
  success: number;
  failed: number;
  other: number;
}

/** Backup outcomes per UTC day for the last `days` days, oldest first. */
export function backupBuckets(ops: HistoryOp[], days = 30, now = Date.now()): DayBucket[] {
  const start = new Date(now);
  start.setUTCHours(0, 0, 0, 0);
  start.setUTCDate(start.getUTCDate() - (days - 1));
  const buckets: DayBucket[] = [];
  for (let i = 0; i < days; i++) {
    const d = new Date(start);
    d.setUTCDate(start.getUTCDate() + i);
    buckets.push({ day: d.toISOString().slice(0, 10), date: d, success: 0, failed: 0, other: 0 });
  }
  const index = new Map(buckets.map((b, i) => [b.day, i]));
  for (const op of ops) {
    if (op.kind !== "backup") continue;
    const t = opTime(op);
    if (!t) continue;
    const i = index.get(t.slice(0, 10));
    if (i === undefined) continue;
    const b = buckets[i]!;
    if (op.status === "success") b.success++;
    else if (op.status === "failed") b.failed++;
    else b.other++;
  }
  return buckets;
}

/** The health of all applications together: the worst of their states. */
export function overallState(statuses: Array<Status | undefined>): HealthState {
  return worstState(statuses.map((s) => s?.health.state));
}
