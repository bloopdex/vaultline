import { useState, type FormEvent } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import QRCode from "qrcode";
import { ShieldCheck } from "lucide-react";
import { api } from "../../lib/api";
import { useAuth, useSession } from "../../lib/auth";
import { keys, useMySessions, usePreferences } from "../../lib/queries";
import { useSelectedApp } from "../../lib/app-context";
import { useTheme } from "../../lib/theme";
import type { Preferences } from "../../lib/types";
import { useReauth } from "../../components/layout/reauth";
import { ROLE_LABEL } from "../../components/layout/shell";
import { Card, CardBody, CardHeader } from "../../components/ui/card";
import { Button } from "../../components/ui/button";
import { StatusBadge } from "../../components/ui/badge";
import { KeyValue, Time } from "../../components/ui/data";
import { Field, Input, Select } from "../../components/ui/form";
import { Alert, ErrorState, LoadingRows, errorMessage } from "../../components/ui/feedback";
import { PasswordForm } from "./PasswordForm";
import { SessionsTable } from "./Sessions";

export function AccountSettings() {
  const session = useSession();
  const u = session.user;
  return (
    <>
      <Card>
        <CardHeader title="Profile" />
        <CardBody>
          <KeyValue
            items={[
              ["Username", <span key="u" className="font-mono">{u.username}</span>],
              ["Display name", u.display_name || "—"],
              ["Role", ROLE_LABEL[u.role]],
              ["Last sign-in", <Time key="l" value={u.last_login_at} />],
              ["Session expires", <Time key="e" value={session.expires_at} />],
            ]}
          />
        </CardBody>
      </Card>
      <Card>
        <CardHeader title="Password" description="Changing it signs out your other sessions." />
        <CardBody className="max-w-md">
          <PasswordForm username={u.username} onDone={() => undefined} />
        </CardBody>
      </Card>
      <MfaCard />
      <MySessions />
      <PreferencesCard />
    </>
  );
}

export function MfaCard() {
  const { session, refresh } = useAuth();
  const reauth = useReauth();
  const [setup, setSetup] = useState<{ secret: string; qr: string } | null>(null);
  const [code, setCode] = useState("");
  const [codes, setCodes] = useState<string[] | null>(null);
  const [disabling, setDisabling] = useState(false);
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const enabled = !!session?.user.mfa_enabled;

  async function run(action: () => Promise<void>) {
    setPending(true);
    setError(null);
    try {
      await reauth(action);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setPending(false);
    }
  }

  const start = () =>
    run(async () => {
      const r = await api<{ secret: string; otpauth_uri: string }>("/account/mfa/setup", { method: "POST" });
      setSetup({ secret: r.secret, qr: await QRCode.toDataURL(r.otpauth_uri, { margin: 1, width: 192 }) });
      setCode("");
    });

  const enable = (e: FormEvent) => {
    e.preventDefault();
    if (!/^\d{6}$/.test(code.trim())) return setError("Enter the 6-digit code from your authenticator app.");
    void run(async () => {
      const r = await api<{ recovery_codes: string[] }>("/account/mfa/enable", { method: "POST", body: { code: code.trim() } });
      setCodes(r.recovery_codes);
      setSetup(null);
      await refresh();
    });
  };

  const disable = (e: FormEvent) => {
    e.preventDefault();
    if (!password) return setError("Enter your password.");
    void run(async () => {
      await api<void>("/account/mfa/disable", { method: "POST", body: { password } });
      setPassword("");
      setDisabling(false);
      await refresh();
    });
  };

  return (
    <Card>
      <CardHeader
        title="Two-factor authentication"
        description="A time-based code from an authenticator app (TOTP), asked at every sign-in."
        actions={<StatusBadge tone={enabled ? "ok" : "unknown"} label={enabled ? "Enabled" : "Not enabled"} />}
      />
      <CardBody className="space-y-4">
        {error && <Alert tone="fail">{error}</Alert>}
        {codes && (
          <Alert tone="warn" title="Save your recovery codes now">
            <p>Each code signs you in once if you lose your device. They are shown only this once.</p>
            <ul className="mt-2 grid grid-cols-2 gap-1 font-mono text-xs sm:grid-cols-5" aria-label="Recovery codes">
              {codes.map((c) => (
                <li key={c}>{c}</li>
              ))}
            </ul>
            <div className="mt-3 flex gap-2">
              <Button size="sm" variant="secondary" onClick={() => void navigator.clipboard?.writeText(codes.join("\n"))}>
                Copy codes
              </Button>
              <Button size="sm" variant="ghost" onClick={() => setCodes(null)}>
                I have saved them
              </Button>
            </div>
          </Alert>
        )}
        {!enabled && !setup && (
          <Button onClick={() => void start()} disabled={pending}>
            <ShieldCheck /> Set up two-factor authentication
          </Button>
        )}
        {setup && (
          <form onSubmit={enable} className="flex flex-col gap-4 sm:flex-row">
            <img src={setup.qr} alt="QR code to scan with your authenticator app" className="size-48 rounded-md border border-border bg-white p-1" />
            <div className="space-y-3">
              <p className="text-sm text-fg-muted">
                Scan the code with an authenticator app, or enter this key by hand:
              </p>
              <p className="font-mono text-xs break-all select-all">{setup.secret}</p>
              <Field label="Code from the app">
                {(f) => (
                  <Input
                    id={f.id}
                    aria-describedby={f.describedBy}
                    inputMode="numeric"
                    autoComplete="one-time-code"
                    value={code}
                    onChange={(e) => setCode(e.target.value)}
                    className="w-40"
                  />
                )}
              </Field>
              <div className="flex gap-2">
                <Button type="submit" disabled={pending}>
                  Enable
                </Button>
                <Button type="button" variant="ghost" onClick={() => setSetup(null)}>
                  Cancel
                </Button>
              </div>
            </div>
          </form>
        )}
        {enabled && !disabling && (
          <Button variant="outlineDanger" onClick={() => setDisabling(true)}>
            Turn off two-factor authentication
          </Button>
        )}
        {enabled && disabling && (
          <form onSubmit={disable} className="max-w-sm space-y-3">
            <Field label="Your password">
              {(f) => (
                <Input
                  id={f.id}
                  type="password"
                  autoComplete="current-password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                />
              )}
            </Field>
            <div className="flex gap-2">
              <Button type="submit" variant="danger" disabled={pending}>
                Turn off
              </Button>
              <Button type="button" variant="ghost" onClick={() => setDisabling(false)}>
                Cancel
              </Button>
            </div>
          </form>
        )}
      </CardBody>
    </Card>
  );
}

