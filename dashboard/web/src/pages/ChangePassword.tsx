import { Navigate, useNavigate } from "react-router";
import { useAuth } from "../lib/auth";
import { AuthLayout } from "./AuthLayout";
import { Loading } from "../components/ui/feedback";
import { PasswordForm } from "./settings/PasswordForm";

/** The forced change after a temporary password. */
export function ChangePasswordPage() {
  const { session, loading, refresh, logout } = useAuth();
  const navigate = useNavigate();
  if (loading) return <Loading className="min-h-screen justify-center" />;
  if (!session) return <Navigate to="/login" replace />;
  return (
    <AuthLayout
      title="Choose a new password"
      subtitle={
        session.user.must_change_password
          ? "Your password was set by an administrator. Choose your own before continuing."
          : "Change your password."
      }
    >
      <PasswordForm
        username={session.user.username}
        onDone={async () => {
          await refresh();
          void navigate("/", { replace: true });
        }}
      />
      <button type="button" className="mt-4 w-full text-center text-xs text-fg-muted hover:text-fg" onClick={() => void logout()}>
        Sign out
      </button>
    </AuthLayout>
  );
}
