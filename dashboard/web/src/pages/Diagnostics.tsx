import { useSelectedApp } from "../lib/app-context";
import { useDoctor, useMeta, useStatus, useSystem } from "../lib/queries";
import { ApiError } from "../lib/api";
import { PageHeader } from "../components/ui/page";
import { Card, CardBody, CardHeader } from "../components/ui/card";
import { StatusBadge } from "../components/ui/badge";
import { KeyValue, Time } from "../components/ui/data";
import { Alert, ErrorState, LoadingRows } from "../components/ui/feedback";
import { Table, TBody, Td, Th, THead, Tr } from "../components/ui/table";

const CHECK_TONE = (s: string) => (s === "ok" ? "ok" : s === "warn" ? "warn" : s === "fail" || s === "error" ? "fail" : "unknown");

export function DiagnosticsPage() {
  const { app } = useSelectedApp();
  const meta = useMeta();
  const system = useSystem();
  const doctor = useDoctor(app);
  const status = useStatus(app);
  const b = system.data?.backend;
  const unsupported = doctor.error instanceof ApiError && (doctor.error.status === 501 || doctor.error.code === "unsupported");
  const restic = doctor.data?.checks.find((c) => c.name === "restic");
  const pol = status.data?.health.policies[0];

  return (
    <>
      <PageHeader title="Diagnostics" description="Versions, connectivity and Vaultline's own checks. Secret values are never shown." />
      <div className="space-y-6">
        <div className="grid gap-6 lg:grid-cols-2">
          <Card>
            <CardHeader title="Versions and connectivity" />
            <CardBody>
              {system.isPending ? (
                <LoadingRows rows={3} />
              ) : system.isError ? (
                <ErrorState error={system.error} />
              ) : (
                <KeyValue
                  items={[
                    ["Dashboard", system.data.dashboard.version || meta.data?.version],
                    ["Vaultline (server)", b?.vaultline ?? "Unknown"],
                    ["Backend API", b?.api ? `v${b.api}` : "Unknown"],
                    [
                      "Backend",
                      b?.reachable ? (
                        b.compatible ? <StatusBadge tone="ok" label="Reachable, compatible" /> : <StatusBadge tone="fail" label="Incompatible" />
                      ) : (
                        <StatusBadge tone="fail" label="Not reachable" />
                      ),
                    ],
                    ["restic", restic ? restic.detail : unsupported ? "Needs Vaultline 3.1 to report" : "—"],
                    ["Doctor endpoint", b?.features?.doctor ? "Available" : "Not available (Vaultline 3.0)"],
                    ["Restores", system.data.restore_staging ? "Enabled (staging configured)" : "Disabled (no staging directory)"],
                  ]}
                />
              )}
              {b?.error && (
                <Alert tone="fail" className="mt-4">
                  {b.error}
                </Alert>
              )}
            </CardBody>
          </Card>
          <Card>
            <CardHeader title={`Last successful operations — ${app ?? "…"}`} />
            <CardBody>
              {status.isPending ? (
                <LoadingRows rows={3} />
              ) : status.isError ? (
                <ErrorState error={status.error} />
              ) : (
                <KeyValue
                  items={[
                    ["Health", <StatusBadge key="h" tone={status.data.health.state} label={status.data.health.state.toUpperCase()} />],
                    ["Last successful backup", <Time key="b" value={pol?.last_successful_backup?.at} />],
                    ["Last verification", <Time key="v" value={pol?.last_verified?.at} />],
                    ["Last check", <Time key="c" value={pol?.last_check?.at} />],
                    ["Last applied prune", <Time key="p" value={status.data.operations?.last_prune_at} />],
                    ["Storage", status.data.storage ?? "—"],
                  ]}
                />
              )}
            </CardBody>
          </Card>
        </div>

        <Card>
          <CardHeader title={`Doctor checks — ${app ?? "…"}`} description="vaultline doctor, run on the server" />
          {doctor.isPending ? (
            <LoadingRows />
          ) : unsupported ? (
            <CardBody>
              <Alert tone="info" title="Needs Vaultline 3.1">
                The server runs a Vaultline version without the doctor endpoint. Run <code className="font-mono text-xs">vaultline doctor</code> on the
                host, or upgrade the server to 3.1 or newer.
              </Alert>
            </CardBody>
          ) : doctor.isError ? (
            <ErrorState error={doctor.error} onRetry={() => void doctor.refetch()} />
          ) : (
            <>
              <div className="px-4 pt-3">
                <StatusBadge tone={doctor.data.healthy ? "ok" : "fail"} label={doctor.data.healthy ? "Healthy" : "Problems found"} />
              </div>
              <Table label="Doctor checks">
                <THead>
                  <tr>
                    <Th>Check</Th>
                    <Th>Status</Th>
                    <Th>Detail</Th>
                  </tr>
                </THead>
                <TBody>
                  {doctor.data.checks.map((c) => (
                    <Tr key={c.name}>
                      <Td className="font-medium">{c.name}</Td>
                      <Td>
                        <StatusBadge tone={CHECK_TONE(c.status)} label={c.status} />
                      </Td>
                      <Td className="text-fg-muted">{c.detail}</Td>
                    </Tr>
                  ))}
                </TBody>
              </Table>
            </>
          )}
        </Card>

        {status.data && (
          <Card>
            <CardHeader title="Warnings" />
            <CardBody>
              {[...status.data.health.reasons, ...status.data.health.policies.flatMap((p) => p.reasons)].length === 0 ? (
                <p className="text-sm text-fg-muted">No warnings reported.</p>
              ) : (
                <ul className="space-y-2">
                  {[...status.data.health.reasons, ...status.data.health.policies.flatMap((p) => p.reasons)].map((r, i) => (
                    <li key={i} className="text-sm">
                      <StatusBadge tone={r.state} label={r.code} /> <span className="text-fg-muted">{r.message}</span>
                    </li>
                  ))}
                </ul>
              )}
            </CardBody>
          </Card>
        )}
      </div>
    </>
  );
}
