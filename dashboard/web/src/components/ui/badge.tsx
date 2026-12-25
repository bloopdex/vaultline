import type { ReactNode } from "react";
import { CircleAlert, CircleCheck, CircleHelp, CircleX, Info, LoaderCircle } from "lucide-react";
import { cn } from "../../lib/cn";
import type { Tone } from "../../lib/domain";
import { LEVELS, levelNumber } from "../../lib/domain";

const TONE: Record<Tone, string> = {
  ok: "bg-ok-soft text-ok border-ok/25",
  warn: "bg-warn-soft text-warn border-warn/25",
  fail: "bg-fail-soft text-fail border-fail/25",
  unknown: "bg-unknown-soft text-unknown border-unknown/25",
  info: "bg-info-soft text-info border-info/25",
  running: "bg-primary-soft text-primary border-primary/25",
};
const ICON: Record<Tone, typeof CircleCheck> = {
  ok: CircleCheck,
  warn: CircleAlert,
  fail: CircleX,
  unknown: CircleHelp,
  info: Info,
  running: LoaderCircle,
};

export function Badge({ tone = "unknown", children, className }: { tone?: Tone; children: ReactNode; className?: string }) {
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 text-xs font-medium whitespace-nowrap",
        TONE[tone],
        className,
      )}
    >
      {children}
    </span>
  );
}

/** A status with icon and text: never color alone. */
export function StatusBadge({ tone, label, className }: { tone: Tone; label: string; className?: string }) {
  const Icon = ICON[tone];
  return (
    <Badge tone={tone} className={className}>
      <Icon aria-hidden className={cn("size-3.5", tone === "running" && "animate-spin motion-reduce:animate-none")} />
      {label}
    </Badge>
  );
}

export function StatusDot({ tone, className }: { tone: Tone; className?: string }) {
  const color: Record<Tone, string> = {
    ok: "bg-ok",
    warn: "bg-warn",
    fail: "bg-fail",
    unknown: "bg-unknown",
    info: "bg-info",
    running: "bg-primary",
  };
  return <span aria-hidden className={cn("inline-block size-2 shrink-0 rounded-full", color[tone], className)} />;
}

/** A verification level (L1–L6), with its meaning in the title. */
export function LevelBadge({ level }: { level: string | number | null | undefined }) {
  const n = levelNumber(level);
  if (n === null) return <Badge tone="unknown">Not verified</Badge>;
  const tone: Tone = n >= 3 ? "ok" : n === 2 ? "info" : "warn";
  return (
    <span title={LEVELS[n]?.meaning}>
      <Badge tone={tone}>
        L{n}
        <span className="sr-only">: {LEVELS[n]?.meaning}</span>
      </Badge>
    </span>
  );
}

/** Vaultline's own recoverability verdict for a policy (status.health.policies[].recoverable). */
export function RecoverableBadge({ value }: { value: string | null | undefined }) {
  if (value === "yes") return <StatusBadge tone="ok" label="Recoverable" />;
  if (value === "no") return <StatusBadge tone="fail" label="Not recoverable" />;
  return <StatusBadge tone="unknown" label="Recoverability unknown" />;
}
