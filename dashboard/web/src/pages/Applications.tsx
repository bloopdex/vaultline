import { useState } from "react";
import { Link, useParams } from "react-router";
import { AppWindow, FolderTree } from "lucide-react";
import { useSelectedApp } from "../lib/app-context";
import { useHistory, useSnapshots, useStatus, useStatuses } from "../lib/queries";
import { STATE_LABEL, sortOps } from "../lib/domain";
import { nextOccurrence, titleCase } from "../lib/format";
import type { HistoryOp, PolicyHealth, Snapshot, Status } from "../lib/types";
import { PageHeader } from "../components/ui/page";
import { Card, CardBody, CardHeader } from "../components/ui/card";
import { Badge, LevelBadge, RecoverableBadge, StatusBadge } from "../components/ui/badge";
import { CopyId, KeyValue, Time } from "../components/ui/data";
import { EmptyState, ErrorState, LoadingRows, Skeleton } from "../components/ui/feedback";
import { Table, TBody, Td, Th, THead, Tr } from "../components/ui/table";
import { OpDetailSheet, OpsTable, StartOperation } from "../components/ops";
import { NotFoundPage } from "./NotFound";

export function ApplicationsPage() {
  const { apps, loading, error } = useSelectedApp();
  const statuses = useStatuses(apps);
  return (
    <>
      <PageHeader title="Applications" description="Each application is one Vaultline configuration served by the server." />
      {error ? (
        <ErrorState error={error} />
      ) : loading ? (
        <LoadingRows rows={3} />
      ) : apps.length === 0 ? (
        <Card>
          <EmptyState icon={AppWindow} title="No applications are served" />
        </Card>
      ) : (
        <div className="grid gap-4 md:grid-cols-2 xl:grid-cols-3">
          {apps.map((app, i) => (
            <AppCard key={app} app={app} status={statuses[i]?.data} pending={!!statuses[i]?.isPending} error={statuses[i]?.error} />
          ))}
        </div>
      )}
    </>
  );
}

function AppCard({ app, status, pending, error }: { app: string; status?: Status; pending: boolean; error: unknown }) {
  const pol = status?.health.policies[0];
  return (
    <Link
      to={`/apps/${encodeURIComponent(app)}`}
      className="group block rounded-lg border border-border bg-bg p-4 transition-colors hover:border-border-strong"
    >
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <p className="truncate font-semibold text-fg group-hover:text-primary">{app}</p>
          <p className="text-xs text-fg-muted">
            {status?.storage ? `${titleCase(status.storage)} storage` : "Storage not reported"} ·{" "}
            {status?.health.policies.length ?? "?"} polic{status?.health.policies.length === 1 ? "y" : "ies"}
          </p>
        </div>
        {pending ? (
          <Skeleton className="h-5 w-16" />
        ) : error ? (
          <StatusBadge tone="unknown" label="Unavailable" />
        ) : (
          status && <StatusBadge tone={status.health.state} label={STATE_LABEL[status.health.state]} />
        )}
      </div>
      <dl className="mt-4 grid grid-cols-2 gap-3 text-xs">
        <div>
          <dt className="text-fg-muted">Last successful backup</dt>
          <dd className="mt-0.5 text-sm">
            <Time value={pol?.last_successful_backup?.at} />
          </dd>
        </div>
        <div>
          <dt className="text-fg-muted">Last verified</dt>
          <dd className="mt-0.5 text-sm">{pol?.last_verified ? <Time value={pol.last_verified.at} /> : <span className="text-fg-subtle">Never</span>}</dd>
        </div>
        <div>
          <dt className="text-fg-muted">Snapshots</dt>
          <dd className="mt-0.5 text-sm">{status?.snapshots?.recorded ?? "—"}</dd>
        </div>
        <div>
          <dt className="text-fg-muted">Next backup</dt>
          <dd className="mt-0.5 text-sm">
            <Time value={nextOccurrence(status?.schedules?.backup?.next)} />
          </dd>
        </div>
      </dl>
      {pol && (
        <div className="mt-4">
          <RecoverableBadge value={pol.recoverable} />
        </div>
      )}
    </Link>
  );
}

interface SourceRow {
  name: string;
  kind: string;
  lastSnapshot: Snapshot | undefined;
}

/** Sources come from the snapshots' own manifests: what was actually captured, not what a file claims. */
function sourcesOf(snapshots: Snapshot[]): SourceRow[] {
  const byName = new Map<string, SourceRow>();
  const newestFirst = [...snapshots].sort((a, b) => b.timestamp.localeCompare(a.timestamp));
  for (const s of newestFirst) {
    for (const e of s.source_manifest?.entries ?? []) {
      if (!byName.has(e.name)) byName.set(e.name, { name: e.name, kind: e.kind, lastSnapshot: s });
    }
  }
  return [...byName.values()];
}

