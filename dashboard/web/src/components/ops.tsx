import { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { CirclePlay, History as HistoryIcon, ShieldCheck, Square, TimerReset } from "lucide-react";
import { useCan } from "../lib/auth";
import {
  invalidateApp,
  useCancelOperation,
  useHistories,
  useOperations,
  useStartOperation,
} from "../lib/queries";
import {
  categoryHelp,
  kindLabel,
  LEVELS,
  opStatusLabel,
  opTime,
  opTone,
  sortOps,
  type AppOp,
} from "../lib/domain";
import { duration, DASH } from "../lib/format";
import type { HistoryOp, Operation, PolicyHealth } from "../lib/types";
import { Button } from "./ui/button";
import { LevelBadge, StatusBadge } from "./ui/badge";
import { ConfirmDialog, Sheet } from "./ui/dialog";
import { Alert, EmptyState, ErrorState, IndeterminateProgress, LoadingRows, errorMessage } from "./ui/feedback";
import { CopyId, KeyValue, Time } from "./ui/data";
import { Table, TBody, Td, Th, THead, Tr } from "./ui/table";
import { Select } from "./ui/form";

/** Every application's history, merged and newest first. */
export function useAllHistory(apps: string[], limit = 200) {
  const results = useHistories(apps, limit);
  // shortcut: re-merged on every render (cheap at a few thousand rows); memoise if histories grow.
  const ops = sortOps(results.flatMap((r, i) => (r.data?.operations ?? []).map((op) => ({ ...op, app: apps[i]! }))));
  return {
    ops,
    loading: results.some((r) => r.isPending),
    error: results.find((r) => r.error)?.error ?? null,
    refetch: () => results.forEach((r) => void r.refetch()),
    skipped: results.reduce((n, r) => n + (r.data?.skipped.malformed ?? 0) + (r.data?.skipped.newer_schema ?? 0), 0),
  };
}

/** Refreshes an application's documents when one of its operations finishes. Mounted once, in the shell. */
export function OperationWatcher() {
  const ops = useOperations();
  const qc = useQueryClient();
  const running = useRef(new Set<string>());
  useEffect(() => {
    const now = new Set<string>();
    for (const op of ops.data ?? []) {
      if (op.state === "running") now.add(op.id);
      else if (running.current.has(op.id)) invalidateApp(qc, op.app);
    }
    running.current = now;
  }, [ops.data, qc]);
  return null;
}

function Elapsed({ op }: { op: Operation }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (op.state !== "running") return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [op.state]);
  const started = Date.parse(op.started_at);
  const ms = op.state === "running" && Number.isFinite(started) ? Math.max(0, now - started) : op.elapsed_seconds * 1000;
  return <span className="tabular-nums">{duration(ms)}</span>;
}

export function RunningOperations({ kinds, app, title = "Running operations" }: { kinds?: string[]; app?: string; title?: string }) {
  const ops = useOperations();
  const cancel = useCancelOperation();
  const canCancel = useCan("operation.cancel");
  const [confirm, setConfirm] = useState<Operation | null>(null);
  const list = (ops.data ?? []).filter(
    (o) => o.state === "running" && (!kinds || kinds.includes(o.kind)) && (!app || o.app === app),
  );
  return (
    <section aria-label={title} className="rounded-lg border border-border bg-bg">
      <div className="flex items-center justify-between border-b border-border px-4 py-3">
        <h2 className="text-sm font-semibold">{title}</h2>
        <span className="text-xs text-fg-muted">{list.length ? `${list.length} running` : "None"}</span>
      </div>
      {ops.isError ? (
        <ErrorState error={ops.error} onRetry={() => void ops.refetch()} />
      ) : ops.isPending ? (
        <LoadingRows rows={1} />
      ) : list.length === 0 ? (
        <p className="px-4 py-3 text-sm text-fg-muted">Nothing is running. Scheduled runs on the server appear in the history when they finish.</p>
      ) : (
        <ul className="divide-y divide-border">
          {list.map((op) => (
            <li key={op.id} className="space-y-2 px-4 py-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2 text-sm">
                  <StatusBadge tone="running" label="Running" />
                  <span className="font-medium">{kindLabel(op.kind)}</span>
                  <span className="text-fg-muted">· {op.app}</span>
                  {op.started_by && <span className="text-fg-muted">· started by {op.started_by}</span>}
                </div>
                <div className="flex items-center gap-3 text-xs text-fg-muted">
                  <span>
                    Elapsed <Elapsed op={op} />
                  </span>
                  {canCancel && (
                    <Button
                      size="sm"
                      variant="outlineDanger"
                      disabled={op.cancel_requested}
                      onClick={() => setConfirm(op)}
                    >
                      <Square /> {op.cancel_requested ? "Cancelling…" : "Cancel"}
                    </Button>
                  )}
                </div>
              </div>
              <IndeterminateProgress label={`${kindLabel(op.kind)} in progress`} />
            </li>
          ))}
        </ul>
      )}
      <ConfirmDialog
        open={!!confirm}
        onOpenChange={(o) => !o && setConfirm(null)}
        title="Cancel this operation?"
        description="Vaultline stops it the way Ctrl-C would and records it as interrupted. A cancelled backup leaves no new snapshot."
        confirmLabel="Cancel operation"
        danger
        pending={cancel.isPending}
        onConfirm={() => {
          if (confirm) cancel.mutate(confirm.id, { onSettled: () => setConfirm(null) });
        }}
      />
    </section>
  );
}

