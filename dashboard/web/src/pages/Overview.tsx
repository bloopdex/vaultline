import { useState } from "react";
import { Link } from "react-router";
import { AppWindow, CalendarClock, DatabaseBackup, HardDrive, ShieldCheck } from "lucide-react";
import { useSelectedApp } from "../lib/app-context";
import { useStatuses } from "../lib/queries";
import { overallState, STATE_LABEL, type AppOp } from "../lib/domain";
import { absoluteTime, daysAgo, nextOccurrence } from "../lib/format";
import type { HealthReason, Mark, Status } from "../lib/types";
import { PageHeader } from "../components/ui/page";
import { Card, CardBody, CardHeader } from "../components/ui/card";
import { LevelBadge, RecoverableBadge, StatusBadge, StatusDot } from "../components/ui/badge";
import { Stat, Time } from "../components/ui/data";
import { Alert, EmptyState, ErrorState, LoadingRows, Skeleton } from "../components/ui/feedback";
import { Table, TBody, Td, Th, THead, Tr } from "../components/ui/table";
import { BackupOutcomesChart, DurationChart } from "../components/charts";
import { OpDetailSheet, OpsTable, RunningOperations, useAllHistory } from "../components/ops";

/** The newest of several marks (last backup, last verification…) across applications. */
function newest(marks: Array<{ app: string; mark: Mark | null | undefined }>) {
  return marks
    .filter((m): m is { app: string; mark: Mark } => !!m.mark?.at)
    .sort((a, b) => b.mark.at.localeCompare(a.mark.at))[0];
}

function nextBackup(statuses: Array<{ app: string; status: Status | undefined }>) {
  return statuses
    .map(({ app, status }) => ({ app, at: nextOccurrence(status?.schedules?.backup?.next) }))
    .filter((x): x is { app: string; at: string } => !!x.at)
    .sort((a, b) => a.at.localeCompare(b.at))[0];
}