function PolicyCard({ pol, status }: { pol: PolicyHealth; status: Status }) {
  return (
    <Card>
      <CardHeader
        title={`Policy “${pol.policy}”`}
        actions={<StatusBadge tone={pol.state} label={STATE_LABEL[pol.state]} />}
      />
      <CardBody className="space-y-4">
        <div className="flex flex-wrap items-center gap-2">
          <RecoverableBadge value={pol.recoverable} />
          {pol.recoverable_reason && <span className="text-xs text-fg-muted">{pol.recoverable_reason}</span>}
        </div>
        {pol.reasons.length > 0 && (
          <ul className="space-y-1.5">
            {pol.reasons.map((r, i) => (
              <li key={i} className="rounded-md border border-border bg-surface px-3 py-2 text-sm">
                <StatusBadge tone={r.state} label={r.code} /> <span className="mt-1 block text-fg-muted">{r.message}</span>
              </li>
            ))}
          </ul>
        )}
        <KeyValue
          items={[
            [
              "Last backup",
              pol.last_backup ? (
                <span className="flex flex-wrap items-center gap-2">
                  <Time value={pol.last_backup.at} />
                  <Badge tone={pol.last_backup.outcome === "success" ? "ok" : "fail"}>{pol.last_backup.outcome ?? "unknown"}</Badge>
                </span>
              ) : null,
            ],
            [
              "Last successful backup",
              pol.last_successful_backup ? (
                <span className="flex flex-wrap items-center gap-2">
                  <Time value={pol.last_successful_backup.at} /> <LevelBadge level={pol.last_successful_backup.level} />
                </span>
              ) : (
                "None"
              ),
            ],
            [
              "Last verified",
              pol.last_verified ? (
                <span className="flex flex-wrap items-center gap-2">
                  <Time value={pol.last_verified.at} /> <LevelBadge level={pol.last_verified.level} />
                </span>
              ) : (
                "Never"
              ),
            ],
            ["Required verification level", status.snapshots?.policy_verification_level ? `L${status.snapshots.policy_verification_level}` : "—"],
            ["Missed scheduled runs", pol.missed_runs],
            [
              "Retention",
              status.retention
                ? Object.entries(status.retention.policy)
                    .filter(([, v]) => v > 0)
                    .map(([k, v]) => `${k.replace("keep_", "")} ${v}`)
                    .join(", ") || "Keep everything"
                : null,
            ],
            ["Backup schedule", status.schedules?.backup ? <ScheduleText s={status.schedules.backup} /> : "Not scheduled by Vaultline"],
            ["Verification schedule", status.schedules?.verification ? <ScheduleText s={status.schedules.verification} /> : "Not scheduled"],
          ]}
        />
      </CardBody>
    </Card>
  );
}

function ScheduleText({ s }: { s: { cron: string; next: string } }) {
  const next = nextOccurrence(s.next);
  return (
    <span>
      <code className="font-mono text-xs">{s.cron}</code>
      {next && (
        <>
          {" "}
          · next <Time value={next} />
        </>
      )}
    </span>
  );
}

export function ApplicationDetailPage() {
  const { app = "" } = useParams();
  const { apps, loading } = useSelectedApp();
  const status = useStatus(app);
  const snapshots = useSnapshots(app);
  const history = useHistory(app, 50);
  const [selected, setSelected] = useState<HistoryOp | null>(null);

  if (!loading && !apps.includes(app)) return <NotFoundPage what={`The application “${app}”`} />;
  const sources = sourcesOf(snapshots.data?.snapshots ?? []);

  return (
    <>
      <PageHeader
        title={app}
        description={status.data?.storage ? `${titleCase(status.data.storage)} storage` : undefined}
        actions={
          <>
            <StartOperation app={app} kind="verify" policies={status.data?.health.policies} />
            <StartOperation app={app} kind="backup" policies={status.data?.health.policies} />
          </>
        }
      />
      {status.isError ? (
        <ErrorState error={status.error} onRetry={() => void status.refetch()} />
      ) : status.isPending ? (
        <LoadingRows />
      ) : (
        <div className="space-y-6">
          <div className="grid gap-4 xl:grid-cols-2">
            {status.data.health.policies.map((pol) => (
              <PolicyCard key={pol.policy} pol={pol} status={status.data} />
            ))}
          </div>
          <Card>
            <CardHeader
              title="Backup sources"
              description="As recorded in the snapshots' manifests. Per-source health is not reported separately: a source is as healthy as the snapshot that holds it."
            />
            {snapshots.isPending ? (
              <LoadingRows rows={2} />
            ) : snapshots.isError ? (
              <ErrorState error={snapshots.error} />
            ) : sources.length === 0 ? (
              <EmptyState icon={FolderTree} title="No snapshot yet">
                Sources appear once a backup has run.
              </EmptyState>
            ) : (
              <Table label="Backup sources">
                <THead>
                  <tr>
                    <Th>Source</Th>
                    <Th>Kind</Th>
                    <Th>Last captured</Th>
                    <Th className="hidden md:table-cell">In snapshot</Th>
                    <Th className="hidden md:table-cell">Verified</Th>
                  </tr>
                </THead>
                <TBody>
                  {sources.map((s) => (
                    <Tr key={s.name}>
                      <Td className="font-medium">{s.name}</Td>
                      <Td>{titleCase(s.kind)}</Td>
                      <Td>
                        <Time value={s.lastSnapshot?.timestamp} />
                      </Td>
                      <Td className="hidden md:table-cell">
                        <CopyId id={s.lastSnapshot?.id} />
                      </Td>
                      <Td className="hidden md:table-cell">
                        <LevelBadge level={s.lastSnapshot?.integrity?.highest_verified_level} />
                      </Td>
                    </Tr>
                  ))}
                </TBody>
              </Table>
            )}
          </Card>
          <Card>
            <CardHeader title="Recent operations" actions={<Link to="/history" className="text-xs text-primary hover:underline">Full history</Link>} />
            {history.isPending ? (
              <LoadingRows />
            ) : history.isError ? (
              <ErrorState error={history.error} />
            ) : (
              <OpsTable label={`Recent operations of ${app}`} ops={sortOps(history.data.operations).slice(0, 10)} onSelect={setSelected} />
            )}
          </Card>
        </div>
      )}
      <OpDetailSheet op={selected} onClose={() => setSelected(null)} />
    </>
  );
}