export function OpsTable({
  ops,
  showApp,
  onSelect,
  empty = "No operations recorded yet.",
  label,
}: {
  ops: Array<HistoryOp | AppOp>;
  showApp?: boolean;
  onSelect?(op: HistoryOp | AppOp): void;
  empty?: string;
  label: string;
}) {
  if (ops.length === 0) return <EmptyState icon={HistoryIcon} title={empty} />;
  return (
    <Table label={label}>
      <THead>
        <tr>
          <Th>Status</Th>
          <Th>Operation</Th>
          {showApp && <Th>Application</Th>}
          <Th>Started</Th>
          <Th className="hidden md:table-cell">Duration</Th>
          <Th className="hidden md:table-cell">Level</Th>
          <Th className="hidden lg:table-cell">Detail</Th>
        </tr>
      </THead>
      <TBody>
        {ops.map((op) => (
          <Tr
            key={`${"app" in op ? op.app : ""}-${op.op}`}
            onClick={onSelect ? () => onSelect(op) : undefined}
            tabIndex={onSelect ? 0 : undefined}
            onKeyDown={onSelect ? (e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), onSelect(op)) : undefined}
            aria-label={onSelect ? `${kindLabel(op.kind)} ${opStatusLabel(op.status)}, details` : undefined}
          >
            <Td>
              <StatusBadge tone={opTone(op.status)} label={opStatusLabel(op.status)} />
            </Td>
            <Td>
              <span className="font-medium">{kindLabel(op.kind)}</span>
              {op.imported && <span className="ml-1.5 text-xs text-fg-subtle">imported</span>}
            </Td>
            {showApp && <Td>{"app" in op ? op.app : DASH}</Td>}
            <Td>
              <Time value={opTime(op)} />
            </Td>
            <Td className="hidden tabular-nums md:table-cell">{duration(op.duration_ms)}</Td>
            <Td className="hidden md:table-cell">
              {op.level_reached != null ? <LevelBadge level={op.level_reached} /> : <span className="text-fg-subtle">{DASH}</span>}
            </Td>
            <Td className="hidden max-w-xs truncate text-fg-muted lg:table-cell">
              {op.message ?? op.reasons?.join("; ") ?? (op.snapshot_ids?.[0] ? op.snapshot_ids[0] : DASH)}
            </Td>
          </Tr>
        ))}
      </TBody>
    </Table>
  );
}

