import { useState } from "react";
import { useAudit } from "../../lib/queries";
import type { AuditEvent } from "../../lib/types";
import { Card, CardHeader } from "../../components/ui/card";
import { Button } from "../../components/ui/button";
import { StatusBadge } from "../../components/ui/badge";
import { Time } from "../../components/ui/data";
import { Input } from "../../components/ui/form";
import { EmptyState, ErrorState, LoadingRows } from "../../components/ui/feedback";
import { Table, TBody, Td, Th, THead, Tr } from "../../components/ui/table";
import { Guard } from "./SettingsLayout";

export function AuditSettings() {
  return (
    <Guard perm="audit.read">
      <AuditLog />
    </Guard>
  );
}

function detailText(d: unknown): string {
  if (d === null || d === undefined || d === "") return "";
  return typeof d === "string" ? d : JSON.stringify(d);
}

function AuditLog() {
  const [event, setEvent] = useState("");
  const [username, setUsername] = useState("");
  // Pages already loaded, newest first; each "Load older" fetches the next one.
  const [cursors, setCursors] = useState<number[]>([]);
  const filter = { event: event.trim(), username: username.trim() };
  const first = useAudit(filter);
  const older = useAudit({ ...filter, before: cursors.at(-1) ?? null }, cursors.length > 0);
  const [loaded, setLoaded] = useState<AuditEvent[]>([]);

  const reset = () => {
    setCursors([]);
    setLoaded([]);
  };
  const events = [...(first.data?.events ?? []), ...loaded, ...(cursors.length ? (older.data?.events ?? []) : [])];
  const next = cursors.length ? older.data?.next_before : first.data?.next_before;
  const loadOlder = () => {
    if (!next) return;
    if (cursors.length && older.data) setLoaded([...loaded, ...older.data.events]);
    setCursors([...cursors, next]);
  };

  return (
    <Card>
      <CardHeader title="Audit log" description="Sign-ins, account changes and every operation started from the dashboard." />
      <div className="grid gap-2 border-b border-border p-3 sm:grid-cols-2">
        <Input
          aria-label="Filter by event"
          placeholder="Event, for example login or restore"
          value={event}
          onChange={(e) => {
            setEvent(e.target.value);
            reset();
          }}
        />
        <Input
          aria-label="Filter by user"
          placeholder="Username"
          value={username}
          onChange={(e) => {
            setUsername(e.target.value);
            reset();
          }}
        />
      </div>
      {first.isPending ? (
        <LoadingRows />
      ) : first.isError ? (
        <ErrorState error={first.error} onRetry={() => void first.refetch()} />
      ) : events.length === 0 ? (
        <EmptyState title="No event matches" />
      ) : (
        <>
          <Table label="Audit events">
            <THead>
              <tr>
                <Th>Time</Th>
                <Th>Event</Th>
                <Th>Outcome</Th>
                <Th>User</Th>
                <Th>IP address</Th>
                <Th>Target</Th>
                <Th>Detail</Th>
              </tr>
            </THead>
            <TBody>
              {events.map((ev) => (
                <Tr key={ev.id}>
                  <Td>
                    <Time value={ev.at} />
                  </Td>
                  <Td className="font-mono text-xs">{ev.event}</Td>
                  <Td>
                    <StatusBadge
                      tone={ev.outcome === "success" || ev.outcome === "ok" ? "ok" : ev.outcome === "failure" || ev.outcome === "refused" ? "fail" : "unknown"}
                      label={ev.outcome}
                    />
                  </Td>
                  <Td>{ev.username ?? "—"}</Td>
                  <Td className="font-mono text-xs">{ev.ip ?? "—"}</Td>
                  <Td className="text-xs">{ev.target ?? "—"}</Td>
                  <Td className="max-w-xs truncate text-xs text-fg-muted" title={detailText(ev.detail)}>
                    {detailText(ev.detail) || "—"}
                  </Td>
                </Tr>
              ))}
            </TBody>
          </Table>
          <div className="flex justify-center border-t border-border p-3">
            {next ? (
              <Button variant="secondary" size="sm" onClick={loadOlder} disabled={older.isFetching}>
                {older.isFetching ? "Loading…" : "Load older events"}
              </Button>
            ) : (
              <p className="text-xs text-fg-muted">End of the log.</p>
            )}
          </div>
        </>
      )}
    </Card>
  );
}
