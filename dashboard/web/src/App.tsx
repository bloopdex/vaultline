import { useEffect, type ReactNode } from "react";
import { Navigate, Outlet, useLocation, type RouteObject } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { ApiError } from "./lib/api";
import { AuthProvider, useAuth } from "./lib/auth";
import { ThemeProvider, useTheme } from "./lib/theme";
import { SelectedAppProvider } from "./lib/app-context";
import { usePreferences } from "./lib/queries";
import { TooltipProvider } from "./components/ui/menu";
import { Loading } from "./components/ui/feedback";
import { AppShell } from "./components/layout/shell";
import { ReauthProvider } from "./components/layout/reauth";
import { LoginPage } from "./pages/Login";
import { ChangePasswordPage } from "./pages/ChangePassword";
import { EnrollMfaPage } from "./pages/EnrollMfa";
import { OverviewPage } from "./pages/Overview";
import { ApplicationsPage, ApplicationDetailPage } from "./pages/Applications";
import { BackupsPage } from "./pages/Backups";
import { SnapshotsPage } from "./pages/Snapshots";
import { RestorePage } from "./pages/Restore";
import { VerificationPage } from "./pages/Verification";
import { RetentionPage } from "./pages/Retention";
import { HistoryPage } from "./pages/History";
import { NotificationsPage } from "./pages/Notifications";
import { DiagnosticsPage } from "./pages/Diagnostics";
import { NotFoundPage } from "./pages/NotFound";
import { SettingsLayout } from "./pages/settings/SettingsLayout";
import { AccountSettings } from "./pages/settings/Account";
import { UsersSettings } from "./pages/settings/Users";
import { SessionsSettings } from "./pages/settings/Sessions";
import { SecuritySettings } from "./pages/settings/Security";
import { AuditSettings } from "./pages/settings/Audit";
import { ConfigurationSettings } from "./pages/settings/Configuration";
import { ServerSettings } from "./pages/settings/Server";

export function makeQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: {
        // Auth and permission errors are final; network and backend errors get one retry.
        retry: (count, error) => !(error instanceof ApiError && error.status >= 400 && error.status < 500) && count < 1,
        refetchOnWindowFocus: false,
      },
    },
  });
}

export function Providers({ client, children }: { client: QueryClient; children: ReactNode }) {
  return (
    <QueryClientProvider client={client}>
      <ThemeProvider>
        <TooltipProvider delayDuration={300}>
          <AuthProvider>{children}</AuthProvider>
        </TooltipProvider>
      </ThemeProvider>
    </QueryClientProvider>
  );
}

/** Applies the theme and density saved on the server once they are known. */
function PreferencesSync() {
  const prefs = usePreferences();
  const { setTheme, setDensity } = useTheme();
  const data = prefs.data;
  useEffect(() => {
    if (!data) return;
    setTheme(data.theme);
    setDensity(data.density);
  }, [data, setTheme, setDensity]);
  return null;
}

function RequireAuth() {
  const { session, loading } = useAuth();
  const location = useLocation();
  if (loading) return <Loading label="Checking your session…" className="min-h-screen justify-center" />;
  if (!session) return <Navigate to="/login" replace state={{ from: location.pathname + location.search }} />;
  if (session.user.must_change_password) return <Navigate to="/change-password" replace />;
  if (session.mfa_enrollment_required) return <Navigate to="/enroll-mfa" replace />;
  return (
    <SelectedAppProvider>
      <ReauthProvider>
        <PreferencesSync />
        <AppShell>
          <Outlet />
        </AppShell>
      </ReauthProvider>
    </SelectedAppProvider>
  );
}

export const routes: RouteObject[] = [
  { path: "/login", element: <LoginPage /> },
  { path: "/change-password", element: <ChangePasswordPage /> },
  { path: "/enroll-mfa", element: <EnrollMfaPage /> },
  {
    element: <RequireAuth />,
    children: [
      { index: true, element: <OverviewPage /> },
      { path: "apps", element: <ApplicationsPage /> },
      { path: "apps/:app", element: <ApplicationDetailPage /> },
      { path: "backups", element: <BackupsPage /> },
      { path: "snapshots", element: <SnapshotsPage /> },
      { path: "restore", element: <RestorePage /> },
      { path: "verification", element: <VerificationPage /> },
      { path: "retention", element: <RetentionPage /> },
      { path: "history", element: <HistoryPage /> },
      { path: "notifications", element: <NotificationsPage /> },
      { path: "diagnostics", element: <DiagnosticsPage /> },
      {
        path: "settings",
        element: <SettingsLayout />,
        children: [
          { index: true, element: <Navigate to="account" replace /> },
          { path: "account", element: <AccountSettings /> },
          { path: "users", element: <UsersSettings /> },
          { path: "sessions", element: <SessionsSettings /> },
          { path: "security", element: <SecuritySettings /> },
          { path: "audit", element: <AuditSettings /> },
          { path: "configuration", element: <ConfigurationSettings /> },
          { path: "server", element: <ServerSettings /> },
        ],
      },
      { path: "*", element: <NotFoundPage /> },
    ],
  },
];
