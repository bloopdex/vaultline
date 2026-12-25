import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { api } from "../../lib/api";
import { keys, useSettings } from "../../lib/queries";
import type { Settings } from "../../lib/types";
import { useReauth } from "../../components/layout/reauth";
import { Card, CardBody, CardHeader } from "../../components/ui/card";
import { Button } from "../../components/ui/button";
import { Field, Input, Switch } from "../../components/ui/form";
import { Alert, ErrorState, LoadingRows, errorMessage } from "../../components/ui/feedback";
import { Guard } from "./SettingsLayout";

export function SecuritySettings() {
  return (
    <Guard perm="settings.manage">
      <SecurityForm />
    </Guard>
  );
}

function SecurityForm() {
  const q = useSettings();
  if (q.isPending) return <LoadingRows />;
  if (q.isError) return <ErrorState error={q.error} onRetry={() => void q.refetch()} />;
  return <Form initial={q.data} />;
}

function inRange(v: string, min: number, max: number): boolean {
  const n = Number(v);
  return Number.isInteger(n) && n >= min && n <= max;
}

function Form({ initial }: { initial: Settings }) {
  const reauth = useReauth();
  const qc = useQueryClient();
  const [s, setS] = useState(initial);
  const [idle, setIdle] = useState(String(initial.session_idle_minutes));
  const [max, setMax] = useState(String(initial.session_max_hours));
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [pending, setPending] = useState(false);
  const idleError = inRange(idle, 5, 240) ? null : "Between 5 and 240 minutes.";
  const maxError = inRange(max, 1, 72) ? null : "Between 1 and 72 hours.";

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (idleError || maxError) return;
    setPending(true);
    setError(null);
    setSaved(false);
    try {
      const body = { ...s, session_idle_minutes: Number(idle), session_max_hours: Number(max) };
      const next = await reauth(() => api<Settings>("/settings", { method: "PUT", body }));
      qc.setQueryData(keys.settings, next);
      setSaved(true);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setPending(false);
    }
  }

  return (
    <form onSubmit={submit} noValidate className="space-y-6">
      <Card>
        <CardHeader title="Sessions" />
        <CardBody className="grid max-w-lg gap-4 sm:grid-cols-2">
          <Field label="Sign out after inactivity (minutes)" error={idleError}>
            {(f) => (
              <Input id={f.id} aria-describedby={f.describedBy} aria-invalid={f.invalid} type="number" min={5} max={240} value={idle} onChange={(e) => setIdle(e.target.value)} />
            )}
          </Field>
          <Field label="Maximum session length (hours)" error={maxError}>
            {(f) => (
              <Input id={f.id} aria-describedby={f.describedBy} aria-invalid={f.invalid} type="number" min={1} max={72} value={max} onChange={(e) => setMax(e.target.value)} />
            )}
          </Field>
        </CardBody>
      </Card>
      <Card>
        <CardHeader title="Permissions and sign-in" />
        <CardBody className="max-w-xl space-y-4">
          <Switch
            label="Operators may run real restores"
            description="Off: only administrators restore. Previews stay available to operators."
            checked={s.operator_can_restore}
            onCheckedChange={(v) => setS({ ...s, operator_can_restore: v })}
          />
          <Switch
            label="Administrators may overwrite existing files"
            description="Off: restores never replace a file that already exists in the staging target."
            checked={s.admin_can_overwrite}
            onCheckedChange={(v) => setS({ ...s, admin_can_overwrite: v })}
          />
          <Switch
            label="Require two-factor authentication for administrators"
            description="Administrators without it are asked to set it up before anything else."
            checked={s.require_mfa_for_admins}
            onCheckedChange={(v) => setS({ ...s, require_mfa_for_admins: v })}
          />
        </CardBody>
      </Card>
      {error && <Alert tone="fail">{error}</Alert>}
      {saved && <Alert tone="ok">Settings saved. New limits apply to new sessions.</Alert>}
      <Button type="submit" disabled={pending}>
        {pending ? "Saving…" : "Save settings"}
      </Button>
    </form>
  );
}
