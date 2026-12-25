import { useMemo, useState } from "react";
import { Download, Search } from "lucide-react";
import { useSelectedApp } from "../lib/app-context";
import { kindLabel, opTime, type AppOp } from "../lib/domain";
import { PageHeader } from "../components/ui/page";
import { Card } from "../components/ui/card";
import { Button } from "../components/ui/button";
import { Alert, ErrorState, LoadingRows } from "../components/ui/feedback";
import { Input, Select } from "../components/ui/form";
import { OpDetailSheet, OpsTable, useAllHistory } from "../components/ops";

const COLUMNS = ["app", "op", "kind", "status", "policy", "started_at", "ended_at", "duration_ms", "exit_code", "category", "level_reached", "snapshot_ids", "message", "imported"] as const;

function csvCell(v: unknown): string {
  const s = Array.isArray(v) ? v.join(" ") : v === null || v === undefined ? "" : String(v);
  // Quote everything; neutralise spreadsheet formulas.
  const safe = /^[=+\-@]/.test(s) ? `'${s}` : s;
  return `"${safe.replace(/"/g, '""')}"`;
}

export function toCsv(ops: AppOp[]): string {
  return [COLUMNS.join(","), ...ops.map((o) => COLUMNS.map((c) => csvCell(o[c as keyof AppOp])).join(","))].join("\n");
}

function download(name: string, type: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type }));
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function HistoryPage() {
  const { apps } = useSelectedApp();
  const history = useAllHistory(apps, 1000);
  const [q, setQ] = useState("");
  const [kind, setKind] = useState("");
  const [status, setStatus] = useState("");
  const [app, setApp] = useState("");
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const [selected, setSelected] = useState<AppOp | null>(null);

  const kinds = useMemo(() => [...new Set(history.ops.map((o) => o.kind))].sort(), [history.ops]);
  const statuses = useMemo(() => [...new Set(history.ops.map((o) => o.status))].sort(), [history.ops]);
  const needle = q.trim().toLowerCase();
  const shown = history.ops.filter((o) => {
    if (kind && o.kind !== kind) return false;
    if (status && o.status !== status) return false;
    if (app && o.app !== app) return false;
    const day = (opTime(o) ?? "").slice(0, 10);
    if (from && (!day || day < from)) return false;
    if (to && (!day || day > to)) return false;
    if (!needle) return true;
    return [o.op, o.message ?? "", o.category ?? "", o.policy ?? "", ...(o.snapshot_ids ?? []), ...(o.reasons ?? [])].some((v) =>
      v.toLowerCase().includes(needle),
    );
  });
  const stamp = new Date().toISOString().slice(0, 10);

  return (
    <>
      <PageHeader
        title="Operation history"
        description="Every backup, verification, restore and prune Vaultline recorded — from the dashboard, the CLI or a schedule."
        actions={
          <>
            <Button variant="secondary" disabled={shown.length === 0} onClick={() => download(`vaultline-history-${stamp}.csv`, "text/csv", toCsv(shown))}>
              <Download /> CSV
            </Button>
            <Button
              variant="secondary"
              disabled={shown.length === 0}
              onClick={() => download(`vaultline-history-${stamp}.json`, "application/json", JSON.stringify(shown, null, 2))}
            >
              <Download /> JSON
            </Button>
          </>
        }
      />
      {history.skipped > 0 && (
        <Alert tone="warn" className="mb-4" title="Some history lines were skipped">
          {history.skipped} line(s) could not be read (damaged, or written by a newer Vaultline).
        </Alert>
      )}
      <Card>
        <div className="grid gap-2 border-b border-border p-3 sm:grid-cols-2 lg:grid-cols-6">
          <div className="relative sm:col-span-2">
            <Search aria-hidden className="pointer-events-none absolute top-2 left-2.5 size-4 text-fg-subtle" />
            <Input aria-label="Search operations" placeholder="Search id, message, snapshot…" value={q} onChange={(e) => setQ(e.target.value)} className="pl-8" />
          </div>
          <Select aria-label="Kind" value={kind} onChange={(e) => setKind(e.target.value)}>
            <option value="">All kinds</option>
            {kinds.map((k) => (
              <option key={k} value={k}>
                {kindLabel(k)}
              </option>
            ))}
          </Select>
          <Select aria-label="Status" value={status} onChange={(e) => setStatus(e.target.value)}>
            <option value="">All statuses</option>
            {statuses.map((s) => (
              <option key={s}>{s}</option>
            ))}
          </Select>
          {apps.length > 1 ? (
            <Select aria-label="Application filter" value={app} onChange={(e) => setApp(e.target.value)}>
              <option value="">All applications</option>
              {apps.map((a) => (
                <option key={a}>{a}</option>
              ))}
            </Select>
          ) : (
            <span className="hidden lg:block" />
          )}
          <div className="flex gap-2">
            <Input type="date" aria-label="From date" value={from} onChange={(e) => setFrom(e.target.value)} />
            <Input type="date" aria-label="To date" value={to} onChange={(e) => setTo(e.target.value)} />
          </div>
        </div>
        <p className="px-4 pt-3 text-xs text-fg-muted" aria-live="polite">
          {history.loading ? "Loading…" : `${shown.length} of ${history.ops.length} operations`}
        </p>
        {history.loading ? (
          <LoadingRows rows={6} />
        ) : history.error ? (
          <ErrorState error={history.error} onRetry={history.refetch} />
        ) : (
          <OpsTable
            label="Operation history"
            ops={shown}
            showApp={apps.length > 1}
            onSelect={(o) => setSelected(o as AppOp)}
            empty={history.ops.length ? "No operation matches these filters." : "No operation recorded yet."}
          />
        )}
      </Card>
      <OpDetailSheet op={selected} onClose={() => setSelected(null)} />
    </>
  );
}
