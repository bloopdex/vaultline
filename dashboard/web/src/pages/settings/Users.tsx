import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { MoreHorizontal, UserPlus } from "lucide-react";
import { api } from "../../lib/api";
import { useSession } from "../../lib/auth";
import { keys, useUsers } from "../../lib/queries";
import { passwordProblem } from "../../lib/password";
import type { Role, User } from "../../lib/types";
import { useReauth } from "../../components/layout/reauth";
import { ROLE_LABEL } from "../../components/layout/shell";
import { Card, CardHeader } from "../../components/ui/card";
import { Button } from "../../components/ui/button";
import { Badge, StatusBadge } from "../../components/ui/badge";
import { Time } from "../../components/ui/data";
import { ConfirmDialog, Dialog } from "../../components/ui/dialog";
import { Field, Input, Select, Switch } from "../../components/ui/form";
import { Alert, EmptyState, ErrorState, LoadingRows, errorMessage } from "../../components/ui/feedback";
import { Menu, MenuContent, MenuItem, MenuTrigger } from "../../components/ui/menu";
import { Table, TBody, Td, Th, THead, Tr } from "../../components/ui/table";
import { Guard } from "./SettingsLayout";

const ROLES: { value: Role; help: string }[] = [
  { value: "viewer", help: "Sees everything except secrets; cannot start anything." },
  { value: "operator", help: "Also runs backups, verifications and restore previews." },
  { value: "admin", help: "Also restores, manages users, settings and the audit log." },
];
const USERNAME = /^[a-z0-9][a-z0-9._-]{1,63}$/;

type Mode = { kind: "create" } | { kind: "edit" | "password" | "mfa"; user: User } | null;

export function UsersSettings() {
  return (
    <Guard perm="users.manage">
      <UsersList />
    </Guard>
  );
}

function useAction() {
  const reauth = useReauth();
  const qc = useQueryClient();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = async (action: () => Promise<unknown>, done: () => void) => {
    setPending(true);
    setError(null);
    try {
      await reauth(action);
      void qc.invalidateQueries({ queryKey: keys.users });
      void qc.invalidateQueries({ queryKey: keys.sessions });
      done();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setPending(false);
    }
  };
  return { run, pending, error, reset: () => setError(null) };
}

function UsersList() {
  const me = useSession().user;
  const q = useUsers();
  const [mode, setMode] = useState<Mode>(null);
  const close = () => setMode(null);
  return (
    <Card>
      <CardHeader
        title="Users"
        description="Accounts of this dashboard. Vaultline itself has no users."
        actions={
          <Button size="sm" onClick={() => setMode({ kind: "create" })}>
            <UserPlus /> Add user
          </Button>
        }
      />
      {q.isPending ? (
        <LoadingRows />
      ) : q.isError ? (
        <ErrorState error={q.error} onRetry={() => void q.refetch()} />
      ) : q.data.length === 0 ? (
        <EmptyState title="No user yet" />
      ) : (
        <Table label="Users">
          <THead>
            <tr>
              <Th>User</Th>
              <Th>Role</Th>
              <Th>Status</Th>
              <Th>Two-factor</Th>
              <Th>Last sign-in</Th>
              <Th>
                <span className="sr-only">Actions</span>
              </Th>
            </tr>
          </THead>
          <TBody>
            {q.data.map((u) => {
              const locked = u.locked_until && new Date(u.locked_until) > new Date();
              return (
                <Tr key={u.id}>
                  <Td>
                    <span className="font-medium">{u.display_name || u.username}</span>
                    <span className="block font-mono text-xs text-fg-muted">
                      {u.username}
                      {u.id === me.id && " (you)"}
                    </span>
                  </Td>
                  <Td>{ROLE_LABEL[u.role]}</Td>
                  <Td>
                    {!u.active ? (
                      <StatusBadge tone="unknown" label="Disabled" />
                    ) : locked ? (
                      <StatusBadge tone="warn" label="Locked" />
                    ) : (
                      <StatusBadge tone="ok" label="Active" />
                    )}
                    {u.must_change_password && <Badge tone="info" className="ml-1">Must change password</Badge>}
                  </Td>
                  <Td>{u.mfa_enabled ? "Enabled" : "Off"}</Td>
                  <Td>
                    <Time value={u.last_login_at} />
                  </Td>
                  <Td className="text-right">
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon" variant="ghost" aria-label={`Actions for ${u.username}`}>
                          <MoreHorizontal />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        <MenuItem onSelect={() => setMode({ kind: "edit", user: u })}>Edit role and status</MenuItem>
                        <MenuItem onSelect={() => setMode({ kind: "password", user: u })}>Reset password</MenuItem>
                        <MenuItem disabled={!u.mfa_enabled} onSelect={() => setMode({ kind: "mfa", user: u })}>
                          Reset two-factor
                        </MenuItem>
                      </MenuContent>
                    </Menu>
                  </Td>
                </Tr>
              );
            })}
          </TBody>
        </Table>
      )}
      {mode?.kind === "create" && <CreateUser onClose={close} />}
      {mode?.kind === "edit" && <EditUser user={mode.user} self={mode.user.id === me.id} onClose={close} />}
      {mode?.kind === "password" && <ResetPassword user={mode.user} onClose={close} />}
      {mode?.kind === "mfa" && <ResetMfa user={mode.user} onClose={close} />}
    </Card>
  );
}

function TempPassword({ value, onChange, error }: { value: string; onChange(v: string): void; error?: string | null }) {
  return (
    <Field label="Temporary password" hint="12 to 256 characters. The user must change it at first sign-in." error={error}>
      {(f) => (
        <Input
          id={f.id}
          aria-describedby={f.describedBy}
          aria-invalid={f.invalid}
          type="password"
          autoComplete="new-password"
          value={value}
          onChange={(e) => onChange(e.target.value)}
        />
      )}
    </Field>
  );
}

