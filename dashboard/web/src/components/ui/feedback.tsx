import type { ReactNode } from "react";
import { CircleAlert, CircleCheck, CircleX, Info, LoaderCircle, RefreshCw, type LucideIcon } from "lucide-react";
import { cn } from "../../lib/cn";
import { ApiError } from "../../lib/api";
import { Button } from "./button";

type AlertTone = "info" | "ok" | "warn" | "fail";
const ALERT: Record<AlertTone, { cls: string; icon: LucideIcon }> = {
  info: { cls: "border-info/30 bg-info-soft text-info", icon: Info },
  ok: { cls: "border-ok/30 bg-ok-soft text-ok", icon: CircleCheck },
  warn: { cls: "border-warn/30 bg-warn-soft text-warn", icon: CircleAlert },
  fail: { cls: "border-fail/30 bg-fail-soft text-fail", icon: CircleX },
};

export function Alert({
  tone = "info",
  title,
  children,
  action,
  className,
}: {
  tone?: AlertTone;
  title?: ReactNode;
  children?: ReactNode;
  action?: ReactNode;
  className?: string;
}) {
  const { cls, icon: Icon } = ALERT[tone];
  return (
    <div
      role={tone === "fail" || tone === "warn" ? "alert" : "status"}
      className={cn("flex gap-3 rounded-lg border px-3 py-2.5 text-sm", cls, className)}
    >
      <Icon aria-hidden className="mt-0.5 size-4 shrink-0" />
      <div className="min-w-0 flex-1">
        {title && <p className="font-medium">{title}</p>}
        {children && <div className={cn("text-fg", !!title && "mt-0.5")}>{children}</div>}
      </div>
      {action && <div className="shrink-0">{action}</div>}
    </div>
  );
}

export function Skeleton({ className }: { className?: string }) {
  return <div aria-hidden className={cn("animate-pulse rounded-md bg-muted motion-reduce:animate-none", className)} />;
}

export function Loading({ label = "Loading…", className }: { label?: string; className?: string }) {
  return (
    <div role="status" className={cn("flex items-center gap-2 p-4 text-sm text-fg-muted", className)}>
      <LoaderCircle aria-hidden className="size-4 animate-spin motion-reduce:animate-none" />
      {label}
    </div>
  );
}

export function LoadingRows({ rows = 4 }: { rows?: number }) {
  return (
    <div role="status" aria-label="Loading" className="space-y-2 p-4">
      {Array.from({ length: rows }, (_, i) => (
        <Skeleton key={i} className="h-6 w-full" />
      ))}
    </div>
  );
}

export function EmptyState({
  icon: Icon,
  title,
  children,
  action,
  className,
}: {
  icon?: LucideIcon;
  title: ReactNode;
  children?: ReactNode;
  action?: ReactNode;
  className?: string;
}) {
  return (
    <div className={cn("flex flex-col items-center justify-center px-6 py-10 text-center", className)}>
      {Icon && (
        <div className="mb-3 rounded-full border border-border bg-surface p-2.5 text-fg-muted">
          <Icon aria-hidden className="size-5" />
        </div>
      )}
      <p className="text-sm font-medium text-fg">{title}</p>
      {children && <div className="mt-1 max-w-sm text-sm text-fg-muted">{children}</div>}
      {action && <div className="mt-4">{action}</div>}
    </div>
  );
}

export function errorMessage(error: unknown): string {
  if (error instanceof ApiError) return error.message;
  if (error instanceof Error) return error.message;
  return "Something went wrong.";
}

export function ErrorState({
  error,
  title = "Could not load this",
  onRetry,
  className,
}: {
  error: unknown;
  title?: string;
  onRetry?(): void;
  className?: string;
}) {
  const backend =
    error instanceof ApiError && (error.code === "backend-unavailable" || error.code === "backend-incompatible");
  return (
    <div className={cn("p-4", className)}>
      <Alert
        tone="fail"
        title={backend ? "Vaultline is not answering" : title}
        action={
          onRetry && (
            <Button size="sm" variant="secondary" onClick={onRetry}>
              <RefreshCw /> Retry
            </Button>
          )
        }
      >
        {errorMessage(error)}
      </Alert>
    </div>
  );
}

/** An honest progress bar: Vaultline does not stream per-file progress, so it is indeterminate. */
export function IndeterminateProgress({ label }: { label: string }) {
  return (
    <div
      role="progressbar"
      aria-label={label}
      aria-busy="true"
      className="relative h-1.5 w-full overflow-hidden rounded-full bg-muted"
    >
      <div className="vl-indeterminate absolute inset-y-0 w-2/5 rounded-full bg-primary" />
    </div>
  );
}
