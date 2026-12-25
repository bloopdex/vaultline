import { useState, type FormEvent } from "react";
import { ApiError, api } from "../../lib/api";
import { passwordProblem } from "../../lib/password";
import { Button } from "../../components/ui/button";
import { Field, Input } from "../../components/ui/form";
import { Alert, errorMessage } from "../../components/ui/feedback";

export function PasswordForm({ username, onDone }: { username: string; onDone(): void | Promise<void> }) {
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [confirm, setConfirm] = useState("");
  const [touched, setTouched] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState(false);
  const [pending, setPending] = useState(false);

  const problem = next ? passwordProblem(next, username) : null;
  const mismatch = confirm && next !== confirm ? "The passwords do not match." : null;

  async function submit(e: FormEvent) {
    e.preventDefault();
    setTouched(true);
    if (!current || passwordProblem(next, username) || next !== confirm) return;
    setPending(true);
    setError(null);
    try {
      await api<void>("/account/password", { method: "POST", body: { current_password: current, new_password: next } });
      setCurrent("");
      setNext("");
      setConfirm("");
      setTouched(false);
      setDone(true);
      await onDone();
    } catch (err) {
      setError(
        err instanceof ApiError && err.status === 401 ? "Your current password is not correct." : errorMessage(err),
      );
    } finally {
      setPending(false);
    }
  }

  return (
    <form onSubmit={submit} className="space-y-4" noValidate>
      <Field label="Current password">
        {({ id }) => (
          <Input id={id} type="password" autoComplete="current-password" value={current} onChange={(e) => setCurrent(e.target.value)} />
        )}
      </Field>
      <Field
        label="New password"
        hint="12 to 256 characters. Not your username, and not a common password."
        error={touched || next.length >= 12 ? problem : null}
      >
        {({ id, describedBy, invalid }) => (
          <Input
            id={id}
            type="password"
            autoComplete="new-password"
            value={next}
            onChange={(e) => setNext(e.target.value)}
            aria-describedby={describedBy}
            aria-invalid={invalid}
          />
        )}
      </Field>
      <Field label="Confirm new password" error={touched || confirm ? mismatch : null}>
        {({ id, describedBy, invalid }) => (
          <Input
            id={id}
            type="password"
            autoComplete="new-password"
            value={confirm}
            onChange={(e) => setConfirm(e.target.value)}
            aria-describedby={describedBy}
            aria-invalid={invalid}
          />
        )}
      </Field>
      {error && <Alert tone="fail">{error}</Alert>}
      {done && !error && <Alert tone="ok">Password changed. Your other sessions were signed out.</Alert>}
      <Button type="submit" variant="primary" disabled={pending}>
        {pending ? "Saving…" : "Change password"}
      </Button>
    </form>
  );
}