function CreateUser({ onClose }: { onClose(): void }) {
  const a = useAction();
  const [username, setUsername] = useState("");
  const [display, setDisplay] = useState("");
  const [role, setRole] = useState<Role>("viewer");
  const [password, setPassword] = useState("");
  const [touched, setTouched] = useState(false);
  const nameError = touched && !USERNAME.test(username) ? "2–64 characters: lower-case letters, digits, '.', '_' or '-'." : null;
  const pwError = touched ? passwordProblem(password, username) : null;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    setTouched(true);
    if (!USERNAME.test(username) || passwordProblem(password, username)) return;
    void a.run(
      () => api<User>("/users", { method: "POST", body: { username, display_name: display, role, temporary_password: password } }),
      onClose,
    );
  };
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()} title="Add user">
      <form onSubmit={submit} className="space-y-4" noValidate>
        {a.error && <Alert tone="fail">{a.error}</Alert>}
        <Field label="Username" error={nameError}>
          {(f) => (
            <Input id={f.id} aria-describedby={f.describedBy} aria-invalid={f.invalid} autoComplete="off" value={username} onChange={(e) => setUsername(e.target.value)} />
          )}
        </Field>
        <Field label="Display name">
          {(f) => <Input id={f.id} value={display} onChange={(e) => setDisplay(e.target.value)} />}
        </Field>
        <RoleSelect value={role} onChange={setRole} />
        <TempPassword value={password} onChange={setPassword} error={pwError} />
        <div className="flex justify-end gap-2">
          <Button type="button" variant="secondary" onClick={onClose}>
            Cancel
          </Button>
          <Button type="submit" disabled={a.pending}>
            {a.pending ? "Creating…" : "Create user"}
          </Button>
        </div>
      </form>
    </Dialog>
  );
}

function RoleSelect({ value, onChange, disabled }: { value: Role; onChange(r: Role): void; disabled?: boolean }) {
  return (
    <Field label="Role" hint={ROLES.find((r) => r.value === value)?.help}>
      {(f) => (
        <Select id={f.id} aria-describedby={f.describedBy} value={value} disabled={disabled} onChange={(e) => onChange(e.target.value as Role)}>
          {ROLES.map((r) => (
            <option key={r.value} value={r.value}>
              {ROLE_LABEL[r.value]}
            </option>
          ))}
        </Select>
      )}
    </Field>
  );
}

function EditUser({ user, self, onClose }: { user: User; self: boolean; onClose(): void }) {
  const a = useAction();
  const [display, setDisplay] = useState(user.display_name);
  const [role, setRole] = useState(user.role);
  const [active, setActive] = useState(user.active);
  const submit = (e: FormEvent) => {
    e.preventDefault();
    const body: Record<string, unknown> = {};
    if (display !== user.display_name) body.display_name = display;
    if (role !== user.role) body.role = role;
    if (active !== user.active) body.active = active;
    if (!Object.keys(body).length) return onClose();
    void a.run(() => api<User>(`/users/${user.id}`, { method: "PATCH", body }), onClose);
  };
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()} title={`Edit ${user.username}`}>
      <form onSubmit={submit} className="space-y-4">
        {a.error && <Alert tone="fail">{a.error}</Alert>}
        <Field label="Display name">{(f) => <Input id={f.id} value={display} onChange={(e) => setDisplay(e.target.value)} />}</Field>
        <RoleSelect value={role} onChange={setRole} disabled={self} />
        <Switch
          label="Account enabled"
          description={self ? "You cannot disable your own account." : "Disabling signs the user out everywhere."}
          checked={active}
          onCheckedChange={setActive}
          disabled={self}
        />
        <div className="flex justify-end gap-2">
          <Button type="button" variant="secondary" onClick={onClose}>
            Cancel
          </Button>
          <Button type="submit" disabled={a.pending}>
            Save
          </Button>
        </div>
      </form>
    </Dialog>
  );
}

function ResetPassword({ user, onClose }: { user: User; onClose(): void }) {
  const a = useAction();
  const [password, setPassword] = useState("");
  const [touched, setTouched] = useState(false);
  const problem = touched ? passwordProblem(password, user.username) : null;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    setTouched(true);
    if (passwordProblem(password, user.username)) return;
    void a.run(() => api<void>(`/users/${user.id}/password`, { method: "POST", body: { temporary_password: password } }), onClose);
  };
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()} title={`Reset the password of ${user.username}`} description="Their sessions are signed out.">
      <form onSubmit={submit} className="space-y-4" noValidate>
        {a.error && <Alert tone="fail">{a.error}</Alert>}
        <TempPassword value={password} onChange={setPassword} error={problem} />
        <div className="flex justify-end gap-2">
          <Button type="button" variant="secondary" onClick={onClose}>
            Cancel
          </Button>
          <Button type="submit" variant="danger" disabled={a.pending}>
            Reset password
          </Button>
        </div>
      </form>
    </Dialog>
  );
}

function ResetMfa({ user, onClose }: { user: User; onClose(): void }) {
  const a = useAction();
  return (
    <ConfirmDialog
      open
      onOpenChange={(o) => !o && onClose()}
      title={`Reset two-factor for ${user.username}?`}
      description="They will sign in with the password only until they set it up again."
      confirmLabel="Reset two-factor"
      danger
      pending={a.pending}
      onConfirm={() => void a.run(() => api<void>(`/users/${user.id}/mfa/reset`, { method: "POST" }), onClose)}
    >
      {a.error && <Alert tone="fail">{a.error}</Alert>}
    </ConfirmDialog>
  );
}
