import { CalendarClock, Scissors } from "lucide-react";
import { useSelectedApp } from "../lib/app-context";
import { useRetention, useStatus } from "../lib/queries";
import { absoluteTime, nextOccurrence } from "../lib/format";
import { PageHeader } from "../components/ui/page";
import { Card, CardBody, CardHeader } from "../components/ui/card";
import { Badge } from "../components/ui/badge";
import { CopyId, KeyValue, Stat, Time } from "../components/ui/data";
import { Alert, EmptyState, ErrorState, LoadingRows } from "../components/ui/feedback";
import { Table, TBody, Td, Th, THead, Tr } from "../components/ui/table";

export function RetentionPage() {
  const { app } = useSelectedApp();
  const status = useStatus(app);
  const retention = useRetention(app);
  const plan = [...(retention.data?.plan ?? [])].sort((a, b) => b.timestamp.localeCompare(a.timestamp));
  const schedules = status.data?.schedules;

  return (
    <>
      <PageHeader
        title="Retention & schedules"
        description="Which snapshots the retention rules keep, which they would forget, and when Vaultline runs next."
      />
      <div className="space-y-6">
        <Alert tone="info" title="Applied by the CLI, not by the dashboard">
          This is a preview. Snapshots are forgotten only when <code className="font-mono text-xs">vaultline backup prune --apply</code>{" "}
          runs on the server (for example after the nightly backup). The dashboard never deletes a snapshot.
        </Alert>

        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
          <Stat label="Kept" value={retention.data ? retention.data.kept : null} unavailable={retention.isPending ? "Loading…" : "Not available"} />
          <Stat
            label="Would be forgotten"
            value={retention.data ? retention.data.to_forget : null}
            unavailable={retention.isPending ? "Loading…" : "Not available"}
            sub="at the next applied prune"
          />
          <Stat
            label="Last applied prune"
            value={status.data?.operations?.last_prune_at ? <Time value={status.data.operations.last_prune_at} /> : null}
            unavailable="Never recorded"
            sub={status.data?.operations ? `${status.data.operations.prune_runs} prune run(s) recorded` : undefined}
          />
          <Stat label="Rules" value={retention.data?.policies.map((p) => p.rules).join(" · ") || null} unavailable="No rule" />
        </div>

        <Card>
          <CardHeader title="Schedules" description="As declared in the configuration. Host timers (systemd, cron) that call Vaultline are not visible here." />
          <CardBody>
            {status.isPending ? (
              <LoadingRows rows={2} />
            ) : status.isError ? (
              <ErrorState error={status.error} />
            ) : !schedules?.backup && !schedules?.verification ? (
              <EmptyState icon={CalendarClock} title="No schedule in the configuration">
                Backups may still be triggered by a timer on the server.
              </EmptyState>
            ) : (
              <KeyValue
                items={[
                  [
                    "Backup",
                    schedules?.backup ? (
                      <span>
                        <code className="font-mono text-xs">{schedules.backup.cron}</code> · next{" "}
                        <Time value={nextOccurrence(schedules.backup.next)} /> ({absoluteTime(nextOccurrence(schedules.backup.next))})
                      </span>
                    ) : (
                      "Not scheduled"
                    ),
                  ],
                  [
                    "Verification",
                    schedules?.verification ? (
                      <span>
                        <code className="font-mono text-xs">{schedules.verification.cron}</code> · next{" "}
                        <Time value={nextOccurrence(schedules.verification.next)} />
                        {" · last run "}
                        <Time value={schedules.verification.last_run_at} />
                      </span>
                    ) : (
                      "Not scheduled"
                    ),
                  ],
                ]}
              />
            )}
          </CardBody>
        </Card>

        <Card>
          <CardHeader title="Retention decisions" description="One row per snapshot, with the rule that keeps it" />
          {retention.isPending ? (
            <LoadingRows />
          ) : retention.isError ? (
            <ErrorState error={retention.error} onRetry={() => void retention.refetch()} />
          ) : plan.length === 0 ? (
            <EmptyState icon={Scissors} title="No snapshot to decide on" />
          ) : (
            <Table label="Retention decisions">
              <THead>
                <tr>
                  <Th>Snapshot</Th>
                  <Th>Taken</Th>
                  <Th>Decision</Th>
                  <Th className="hidden md:table-cell">Why</Th>
                </tr>
              </THead>
              <TBody>
                {plan.map((e) => (
                  <Tr key={e.snapshot_id}>
                    <Td>
                      <CopyId id={e.snapshot_id} keep={22} />
                    </Td>
                    <Td>
                      <Time value={e.timestamp} />
                    </Td>
                    <Td>{e.action === "keep" ? <Badge tone="ok">Keep</Badge> : <Badge tone="warn">Forget at next prune</Badge>}</Td>
                    <Td className="hidden text-fg-muted md:table-cell">{e.reasons.length ? e.reasons.join("; ") : "No rule keeps it"}</Td>
                  </Tr>
                ))}
              </TBody>
            </Table>
          )}
        </Card>
      </div>
    </>
  );
}