function MySessions() {
  const q = useMySessions();
  return (
    <Card>
      <CardHeader title="My sessions" description="Browsers signed in to your account." />
      {q.isPending ? (
        <LoadingRows rows={2} />
      ) : q.isError ? (
        <ErrorState error={q.error} onRetry={() => void q.refetch()} />
      ) : (
        <SessionsTable sessions={q.data} revokePath="/account/sessions" invalidate={keys.mySessions} label="My sessions" />
      )}
    </Card>
  );
}

function PreferencesCard() {
  const q = usePreferences();
  const { apps } = useSelectedApp();
  const { setTheme, setDensity } = useTheme();
  const qc = useQueryClient();
  const save = useMutation({
    mutationFn: (p: Preferences) => api<Preferences>("/account/preferences", { method: "PUT", body: p }),
    onSuccess: (p) => qc.setQueryData(keys.preferences, p),
  });
  const update = (patch: Partial<Preferences>) => {
    if (!q.data) return;
    const next = { ...q.data, ...patch };
    if (patch.theme) setTheme(patch.theme);
    if (patch.density) setDensity(patch.density);
    save.mutate(next);
  };
  return (
    <Card>
      <CardHeader title="Preferences" description="Saved to your account, on every browser." />
      <CardBody>
        {q.isPending ? (
          <LoadingRows rows={3} />
        ) : q.isError ? (
          <ErrorState error={q.error} />
        ) : (
          <div className="grid max-w-xl gap-4 sm:grid-cols-3">
            <Field label="Theme">
              {(f) => (
                <Select id={f.id} value={q.data.theme} onChange={(e) => update({ theme: e.target.value as Preferences["theme"] })}>
                  <option value="system">System</option>
                  <option value="light">Light</option>
                  <option value="dark">Dark</option>
                </Select>
              )}
            </Field>
            <Field label="Density">
              {(f) => (
                <Select id={f.id} value={q.data.density} onChange={(e) => update({ density: e.target.value as Preferences["density"] })}>
                  <option value="comfortable">Comfortable</option>
                  <option value="compact">Compact</option>
                </Select>
              )}
            </Field>
            <Field label="Default application">
              {(f) => (
                <Select id={f.id} value={q.data.default_app ?? ""} onChange={(e) => update({ default_app: e.target.value || null })}>
                  <option value="">First in the list</option>
                  {apps.map((a) => (
                    <option key={a}>{a}</option>
                  ))}
                </Select>
              )}
            </Field>
          </div>
        )}
        {save.isError && (
          <Alert tone="fail" className="mt-3">
            {errorMessage(save.error)}
          </Alert>
        )}
        {save.isSuccess && <p className="mt-3 text-xs text-ok" role="status">Saved.</p>}
      </CardBody>
    </Card>
  );
}
