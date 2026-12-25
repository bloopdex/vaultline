import { useState, type ReactNode } from "react";
import { Check, Copy } from "lucide-react";
import { absoluteTime, relativeTime, shortId, DASH } from "../../lib/format";
import { cn } from "../../lib/cn";
import { Tooltip } from "./menu";

/** A time shown relative, with the absolute time on hover and for assistive technology. */
export function Time({ value, className }: { value: string | null | undefined; className?: string }) {
  if (!value) return <span className={cn("text-fg-subtle", className)}>{DASH}</span>;
  const absolute = absoluteTime(value);
  return (
    <Tooltip content={absolute}>
      <time dateTime={value} className={cn("whitespace-nowrap", className)} title={absolute}>
        {relativeTime(value)}
      </time>
    </Tooltip>
  );
}

/** A monospace identifier, truncated, with a copy button. */
export function CopyId({ id, keep = 12, className }: { id: string | null | undefined; keep?: number; className?: string }) {
  const [copied, setCopied] = useState(false);
  if (!id) return <span className="text-fg-subtle">{DASH}</span>;
  return (
    <span className={cn("inline-flex max-w-full items-center gap-1", className)}>
      <code className="truncate rounded bg-muted px-1 py-0.5 font-mono text-xs text-fg" title={id}>
        {shortId(id, keep)}
      </code>
      <button
        type="button"
        aria-label={`Copy ${id}`}
        className="rounded p-0.5 text-fg-subtle hover:bg-muted hover:text-fg"
        onClick={(e) => {
          e.stopPropagation();
          void navigator.clipboard?.writeText(id).then(() => {
            setCopied(true);
            setTimeout(() => setCopied(false), 1500);
          });
        }}
      >
        {copied ? <Check aria-hidden className="size-3.5" /> : <Copy aria-hidden className="size-3.5" />}
      </button>
    </span>
  );
}

/** A key figure. `value` null renders the reason it is unavailable, never a zero. */
export function Stat({
  label,
  value,
  sub,
  unavailable,
  icon,
  className,
}: {
  label: string;
  value: ReactNode;
  sub?: ReactNode;
  unavailable?: string;
  icon?: ReactNode;
  className?: string;
}) {
  return (
    <div className={cn("min-w-0 rounded-lg border border-border bg-bg p-4", className)}>
      <div className="flex items-center justify-between gap-2 text-xs font-medium text-fg-muted">
        <span>{label}</span>
        {icon}
      </div>
      <div className="mt-2 truncate text-lg font-semibold tracking-tight text-fg">
        {value ?? <span className="text-sm font-medium text-fg-subtle">{unavailable ?? "Not reported"}</span>}
      </div>
      {sub && <div className="mt-1 truncate text-xs text-fg-muted">{sub}</div>}
    </div>
  );
}

export function KeyValue({ items, className }: { items: Array<[ReactNode, ReactNode]>; className?: string }) {
  return (
    <dl className={cn("grid grid-cols-[minmax(8rem,auto)_1fr] gap-x-4 gap-y-2 text-sm", className)}>
      {items.map(([k, v], i) => (
        <div key={i} className="contents">
          <dt className="text-fg-muted">{k}</dt>
          <dd className="min-w-0 break-words text-fg">{v ?? DASH}</dd>
        </div>
      ))}
    </dl>
  );
}
