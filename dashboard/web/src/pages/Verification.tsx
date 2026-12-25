import { useMemo, useState } from "react";
import { useSelectedApp } from "../lib/app-context";
import { useDoctor, useHistory, useStatus } from "../lib/queries";
import { categoryHelp, LEVELS, sortOps } from "../lib/domain";
import { nextOccurrence } from "../lib/format";
import { ApiError } from "../lib/api";
import type { HistoryOp } from "../lib/types";
import { PageHeader } from "../components/ui/page";
import { Card, CardBody, CardHeader } from "../components/ui/card";
import { LevelBadge, StatusBadge } from "../components/ui/badge";
import { Stat, Time } from "../components/ui/data";
import { Alert, ErrorState, LoadingRows } from "../components/ui/feedback";
import { LevelTimeline } from "../components/charts";
import { OpDetailSheet, OpsTable, RunningOperations, StartOperation } from "../components/ops";

export function VerificationPage() {
  const { app } = useSelectedApp();
  const status = useStatus(app);
  const history = useHistory(app, 500);
  const doctor = useDoctor(app);
  const [selected, setSelected] = useState<HistoryOp | null>(null);
  const ops = useMemo(() => sortOps(history.data?.operations ?? []), [history.data]);
  const verifications = ops.filter((o) => o.kind === "verify");
  const lastFailed = verifications.find((o) => o.status !== "success");
  const pol = status.data?.health.policies[0];
  const required = status.data?.snapshots?.policy_verification_level ?? null;
  const reached = pol?.last_verified?.level ?? null;
  const storageCheck = doctor.data?.checks.find((c) => c.name === "storage");
  const unsupported = doctor.error instanceof ApiError && (doctor.error.status === 501 || doctor.error.code === "unsupported");

  return (
    <>
      <PageHeader
        title="Verification & repository health"
        description="Evidence that the backups can be brought back. Higher levels prove more."
        actions={<StartOperation app={app} kind="verify" policies={status.data?.health.policies} />}
      />
      <div className="space-y-6">
        {lastFailed && verifications[0] === lastFailed && (
          <Alert tone="fail" title="The latest verification failed">
            {lastFailed.message}
            {categoryHelp(lastFailed.category) && <p className="mt-1 text-fg-muted">{categoryHelp(lastFailed.category)}</p>}
          </Alert>
        )}
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
          <Stat
            label="Last successful verification"
            value={pol?.last_verified ? <Time value={pol.last_verified.at} /> : null}
            unavailable="Never verified"
            sub={pol?.last_verified ? `L${pol.last_verified.level} · ${pol.last_verified.level_meaning ?? ""}` : undefined}
          />
          <Stat
            label="Required level"
            value={required ? `L${required}` : null}
            sub={required ? LEVELS[required]?.meaning : undefined}
          />
          <Stat
            label="Reached vs required"
            value={reached === null || required === null ? null : reached >= required ? "Met" : "Below policy"}
            unavailable="Not known yet"
            sub={reached !== null && required !== null ? `L${reached} of L${required}` : undefined}
          />
          <Stat
            label="Next scheduled verification"
            value={nextOccurrence(status.data?.schedules?.verification?.next) ? <Time value={nextOccurrence(status.data?.schedules?.verification?.next)} /> : null}
            unavailable="Not scheduled by Vaultline"
            sub={status.data?.schedules?.verification?.cron}
          />
        </div>

        <RunningOperations kinds={["verify"]} app={app} title="Running verifications" />

        <div className="grid gap-6 xl:grid-cols-3">
          <Card className="xl:col-span-2">
            <CardHeader title="Verification level over time" description="Each backup and verification; failures shown at the bottom" />
            <CardBody>{history.isPending ? <LoadingRows rows={2} /> : <LevelTimeline ops={ops} />}</CardBody>
          </Card>
          <Card>
            <CardHeader title="Repository" description="From Vaultline's doctor checks" />
            <CardBody className="space-y-3 text-sm">
              {doctor.isPending ? (
                <LoadingRows rows={2} />
              ) : unsupported ? (
                <p className="text-fg-muted">Repository diagnostics need Vaultline 3.1 or newer on the server.</p>
              ) : doctor.isError ? (
                <ErrorState error={doctor.error} />
              ) : storageCheck ? (
                <div className="space-y-2">
                  <StatusBadge tone={storageCheck.status === "ok" ? "ok" : storageCheck.status === "warn" ? "warn" : "fail"} label={`Storage: ${storageCheck.status}`} />
                  <p className="text-fg-muted">{storageCheck.detail}</p>
                </div>
              ) : (
                <p className="text-fg-muted">The storage check was not reported.</p>
              )}
              {status.data && (
                <ul className="space-y-1.5 border-t border-border pt-3">
                  {(status.data.health.policies.flatMap((p) => p.reasons) ?? []).length === 0 ? (
                    <li className="text-fg-muted">No health warnings.</li>
                  ) : (
                    status.data.health.policies.flatMap((p) => p.reasons).map((r, i) => (
                      <li key={i}>
                        <StatusBadge tone={r.state} label={r.code} />
                        <span className="mt-1 block text-xs text-fg-muted">{r.message}</span>
                      </li>
                    ))
                  )}
                </ul>
              )}
            </CardBody>
          </Card>
        </div>

        <Card>
          <CardHeader title="Levels" description="What each level proves (docs/verification.md)" />
          <ul className="grid gap-px bg-border sm:grid-cols-2 xl:grid-cols-3">
            {Object.entries(LEVELS).map(([n, l]) => (
              <li key={n} className="flex items-start gap-2 bg-bg px-4 py-3 text-sm">
                <LevelBadge level={Number(n)} />
                <span className="text-fg-muted">{l.meaning}</span>
              </li>
            ))}
          </ul>
        </Card>

        <Card>
          <CardHeader title="Verification history" />
          {history.isPending ? (
            <LoadingRows />
          ) : history.isError ? (
            <ErrorState error={history.error} />
          ) : (
            <OpsTable label="Verification history" ops={verifications} onSelect={setSelected} empty="No verification recorded yet." />
          )}
        </Card>
      </div>
      <OpDetailSheet op={selected} onClose={() => setSelected(null)} />
    </>
  );
}
