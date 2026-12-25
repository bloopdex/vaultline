import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { api, enc } from "../../lib/api";
import { useAllSessions, keys } from "../../lib/queries";
import type { SessionInfo } from "../../lib/types";
import { Card, CardHeader } from "../../components/ui/card";
import { Button } from "../../components/ui/button";
import { Badge } from "../../components/ui/badge";
import { Time } from "../../components/ui/data";
import { ConfirmDialog } from "../../components/ui/dialog";
import { Alert, EmptyState, ErrorState, LoadingRows, errorMessage } from "../../components/ui/feedback";
import { Table, TBody, Td, Th, THead, Tr } from "../../components/ui/table";
import { Guard } from "./SettingsLayout";

/** A short, readable form of a user agent; the full string is in the title. */
function agent(ua: string | null | undefined): string {
  if (!ua) return "Unknown device";
  const browser = /Firefox|Edg|Chrome|Safari/.exec(ua)?.[0]?.replace("Edg", "Edge") ?? "Browser";
  const os = /Windows|Mac OS X|Android|iPhone|Linux/.exec(ua)?.[0]?.replace("Mac OS X", "macOS") ?? "";
  return os ? `${browser} on ${os}` : browser;
}

export function SessionsTable({
  sessions,
  showUser,
  revokePath,
  invalidate,
  label,
}: {
  sessions: SessionInfo[];
  showUser?: boolean;
  revokePath: string;
  invalidate: readonly unknown[];
  label: string;
}) {
  const qc = useQueryClient();
  const [target, setTarget] = useState<SessionInfo | null>(null);
  const revoke = useMutation({
    mutationFn: (id: string) => api<void>(`${revokePath}/${enc(id)}`, { method: "DELETE" }),
    onSuccess: () => {
      setTarget(null);
      void qc.invalidateQueries({ queryKey: invalidate });
    },
  });
  if (!sessions.length) return <EmptyState title="No active session" />;
  return (
    <>
      <Table label={label}>
        <THead>
          <tr>
            {showUser && <Th>User</Th>}
            <Th>Device</Th>
            <Th>IP address</Th>
            <Th>Signed in</Th>
            <Th>Last active</Th>
            <Th>Expires</Th>
            <Th>
              <span className="sr-only">Actions</span>
            </Th>
          </tr>
        </THead>
        <TBody>
          {sessions.map((s) => (
            <Tr key={s.id}>
              {showUser && <Td className="font-medium">{s.username ?? "—"}</Td>}
              <Td title={s.user_agent ?? undefined}>
                {agent(s.user_agent)} {s.current && <Badge tone="info">This session</Badge>}
              </Td>
              <Td className="font-mono text-xs">{s.ip ?? "—"}</Td>
              <Td>
                <Time value={s.created_at} />
              </Td>
              <Td>
                <Time value={s.last_seen_at} />
              </Td>
              <Td>
                <Time value={s.expires_at} />
              </Td>
              <Td className="text-right">
                {!s.current && (
                  <Button size="sm" variant="outlineDanger" onClick={() => setTarget(s)}>
                    Revoke
                  </Button>
                )}
              </Td>
            </Tr>
          ))}
        </TBody>
      </Table>
      <ConfirmDialog
        open={!!target}
        onOpenChange={(o) => !o && setTarget(null)}
        title="Revoke this session?"
        description={`${agent(target?.user_agent)}${target?.username ? ` (${target.username})` : ""} will be signed out at its next request.`}
        confirmLabel="Revoke session"
        danger
        pending={revoke.isPending}
        onConfirm={() => target && revoke.mutate(target.id)}
      >
        {revoke.isError && <Alert tone="fail">{errorMessage(revoke.error)}</Alert>}
      </ConfirmDialog>
    </>
  );
}

export function SessionsSettings() {
  return (
    <Guard perm="users.manage">
      <AllSessions />
    </Guard>
  );
}

function AllSessions() {
  const q = useAllSessions();
  return (
    <Card>
      <CardHeader title="Active sessions" description="Every signed-in browser, for every user." />
      {q.isPending ? (
        <LoadingRows />
      ) : q.isError ? (
        <ErrorState error={q.error} onRetry={() => void q.refetch()} />
      ) : (
        <SessionsTable sessions={q.data} showUser revokePath="/sessions" invalidate={keys.sessions} label="All sessions" />
      )}
    </Card>
  );
}
