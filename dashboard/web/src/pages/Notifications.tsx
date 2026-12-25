import { Link } from "react-router";
import { BellOff } from "lucide-react";
import { useMarkRead, useNotifications } from "../lib/queries";
import { PageHeader } from "../components/ui/page";
import { Card } from "../components/ui/card";
import { Button } from "../components/ui/button";
import { StatusBadge } from "../components/ui/badge";
import { Time } from "../components/ui/data";
import { Alert, EmptyState, ErrorState, LoadingRows } from "../components/ui/feedback";
import { cn } from "../lib/cn";

const SEVERITY = {
  critical: { tone: "fail", label: "Critical" },
  warning: { tone: "warn", label: "Warning" },
  info: { tone: "info", label: "Info" },
} as const;

export function NotificationsPage() {
  const n = useNotifications();
  const mark = useMarkRead();
  const list = n.data?.notifications ?? [];
  return (
    <>
      <PageHeader
        title="Notifications"
        description="Failed or interrupted operations of the last 30 days, and health problems."
        actions={
          <Button variant="secondary" disabled={!n.data?.unread || mark.isPending} onClick={() => mark.mutate({ all: true })}>
            Mark all read
          </Button>
        }
      />
      <Alert tone="info" className="mb-4">
        Notifications are shown in this dashboard only. Nothing is sent by e-mail or chat; the server's own alerting (for
        example a failure hook on the backup service) is separate.
      </Alert>
      <Card>
        {n.isPending ? (
          <LoadingRows />
        ) : n.isError ? (
          <ErrorState error={n.error} onRetry={() => void n.refetch()} />
        ) : list.length === 0 ? (
          <EmptyState icon={BellOff} title="Nothing needs attention" />
        ) : (
          <ul className="divide-y divide-border">
            {list.map((item) => (
              <li key={item.key} className={cn("flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-start", !item.read && "bg-primary-soft/40")}>
                <div className="flex items-center gap-2 sm:w-32">
                  <StatusBadge tone={SEVERITY[item.severity].tone} label={SEVERITY[item.severity].label} />
                </div>
                <div className="min-w-0 flex-1">
                  <p className={cn("text-sm", !item.read && "font-semibold")}>
                    {item.title}
                    {!item.read && <span className="sr-only"> (unread)</span>}
                  </p>
                  <p className="mt-0.5 text-sm break-words text-fg-muted">{item.detail}</p>
                  <p className="mt-1 text-xs text-fg-subtle">
                    <Link to={`/apps/${encodeURIComponent(item.app)}`} className="hover:text-fg">
                      {item.app}
                    </Link>{" "}
                    · <Time value={item.at} />
                    {item.op && (
                      <>
                        {" · "}
                        <Link to="/history" className="hover:text-fg">
                          operation {item.op}
                        </Link>
                      </>
                    )}
                  </p>
                </div>
                {!item.read && (
                  <Button size="sm" variant="ghost" onClick={() => mark.mutate({ keys: [item.key] })}>
                    Mark read
                  </Button>
                )}
              </li>
            ))}
          </ul>
        )}
      </Card>
    </>
  );
}
