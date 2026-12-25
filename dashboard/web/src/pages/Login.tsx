import { useState, type FormEvent } from "react";
import { Navigate, useLocation, useNavigate } from "react-router";
import { ApiError } from "../lib/api";
import { useAuth } from "../lib/auth";
import { useMeta } from "../lib/queries";
import { AuthLayout } from "./AuthLayout";
import { Button } from "../components/ui/button";
import { Field, Input } from "../components/ui/form";
import { Alert, Loading, errorMessage } from "../components/ui/feedback";

const GENERIC = "Incorrect username or password.";

export function LoginPage() {
  const { session, loading, login, verifyMfa } = useAuth();
  const meta = useMeta();
  const navigate = useNavigate();
  const location = useLocation();
  const from = (location.state as { from?: string } | null)?.from ?? "/";
  const [step, setStep] = useState<"password" | "mfa">("password");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);

  if (loading) return <Loading label="Checking your session…" className="min-h-screen justify-center" />;
  if (session) return <Navigate to={session.user.must_change_password ? "/change-password" : from} replace />;

  async function submit(e: FormEvent) {
    e.preventDefault();
    setPending(true);
    setError(null);
    try {
      if (step === "password") {
        const r = await login(username.trim(), password);
        setPassword("");
        if (r.kind === "mfa") {
          setStep("mfa");
          return;
        }
      } else {
        await verifyMfa(code.replace(/\s/g, ""));
      }
      void navigate(from, { replace: true });
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) {
        if (step === "password") setPassword("");
        setError(step === "mfa" ? "That code is not valid. Try again or use a recovery code." : GENERIC);
        if (step === "mfa") setCode("");
      } else if (err instanceof ApiError && err.status === 429) {
        setError("Too many attempts. Wait a few minutes before trying again.");
      } else {
        setError(errorMessage(err));
      }
    } finally {
      setPending(false);
    }
  }

  return (
    <AuthLayout
      title={step === "password" ? "Sign in" : "Two-factor authentication"}
      subtitle={
        step === "password"
          ? "Sign in to manage backups and recovery."
          : "Enter the 6-digit code from your authenticator app, or one of your recovery codes."
      }
    >
      {meta.data?.setup_required && (
        <Alert tone="warn" title="No administrator yet" className="mb-4">
          Create the first administrator on the server:{" "}
          <code className="font-mono text-xs">vaultline-dashboard admin create --username &lt;name&gt; --role admin</code>
        </Alert>
      )}
      <form onSubmit={submit} className="space-y-4" noValidate>
        {step === "password" ? (
          <>
            <Field label="Username">
              {({ id }) => (
                <Input
                  id={id}
                  name="username"
                  autoComplete="username"
                  value={username}
                  onChange={(e) => setUsername(e.target.value)}
                  required
                />
              )}
            </Field>
            <Field label="Password">
              {({ id }) => (
                <Input
                  id={id}
                  name="password"
                  type="password"
                  autoComplete="current-password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  required
                />
              )}
            </Field>
          </>
        ) : (
          <Field label="Authentication code">
            {({ id }) => (
              <Input
                id={id}
                name="code"
                inputMode="numeric"
                autoComplete="one-time-code"
                value={code}
                onChange={(e) => setCode(e.target.value)}
                required
              />
            )}
          </Field>
        )}
        {error && (
          <Alert tone="fail" className="py-2">
            {error}
          </Alert>
        )}
        <Button
          type="submit"
          variant="primary"
          size="lg"
          className="w-full justify-center"
          disabled={pending || (step === "password" ? !username || !password : !code)}
        >
          {pending ? "Signing in…" : step === "password" ? "Sign in" : "Verify"}
        </Button>
        {step === "mfa" && (
          <button
            type="button"
            className="w-full text-center text-xs text-fg-muted hover:text-fg"
            onClick={() => {
              setStep("password");
              setCode("");
              setError(null);
            }}
          >
            Back to sign in
          </button>
        )}
      </form>
      <p className="mt-5 text-xs text-fg-muted">Forgot your password? An administrator can set a temporary one for you.</p>
    </AuthLayout>
  );
}