export function OverviewPage() {
  const { apps, loading: appsLoading, error: appsError } = useSelectedApp();
  const statusQ = useStatuses(apps);
  const history = useAllHistory(apps);
  const [selected, setSelected] = useState<AppOp | null>(null);

  if (appsError) return <ErrorState error={appsError} title="Could not list the applications" />;

  const pairs = apps.map((app, i) => ({ app, status: statusQ[i]?.data, query: statusQ[i] }));
  const loading = appsLoading || statusQ.some((q) => q.isPending);
  const state = overallState(pairs.map((p) => p.status));
  const policies = pairs.flatMap((p) => (p.status?.health.policies ?? []).map((pol) => ({ app: p.app, pol })));
  const lastOk = newest(policies.map(({ app, pol }) => ({ app, mark: pol.last_successful_backup })));
  const lastVerified = newest(policies.map(({ app, pol }) => ({ app, mark: pol.last_verified })));
  const next = nextBackup(pairs);
  const snapshotCount = pairs.every((p) => p.status?.snapshots)
    ? pairs.reduce((n, p) => n + (p.status?.snapshots?.recorded ?? 0), 0)
    : null;
  const reasons: Array<HealthReason & { app: string }> = pairs.flatMap((p) => [
    ...(p.status?.health.reasons ?? []).map((r) => ({ ...r, app: p.app })),
    ...(p.status?.health.policies ?? []).flatMap((pol) => pol.reasons.map((r) => ({ ...r, app: p.app }))),
  ]);
  const thirtyDays = daysAgo(30);
  const failures = history.ops.filter(
    (o) => o.status !== "success" && Date.parse(o.ended_at ?? o.started_at ?? "") >= thirtyDays,
  );
  const unrecoverable = policies.filter(({ pol }) => pol.recoverable !== "yes");

  return (
    <>
      <PageHeader
        title="Overview"
        description="Whether your data can be recovered, what ran, and what needs attention."
      />

      {apps.length === 0 && !appsLoading ? (
        <Card>
          <EmptyState icon={AppWindow} title="No applications are served">
            Start <code className="font-mono text-xs">vaultline serve</code> with one or more{" "}
            <code className="font-mono text-xs">--config</code> files.
          </EmptyState>
        </Card>
      ) : (
        <div className="space-y-6">
          <div className="flex flex-col gap-4 rounded-lg border border-border bg-bg p-4 sm:flex-row sm:items-center sm:justify-between">
            <div className="flex items-center gap-3">
              <span
                className={
                  "flex size-10 items-center justify-center rounded-full " +
                  { ok: "bg-ok-soft text-ok", warn: "bg-warn-soft text-warn", fail: "bg-fail-soft text-fail", unknown: "bg-unknown-soft text-unknown" }[
                    loading ? "unknown" : state
                  ]
                }
              >
                <ShieldCheck aria-hidden className="size-5" />
              </span>
              <div>
                <p className="text-xs font-medium text-fg-muted">Backup system health</p>
                {loading ? (
                  <Skeleton className="mt-1 h-6 w-28" />
                ) : (
                  <p className="text-lg font-semibold tracking-tight">{STATE_LABEL[state]}</p>
                )}
              </div>
            </div>
            <p className="max-w-xl text-sm text-fg-muted">
              {loading
                ? "Asking Vaultline for the health of each application…"
                : state === "ok"
                  ? `All ${apps.length} application${apps.length === 1 ? "" : "s"} report healthy backups and verifications.`
                  : `${reasons.length} issue${reasons.length === 1 ? "" : "s"} reported across ${apps.length} application${apps.length === 1 ? "" : "s"}.`}
            </p>
          </div>

          {unrecoverable.length > 0 && !loading && (
            <Alert tone="fail" title="Recovery is not assured">
              {unrecoverable.map(({ app, pol }) => (
                <p key={`${app}-${pol.policy}`}>
                  {app} ({pol.policy}): {pol.recoverable_reason ?? `recoverable: ${pol.recoverable}`}
                </p>
              ))}
            </Alert>
          )}

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-5">
            <Stat
              label="Last successful backup"
              icon={<DatabaseBackup aria-hidden className="size-4" />}
              value={loading ? <Skeleton className="h-6 w-24" /> : lastOk ? <Time value={lastOk.mark.at} /> : null}
              unavailable="None recorded"
              sub={lastOk && `${lastOk.app}${lastOk.mark.level ? ` · reached L${lastOk.mark.level}` : ""}`}
            />
            <Stat
              label="Last verified"
              icon={<ShieldCheck aria-hidden className="size-4" />}
              value={loading ? <Skeleton className="h-6 w-24" /> : lastVerified ? <Time value={lastVerified.mark.at} /> : null}
              unavailable="Never verified"
              sub={lastVerified && `${lastVerified.app} · L${lastVerified.mark.level ?? "?"} ${lastVerified.mark.level_meaning ?? ""}`}
            />
            <Stat
              label="Next scheduled backup"
              icon={<CalendarClock aria-hidden className="size-4" />}
              value={loading ? <Skeleton className="h-6 w-24" /> : next ? <Time value={next.at} /> : null}
              unavailable="No schedule in the configuration"
              sub={next && `${next.app} · ${absoluteTime(next.at)}`}
            />
            <Stat
              label="Snapshots"
              icon={<HardDrive aria-hidden className="size-4" />}
              value={loading ? <Skeleton className="h-6 w-16" /> : snapshotCount}
              sub="Repository size: not reported by Vaultline"
            />
            <Stat
              label="Retention"
              value={
                loading ? (
                  <Skeleton className="h-6 w-16" />
                ) : pairs.every((p) => p.status?.retention) ? (
                  `${pairs.reduce((n, p) => n + (p.status?.retention?.projected_kept ?? 0), 0)} kept`
                ) : null
              }
              sub={
                pairs.every((p) => p.status?.retention)
                  ? `${pairs.reduce((n, p) => n + (p.status?.retention?.projected_forgettable ?? 0), 0)} would be forgotten at the next prune`
                  : undefined
              }
            />
          </div>

          <div className="grid gap-6 xl:grid-cols-3">
            <Card className="xl:col-span-2">
              <CardHeader title="Backup outcomes" description="Last 30 days, all applications (UTC days)" />
              <CardBody>
                {history.loading ? <Skeleton className="h-48 w-full" /> : history.error ? <ErrorState error={history.error} /> : <BackupOutcomesChart ops={history.ops} />}
              </CardBody>
            </Card>
            <Card>
              <CardHeader title="Needs attention" description="Health reasons and failed runs of the last 30 days" />
              {loading ? (
                <LoadingRows rows={3} />
              ) : reasons.length === 0 && failures.length === 0 ? (
                <EmptyState icon={ShieldCheck} title="Nothing needs attention" />
              ) : (
                <ul className="max-h-72 divide-y divide-border overflow-y-auto">
                  {reasons.map((r, i) => (
                    <li key={`r${i}`} className="flex gap-2 px-4 py-2.5 text-sm">
                      <StatusDot tone={r.state} className="mt-1.5" />
                      <div className="min-w-0">
                        <p className="font-medium">
                          {r.app} · {r.code}
                        </p>
                        <p className="text-xs break-words text-fg-muted">{r.message}</p>
                      </div>
                    </li>
                  ))}
                  {failures.slice(0, 10).map((o) => (
                    <li key={`${o.app}-${o.op}`}>
                      <button
                        type="button"
                        onClick={() => setSelected(o)}
                        className="flex w-full gap-2 px-4 py-2.5 text-left text-sm hover:bg-surface"
                      >
                        <StatusDot tone={o.status === "failed" ? "fail" : "warn"} className="mt-1.5" />
                        <span className="min-w-0">
                          <span className="block font-medium">
                            {o.app} · {o.kind} {o.status}
                          </span>
                          <span className="block truncate text-xs text-fg-muted">
                            <Time value={o.ended_at ?? o.started_at} /> {o.message ? `· ${o.message}` : ""}
                          </span>
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </Card>
          </div>

          <RunningOperations />

          <Card>
            <CardHeader title="Applications" actions={<Link to="/apps" className="text-xs text-primary hover:underline">All applications</Link>} />
            <Table label="Applications">
              <THead>
                <tr>
                  <Th>Application</Th>
                  <Th>Health</Th>
                  <Th>Recoverable</Th>
                  <Th className="hidden md:table-cell">Last backup</Th>
                  <Th className="hidden md:table-cell">Last verified</Th>
                  <Th className="hidden lg:table-cell">Next backup</Th>
                </tr>
              </THead>
              <TBody>
                {pairs.map(({ app, status, query }) => {
                  const pol = status?.health.policies[0];
                  return (
                    <Tr key={app}>
                      <Td>
                        <Link to={`/apps/${encodeURIComponent(app)}`} className="font-medium text-fg hover:text-primary">
                          {app}
                        </Link>
                      </Td>
                      <Td>
                        {query?.isPending ? (
                          <Skeleton className="h-5 w-16" />
                        ) : query?.isError ? (
                          <StatusBadge tone="unknown" label="Unavailable" />
                        ) : (
                          <StatusBadge tone={status!.health.state} label={STATE_LABEL[status!.health.state]} />
                        )}
                      </Td>
                      <Td>{pol ? <RecoverableBadge value={pol.recoverable} /> : "—"}</Td>
                      <Td className="hidden md:table-cell">
                        <Time value={pol?.last_backup?.at} />
                      </Td>
                      <Td className="hidden md:table-cell">
                        {pol?.last_verified ? (
                          <span className="flex items-center gap-2">
                            <LevelBadge level={pol.last_verified.level} /> <Time value={pol.last_verified.at} />
                          </span>
                        ) : (
                          <span className="text-fg-subtle">Never</span>
                        )}
                      </Td>
                      <Td className="hidden lg:table-cell">
                        <Time value={nextOccurrence(status?.schedules?.backup?.next)} />
                      </Td>
                    </Tr>
                  );
                })}
              </TBody>
            </Table>
          </Card>

          <div className="grid gap-6 xl:grid-cols-3">
            <Card className="xl:col-span-2">
              <CardHeader title="Recent operations" actions={<Link to="/history" className="text-xs text-primary hover:underline">Full history</Link>} />
              {history.loading ? (
                <LoadingRows />
              ) : history.error ? (
                <ErrorState error={history.error} onRetry={history.refetch} />
              ) : (
                <OpsTable label="Recent operations" ops={history.ops.slice(0, 8)} showApp onSelect={(o) => setSelected(o as AppOp)} />
              )}
            </Card>
            <Card>
              <CardHeader title="Backup duration" description="Last 60 backups" />
              <CardBody>{history.loading ? <Skeleton className="h-48 w-full" /> : <DurationChart ops={history.ops} />}</CardBody>
            </Card>
          </div>
        </div>
      )}
      <OpDetailSheet op={selected} onClose={() => setSelected(null)} />
    </>
  );
}
