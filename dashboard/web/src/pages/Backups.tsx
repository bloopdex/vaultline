import { useMemo, useState } from "react";
import { DatabaseBackup } from "lucide-react";
import { useSelectedApp } from "../lib/app-context";
import { useHistory, useStatus } from "../lib/queries";
import { opTime, sortOps } from "../lib/domain";
import type { HistoryOp } from "../lib/types";
import { PageHeader } from "../components/ui/page";
import { Card, CardBody, CardHeader } from "../components/ui/card";
import { Alert, EmptyState, ErrorState, LoadingRows } from "../components/ui/feedback";
import { Select } from "../components/ui/form";
import { Stat, Time } from "../components/ui/data";
import { LevelBadge } from "../components/ui/badge";
import { BackupOutcomesChart, DurationChart } from "../components/charts";
import { OpDetailSheet, OpsTable, RunningOperations, StartOperation } from "../components/ops";

export function BackupsPage() {
  const { app, apps } = useSelectedApp();
  const status = useStatus(app);
  const history = useHistory(app, 500);
  const [selected, setSelected] = useState<HistoryOp | null>(null);
  const [filter, setFilter] = useState<"all" | "success" | "problems">("all");

  const backups = useMemo(() => sortOps((history.data?.operations ?? []).filter((o) => o.kind === "backup")), [history.data]);
  const shown = backups.filter((o) => filter === "all" || (filter === "success" ? o.status === "success" : o.status !== "success"));
  const pol = status.data?.health.policies[0];
  const lastFailure = backups.find((o) => o.status !== "success");
  const latest = backups[0];

  if (!app && apps.length === 0) {
    return (
      <>
        <PageHeader title="Backups" />
        <Card>
          <EmptyState icon={DatabaseBackup} title="No applications are served" />
        </Card>
      </>
    );
  }

  return (
    <>
      <PageHeader
        title="Backups"
        description={`Start, follow and inspect the backups of ${app ?? "…"}. A completed backup is not yet a verified one.`}
        actions={
          <>
            <StartOperation app={app} kind="verify" policies={status.data?.health.policies} />
            <StartOperation app={app} kind="backup" policies={status.data?.health.policies} />
          </>
        }
      />
      <div className="space-y-6">
        {latest && latest.status !== "success" && (
          <Alert tone="fail" title="The latest backup did not succeed" action={<button type="button" className="text-xs underline" onClick={() => setSelected(latest)}>Details</button>}>
            {latest.message ?? `It ended as ${latest.status}.`}
          </Alert>
        )}
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
          <Stat label="Last backup" value={latest ? <Time value={opTime(latest)} /> : null} unavailable="None recorded" sub={latest && `${latest.status}`} />
          <Stat
            label="Last successful (completed)"
            value={pol?.last_successful_backup ? <Time value={pol.last_successful_backup.at} /> : null}
            unavailable="None recorded"
            sub={pol?.last_successful_backup?.level_meaning}
          />
          <Stat
            label="Last verified (recoverable evidence)"
            value={pol?.last_verified ? <Time value={pol.last_verified.at} /> : null}
            unavailable="Never verified"
            sub={pol?.last_verified ? <span className="inline-flex items-center gap-1"><LevelBadge level={pol.last_verified.level} /> {pol.last_verified.level_meaning}</span> : undefined}
          />
          <Stat label="Last failure" value={lastFailure ? <Time value={opTime(lastFailure)} /> : null} unavailable="None in history" sub={lastFailure?.category ?? undefined} />
        </div>

        <RunningOperations kinds={["backup", "verify"]} app={app} title="Running backups and verifications" />

        <div className="grid gap-6 xl:grid-cols-2">
          <Card>
            <CardHeader title="Outcomes" description="Last 30 days (UTC days)" />
            <CardBody>{history.isPending ? <LoadingRows rows={2} /> : <BackupOutcomesChart ops={backups} />}</CardBody>
          </Card>
          <Card>
            <CardHeader title="Duration" description="Last 60 backups" />
            <CardBody>{history.isPending ? <LoadingRows rows={2} /> : <DurationChart ops={backups} />}</CardBody>
          </Card>
        </div>

        <Card>
          <CardHeader
            title="Backup history"
            description={`${backups.length} backup${backups.length === 1 ? "" : "s"} recorded`}
            actions={
              <Select aria-label="Filter backups" value={filter} onChange={(e) => setFilter(e.target.value as typeof filter)} className="h-7 w-36 text-xs">
                <option value="all">All</option>
                <option value="success">Succeeded</option>
                <option value="problems">Failed or partial</option>
              </Select>
            }
          />
          {history.isPending ? (
            <LoadingRows />
          ) : history.isError ? (
            <ErrorState error={history.error} onRetry={() => void history.refetch()} />
          ) : (
            <OpsTable label="Backup history" ops={shown} onSelect={setSelected} empty={filter === "all" ? "No backup recorded yet." : "No backup matches this filter."} />
          )}
        </Card>
      </div>
      <OpDetailSheet op={selected} onClose={() => setSelected(null)} />
    </>
  );
}
