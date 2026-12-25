import { useMemo, useState, type ReactNode } from "react";
import { Link } from "react-router";
import { Archive, GitCompareArrows, Search } from "lucide-react";
import { useSelectedApp } from "../lib/app-context";
import { useHistory, useSnapshots } from "../lib/queries";
import { kindLabel, levelNumber, opStatusLabel } from "../lib/domain";
import { absoluteTime, DASH, titleCase } from "../lib/format";
import { useCan } from "../lib/auth";
import type { HistoryOp, Snapshot } from "../lib/types";
import { PageHeader } from "../components/ui/page";
import { Card } from "../components/ui/card";
import { Badge, LevelBadge, StatusBadge } from "../components/ui/badge";
import { Button } from "../components/ui/button";
import { CopyId, KeyValue, Time } from "../components/ui/data";
import { Dialog, Sheet } from "../components/ui/dialog";
import { Alert, EmptyState, ErrorState, LoadingRows } from "../components/ui/feedback";
import { Input, Select } from "../components/ui/form";
import { Table, TBody, Td, Th, THead, Tr } from "../components/ui/table";

const sourcesOf = (s: Snapshot) => (s.source_manifest?.entries ?? []).map((e) => e.name);

export function SnapshotsPage() {
  const { app } = useSelectedApp();
  const snapshots = useSnapshots(app);
  const history = useHistory(app, 500);
  const canRestore = useCan("restore.preview");
  const [query, setQuery] = useState("");
  const [source, setSource] = useState("");
  const [level, setLevel] = useState("");
  const [open, setOpen] = useState<Snapshot | null>(null);
  const [picked, setPicked] = useState<string[]>([]);
  const [comparing, setComparing] = useState(false);

  const list = useMemo(
    () => [...(snapshots.data?.snapshots ?? [])].sort((a, b) => b.timestamp.localeCompare(a.timestamp)),
    [snapshots.data],
  );
  const allSources = useMemo(() => [...new Set(list.flatMap(sourcesOf))].sort(), [list]);
  /** Operations that produced or checked a snapshot and did not succeed. */
  const troubled = useMemo(() => {
    const m = new Map<string, HistoryOp[]>();
    for (const op of history.data?.operations ?? []) {
      if (op.status === "success") continue;
      for (const id of op.snapshot_ids ?? []) m.set(id, [...(m.get(id) ?? []), op]);
    }
    return m;
  }, [history.data]);

  const q = query.trim().toLowerCase();
  const shown = list.filter((s) => {
    if (source && !sourcesOf(s).includes(source)) return false;
    const lv = levelNumber(s.integrity?.highest_verified_level);
    if (level === "unverified" && lv !== null) return false;
    if (level && level !== "unverified" && (lv ?? 0) < Number(level)) return false;
    if (!q) return true;
    return [s.id, s.policy, s.engine_snapshot?.snapshot_id ?? "", ...sourcesOf(s)].some((v) => v.toLowerCase().includes(q));
  });

  const toggle = (id: string) =>
    setPicked((p) => (p.includes(id) ? p.filter((x) => x !== id) : p.length >= 2 ? [p[1]!, id] : [...p, id]));
  const compare = picked.map((id) => list.find((s) => s.id === id)).filter((s): s is Snapshot => !!s);

  return (
    <>
      <PageHeader
        title="Snapshots"
        description={`Restore points of ${app ?? "…"} recorded by Vaultline. Snapshots are never deleted from here; retention is applied by the CLI.`}
        actions={
          <Button variant="secondary" disabled={compare.length !== 2} onClick={() => setComparing(true)}>
            <GitCompareArrows /> Compare {compare.length === 2 ? "2" : `(${compare.length}/2)`}
          </Button>
        }
      />
      <Card>
        <div className="flex flex-col gap-2 border-b border-border p-3 md:flex-row md:items-center">
          <div className="relative flex-1">
            <Search aria-hidden className="pointer-events-none absolute top-2 left-2.5 size-4 text-fg-subtle" />
            <Input aria-label="Search snapshots" placeholder="Search id, policy, source…" value={query} onChange={(e) => setQuery(e.target.value)} className="pl-8" />
          </div>
          <Select aria-label="Source" value={source} onChange={(e) => setSource(e.target.value)} className="md:w-44">
            <option value="">All sources</option>
            {allSources.map((s) => (
              <option key={s}>{s}</option>
            ))}
          </Select>
          <Select aria-label="Verification level" value={level} onChange={(e) => setLevel(e.target.value)} className="md:w-44">
            <option value="">Any verification</option>
            <option value="3">L3 or higher</option>
            <option value="2">L2 or higher</option>
            <option value="unverified">Not verified</option>
          </Select>
        </div>
        {snapshots.isPending ? (
          <LoadingRows />
        ) : snapshots.isError ? (
          <ErrorState error={snapshots.error} onRetry={() => void snapshots.refetch()} />
        ) : list.length === 0 ? (
          <EmptyState icon={Archive} title="No snapshot yet">
            Snapshots appear after the first successful backup.
          </EmptyState>
        ) : shown.length === 0 ? (
          <EmptyState icon={Search} title="No snapshot matches these filters" />
        ) : (
          <Table label="Snapshots">
            <THead>
              <tr>
                <Th className="w-8">
                  <span className="sr-only">Compare</span>
                </Th>
                <Th>Taken</Th>
                <Th>Snapshot</Th>
                <Th className="hidden md:table-cell">Policy</Th>
                <Th className="hidden lg:table-cell">Sources</Th>
                <Th>Verified</Th>
                <Th className="hidden md:table-cell">Size</Th>
              </tr>
            </THead>
            <TBody>
              {shown.map((s) => (
                <Tr key={s.id} onClick={() => setOpen(s)}>
                  <Td onClick={(e) => e.stopPropagation()}>
                    <input
                      type="checkbox"
                      aria-label={`Select ${s.id} to compare`}
                      checked={picked.includes(s.id)}
                      onChange={() => toggle(s.id)}
                      className="size-4 accent-[var(--primary)]"
                    />
                  </Td>
                  <Td>
                    <Time value={s.timestamp} />
                  </Td>
                  <Td>
                    <span className="flex items-center gap-2">
                      <CopyId id={s.id} keep={22} />
                      <button
                        type="button"
                        className="text-xs text-primary hover:underline"
                        onClick={(e) => (e.stopPropagation(), setOpen(s))}
                        aria-label={`Details of ${s.id}`}
                      >
                        Details
                      </button>
                      {troubled.has(s.id) && <Badge tone="warn">failed op</Badge>}
                    </span>
                  </Td>
                  <Td className="hidden md:table-cell">{s.policy}</Td>
                  <Td className="hidden lg:table-cell">
                    <span className="flex flex-wrap gap-1">
                      {sourcesOf(s).map((n) => (
                        <Badge key={n} tone="unknown">
                          {n}
                        </Badge>
                      ))}
                    </span>
                  </Td>
                  <Td>
                    <LevelBadge level={s.integrity?.highest_verified_level} />
                  </Td>
                  <Td className="hidden text-fg-subtle md:table-cell">Not reported</Td>
                </Tr>
              ))}
            </TBody>
          </Table>
        )}
      </Card>

      <Sheet open={!!open} onOpenChange={(o) => !o && setOpen(null)} title="Snapshot" description={open?.id}>
        {open && (
          <div className="space-y-5 p-5">
            {troubled.get(open.id)?.map((op) => (
              <Alert key={op.op} tone="warn" title={`${kindLabel(op.kind)} ${opStatusLabel(op.status).toLowerCase()}`}>
                {op.message ?? "An operation involving this snapshot did not succeed."}
              </Alert>
            ))}
            <KeyValue
              items={[
                ["Snapshot id", <CopyId key="i" id={open.id} keep={30} />],
                ["Taken", absoluteTime(open.timestamp)],
                ["Policy", open.policy],
                ["Engine", open.engine_snapshot ? titleCase(open.engine_snapshot.engine) : DASH],
                ["Engine snapshot", <CopyId key="e" id={open.engine_snapshot?.snapshot_id} keep={16} />],
                ["Highest verified level", <LevelBadge key="l" level={open.integrity?.highest_verified_level} />],
                ["Verified at", <Time key="v" value={open.integrity?.verified_at} />],
                ["Engine verified", open.integrity?.engine_verified === undefined ? DASH : open.integrity.engine_verified ? "Yes" : "No"],
                ["Size", <span key="s" className="text-fg-subtle">Not reported by Vaultline</span>],
                ["Capture", open.configuration_metadata?.note ?? DASH],
              ]}
            />
            <div>
              <h3 className="mb-2 text-xs font-medium text-fg-muted">Sources in this snapshot</h3>
              <ul className="space-y-1">
                {(open.source_manifest?.entries ?? []).map((e) => (
                  <li key={e.name} className="flex items-center justify-between rounded-md border border-border px-3 py-1.5 text-sm">
                    <span className="font-medium">{e.name}</span>
                    <span className="text-xs text-fg-muted">
                      {titleCase(e.kind)}
                      {open.restore_metadata?.reconstructs?.includes(e.name) ? " · restorable by the procedure" : " · not in the restore procedure"}
                    </span>
                  </li>
                ))}
              </ul>
            </div>
            {canRestore && (
              <Button asChild variant="primary">
                <Link to={`/restore?snapshot=${encodeURIComponent(open.id)}`}>Restore from this snapshot…</Link>
              </Button>
            )}
          </div>
        )}
      </Sheet>

      <Dialog open={comparing} onOpenChange={setComparing} title="Compare snapshots" className="max-w-2xl">
        {compare.length === 2 && <Compare a={compare[0]!} b={compare[1]!} />}
      </Dialog>
    </>
  );
}