export function OpDetailSheet({ op, onClose }: { op: HistoryOp | AppOp | null; onClose(): void }) {
  const help = categoryHelp(op?.category);
  return (
    <Sheet
      open={!!op}
      onOpenChange={(o) => !o && onClose()}
      title={op ? `${kindLabel(op.kind)} — ${opStatusLabel(op.status)}` : ""}
      description={op && "app" in op ? op.app : undefined}
    >
      {op && (
        <div className="space-y-5 p-5">
          {op.status !== "success" && (
            <Alert tone={op.status === "failed" ? "fail" : "warn"} title={op.category ? `Category: ${op.category}` : "This operation did not succeed"}>
              {op.message && <p>{op.message}</p>}
              {help && <p className="mt-1 text-fg-muted">{help}</p>}
            </Alert>
          )}
          {op.kind === "backup" && op.status === "success" && (
            <Alert tone="info" title="Completed is not the same as recoverable">
              This backup reached {op.level_reached ? `L${op.level_reached} (${LEVELS[op.level_reached]?.meaning})` : "no recorded level"}.
              Only a verification at L3 or higher, or a restore test, shows the data can be brought back.
            </Alert>
          )}
          <KeyValue
            items={[
              ["Operation id", <CopyId key="o" id={op.op} keep={28} />],
              ["Policy", op.policy ?? DASH],
              ["Started", op.started_at ? <Time value={op.started_at} /> : <span className="text-fg-subtle">Not recorded{op.imported ? " (imported from 2.x)" : ""}</span>],
              ["Ended", <Time key="e" value={op.ended_at} />],
              ["Duration", duration(op.duration_ms)],
              ["Exit code", op.exit_code ?? DASH],
              ["Level reached", op.level_reached != null ? <LevelBadge key="l" level={op.level_reached} /> : DASH],
              ["Attempt", op.attempt ?? DASH],
              [
                "Snapshots",
                op.snapshot_ids?.length ? (
                  <span key="s" className="flex flex-col gap-1">
                    {op.snapshot_ids.map((id) => (
                      <CopyId key={id} id={id} keep={28} />
                    ))}
                  </span>
                ) : (
                  DASH
                ),
              ],
            ]}
          />
          {op.reasons && op.reasons.length > 0 && (
            <div>
              <h3 className="mb-1 text-xs font-medium text-fg-muted">Notes</h3>
              <ul className="list-disc space-y-1 pl-5 text-sm">
                {op.reasons.map((r, i) => (
                  <li key={i}>{r}</li>
                ))}
              </ul>
            </div>
          )}
          <p className="text-xs text-fg-subtle">
            Full logs are in the server journal (for example <code className="font-mono">journalctl -u vaultline-serve</code>, or
            your backup service). Vaultline records every run in its history, whoever started it.
          </p>
        </div>
      )}
    </Sheet>
  );
}

/** Start a backup or a verification, after a confirmation that names the policy. */
export function StartOperation({
  app,
  kind,
  policies,
}: {
  app: string | undefined;
  kind: "backup" | "verify";
  policies: PolicyHealth[] | undefined;
}) {
  const allowed = useCan(kind === "backup" ? "backup.run" : "verify.run");
  const start = useStartOperation(app);
  const [open, setOpen] = useState(false);
  const [policy, setPolicy] = useState<string>("");
  const [done, setDone] = useState<string | null>(null);
  if (!allowed) return null;
  const names = (policies ?? []).map((p) => p.policy);
  const chosen = policy || names[0] || "";
  const Icon = kind === "backup" ? CirclePlay : ShieldCheck;
  return (
    <>
      <Button variant={kind === "backup" ? "primary" : "secondary"} disabled={!app} onClick={() => (setDone(null), setOpen(true))}>
        <Icon /> {kind === "backup" ? "Start backup" : "Verify latest"}
      </Button>
      <ConfirmDialog
        open={open}
        onOpenChange={(o) => {
          setOpen(o);
          if (!o) start.reset();
        }}
        title={kind === "backup" ? `Back up ${app} now?` : `Verify the latest snapshot of ${app}?`}
        description={
          kind === "backup"
            ? "Vaultline runs the same backup as the schedule. If another run holds the lock (a scheduled backup, for example), this one is refused as busy and nothing changes."
            : "Vaultline checks the latest snapshot at the policy's verification level. It reads the repository and writes nothing to it."
        }
        confirmLabel={kind === "backup" ? "Start backup" : "Start verification"}
        pending={start.isPending}
        onConfirm={() =>
          start.mutate(
            { kind, ...(chosen ? { policy: chosen } : {}), ...(kind === "verify" ? { snapshot: "latest" } : {}) },
            {
              onSuccess: () => {
                setOpen(false);
                setDone(`${kind === "backup" ? "Backup" : "Verification"} started.`);
              },
            },
          )
        }
      >
        {names.length > 1 && (
          <label className="block text-xs font-medium">
            Policy
            <Select className="mt-1" value={chosen} onChange={(e) => setPolicy(e.target.value)}>
              {names.map((n) => (
                <option key={n}>{n}</option>
              ))}
            </Select>
          </label>
        )}
        {start.error && (
          <Alert tone="fail" className="mt-3">
            {errorMessage(start.error)}
          </Alert>
        )}
      </ConfirmDialog>
      {done && (
        <span role="status" className="flex items-center gap-1 text-xs text-fg-muted">
          <TimerReset aria-hidden className="size-3.5" /> {done}
        </span>
      )}
    </>
  );
}
