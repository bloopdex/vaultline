import { Navigate, useNavigate } from "react-router";
import { useAuth } from "../lib/auth";
import { Loading, Alert } from "../components/ui/feedback";
import { Button } from "../components/ui/button";
import { ReauthProvider } from "../components/layout/reauth";
import { MfaCard } from "./settings/Account";

/** Administrators must enroll TOTP first when the server requires it (`mfa_enrollment_required`). */
export function EnrollMfaPage() {
  const { session, loading, logout } = useAuth();
  const navigate = useNavigate();
  if (loading) return <Loading className="min-h-screen justify-center" />;
  if (!session) return <Navigate to="/login" replace />;
  const enabled = session.user.mfa_enabled;
  return (
    <main className="min-h-screen bg-surface px-4 py-10">
      <div className="mx-auto w-full max-w-2xl space-y-4">
        <h1 className="text-lg font-semibold tracking-tight text-fg">Set up two-factor authentication</h1>
        <Alert tone="warn">
          This dashboard requires administrators to use two-factor authentication. Set it up to continue; nothing else
          is available until then.
        </Alert>
        <ReauthProvider>
          <MfaCard />
        </ReauthProvider>
        <div className="flex justify-between gap-2">
          <Button variant="ghost" onClick={() => void logout()}>
            Sign out
          </Button>
          {/* Not automatic: the recovery codes stay on screen until the user moves on. */}
          <Button disabled={!enabled} onClick={() => void navigate("/", { replace: true })}>
            Continue to the dashboard
          </Button>
        </div>
      </div>
    </main>
  );
}
