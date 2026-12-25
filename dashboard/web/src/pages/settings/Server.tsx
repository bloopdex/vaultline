import { useMeta, useSystem } from "../../lib/queries";
import { useSession } from "../../lib/auth";
import { Card, CardBody, CardHeader } from "../../components/ui/card";
import { StatusBadge } from "../../components/ui/badge";
import { KeyValue } from "../../components/ui/data";
import { ErrorState, LoadingRows } from "../../components/ui/feedback";

export function ServerSettings() {
  const system = useSystem();
  const meta = useMeta();
  const session = useSession();
  return (
    <Card>
      <CardHeader title="Server information" description="Read-only. These are set on the host when the dashboard server starts." />
      <CardBody>
        {system.isPending ? (
          <LoadingRows rows={4} />
        ) : system.isError ? (
          <ErrorState error={system.error} />
        ) : (
          <KeyValue
            items={[
              ["Product", meta.data?.product ?? "Vaultline Dashboard"],
              ["Dashboard version", system.data.dashboard.version],
              ["Vaultline on the server", system.data.backend.vaultline ?? "Unknown"],
              ["Backend API version", system.data.backend.api ?? "Unknown"],
              [
                "Backend",
                <StatusBadge
                  key="b"
                  tone={system.data.backend.reachable && system.data.backend.compatible ? "ok" : "fail"}
                  label={!system.data.backend.reachable ? "Not reachable" : system.data.backend.compatible ? "Compatible" : "Incompatible"}
                />,
              ],
              ["Restore staging", system.data.restore_staging ? "Configured" : "Not configured — restores are disabled"],
              ["Idle sign-out", `${Math.round(session.idle_timeout_seconds / 60)} minutes`],
            ]}
          />
        )}
      </CardBody>
    </Card>
  );
}