function Compare({ a, b }: { a: Snapshot; b: Snapshot }) {
  const [older, newer] = a.timestamp <= b.timestamp ? [a, b] : [b, a];
  const sources = [...new Set([...sourcesOf(older), ...sourcesOf(newer)])].sort();
  const rows: Array<[string, (s: Snapshot) => ReactNode]> = [
    ["Taken", (s) => absoluteTime(s.timestamp)],
    ["Policy", (s) => s.policy],
    ["Verified", (s) => <LevelBadge level={s.integrity?.highest_verified_level} />],
    ["Engine snapshot", (s) => <CopyId id={s.engine_snapshot?.snapshot_id} />],
  ];
  return (
    <div className="space-y-4">
      <Table label="Snapshot comparison">
        <THead>
          <tr>
            <Th />
            <Th>Older</Th>
            <Th>Newer</Th>
          </tr>
        </THead>
        <TBody>
          <Tr>
            <Td className="text-fg-muted">Snapshot</Td>
            <Td>
              <CopyId id={older.id} />
            </Td>
            <Td>
              <CopyId id={newer.id} />
            </Td>
          </Tr>
          {rows.map(([label, get]) => (
            <Tr key={label}>
              <Td className="text-fg-muted">{label}</Td>
              <Td>{get(older)}</Td>
              <Td>{get(newer)}</Td>
            </Tr>
          ))}
          {sources.map((name) => {
            const inOld = sourcesOf(older).includes(name);
            const inNew = sourcesOf(newer).includes(name);
            return (
              <Tr key={name}>
                <Td className="text-fg-muted">Source “{name}”</Td>
                <Td>{inOld ? <StatusBadge tone="ok" label="Present" /> : <StatusBadge tone="warn" label="Absent" />}</Td>
                <Td>{inNew ? <StatusBadge tone="ok" label="Present" /> : <StatusBadge tone="warn" label="Absent" />}</Td>
              </Tr>
            );
          })}
        </TBody>
      </Table>
      <p className="text-xs text-fg-muted">File-level differences and sizes are not reported by Vaultline, so they are not compared.</p>
    </div>
  );
}
