import { useState, type ReactNode } from "react";
import { Link, NavLink, Outlet, useLocation, useNavigate } from "react-router";
import {
  Activity,
  AppWindow,
  Archive,
  Bell,
  BookCheck,
  CalendarClock,
  ChevronRight,
  DatabaseBackup,
  History as HistoryIcon,
  LayoutDashboard,
  LogOut,
  Menu as MenuIcon,
  Monitor,
  Moon,
  RotateCcw,
  Settings as SettingsIcon,
  Stethoscope,
  Sun,
  UserRound,
  type LucideIcon,
} from "lucide-react";
import { useAuth, useSession } from "../../lib/auth";
import { useSelectedApp } from "../../lib/app-context";
import { useQueryClient } from "@tanstack/react-query";
import { api } from "../../lib/api";
import { keys, useMarkRead, useNotifications, usePreferences, useStatuses, useSystem } from "../../lib/queries";
import { overallState, STATE_LABEL } from "../../lib/domain";
import { useTheme, type ThemeChoice } from "../../lib/theme";
import type { Permission } from "../../lib/types";
import { cn } from "../../lib/cn";
import { Button } from "../ui/button";
import { StatusDot } from "../ui/badge";
import { Sheet } from "../ui/dialog";
import {
  Menu,
  MenuContent,
  MenuItem,
  MenuLabel,
  MenuRadioGroup,
  MenuRadioItem,
  MenuSeparator,
  MenuTrigger,
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "../ui/menu";
import { Select } from "../ui/form";
import { Alert } from "../ui/feedback";
import { Time } from "../ui/data";
import { OperationWatcher } from "../ops";

interface NavItem {
  to: string;
  label: string;
  icon: LucideIcon;
  permission?: Permission;
  end?: boolean;
}

export const NAV: { group: string; items: NavItem[] }[] = [
  {
    group: "Monitor",
    items: [
      { to: "/", label: "Overview", icon: LayoutDashboard, end: true },
      { to: "/apps", label: "Applications", icon: AppWindow },
      { to: "/notifications", label: "Notifications", icon: Bell },
    ],
  },
  {
    group: "Operate",
    items: [
      { to: "/backups", label: "Backups", icon: DatabaseBackup },
      { to: "/restore", label: "Restore", icon: RotateCcw, permission: "restore.preview" },
      { to: "/snapshots", label: "Snapshots", icon: Archive },
    ],
  },
  {
    group: "Assurance",
    items: [
      { to: "/verification", label: "Verification", icon: BookCheck },
      { to: "/retention", label: "Retention & schedules", icon: CalendarClock },
      { to: "/history", label: "Operation history", icon: HistoryIcon },
    ],
  },
  {
    group: "System",
    items: [
      { to: "/diagnostics", label: "Diagnostics", icon: Stethoscope },
      { to: "/settings", label: "Settings", icon: SettingsIcon },
    ],
  },
];

/** Pages that work on one application show the switcher in the top bar. */
const APP_SCOPED = ["/backups", "/restore", "/snapshots", "/verification", "/retention", "/diagnostics"];

function Brand() {
  return (
    <Link to="/" className="flex items-center gap-2 px-2 font-semibold tracking-tight text-fg">
      <span aria-hidden className="flex size-6 items-center justify-center rounded-md bg-primary text-primary-fg">
        <DatabaseBackup className="size-3.5" />
      </span>
      Vaultline
    </Link>
  );
}

function SidebarNav({ onNavigate }: { onNavigate?(): void }) {
  const { can } = useAuth();
  return (
    <nav aria-label="Main" className="space-y-5">
      {NAV.map((g) => {
        const items = g.items.filter((i) => !i.permission || can(i.permission));
        if (items.length === 0) return null;
        return (
          <div key={g.group}>
            <p className="px-2 pb-1 text-[11px] font-medium tracking-wide text-fg-subtle uppercase">{g.group}</p>
            <ul className="space-y-0.5">
              {items.map((item) => (
                <li key={item.to}>
                  <NavLink
                    to={item.to}
                    end={item.end}
                    onClick={onNavigate}
                    className={({ isActive }) =>
                      cn(
                        "flex items-center gap-2.5 rounded-md px-2 py-1.5 text-sm transition-colors",
                        isActive ? "bg-muted font-medium text-fg" : "text-fg-muted hover:bg-muted hover:text-fg",
                      )
                    }
                  >
                    <item.icon aria-hidden className="size-4" />
                    {item.label}
                  </NavLink>
                </li>
              ))}
            </ul>
          </div>
        );
      })}
    </nav>
  );
}

const CRUMB: Record<string, string> = {
  apps: "Applications",
  backups: "Backups",
  restore: "Restore",
  snapshots: "Snapshots",
  verification: "Verification",
  retention: "Retention & schedules",
  history: "Operation history",
  notifications: "Notifications",
  diagnostics: "Diagnostics",
  settings: "Settings",
  account: "My account",
  users: "Users",
  sessions: "Sessions",
  security: "Security",
  audit: "Audit log",
  configuration: "Vaultline configuration",
  server: "Server",
};

function Breadcrumbs() {
  const { pathname } = useLocation();
  const parts = pathname.split("/").filter(Boolean);
  const crumbs = [{ to: "/", label: "Overview" }, ...parts.map((p, i) => ({
    to: "/" + parts.slice(0, i + 1).join("/"),
    label: CRUMB[p] ?? decodeURIComponent(p),
  }))];
  if (parts.length === 0) crumbs.splice(1);
  return (
    <nav aria-label="Breadcrumb" className="min-w-0">
      <ol className="flex min-w-0 items-center gap-1 text-sm">
        {crumbs.map((c, i) => {
          const last = i === crumbs.length - 1;
          return (
            <li key={c.to} className={cn("flex min-w-0 items-center gap-1", !last && "hidden sm:flex")}>
              {i > 0 && <ChevronRight aria-hidden className="size-3.5 shrink-0 text-fg-subtle" />}
              {last ? (
                <span aria-current="page" className="truncate font-medium text-fg">
                  {c.label}
                </span>
              ) : (
                <Link to={c.to} className="truncate text-fg-muted hover:text-fg">
                  {c.label}
                </Link>
              )}
            </li>
          );
        })}
      </ol>
    </nav>
  );
}

function HealthIndicator() {
  const { apps } = useSelectedApp();
  const statuses = useStatuses(apps);
  const loading = statuses.some((s) => s.isPending);
  const state = overallState(statuses.map((s) => s.data));
  const tone = loading ? "unknown" : state;
  return (
    <Link
      to="/"
      className="hidden items-center gap-2 rounded-md border border-border px-2 py-1 text-xs text-fg-muted hover:bg-muted md:flex"
      aria-label={`System health: ${loading ? "checking" : STATE_LABEL[state]}`}
    >
      <StatusDot tone={tone} />
      {loading ? "Checking…" : STATE_LABEL[state]}
    </Link>
  );
}

function NotificationsButton() {
  const n = useNotifications();
  const mark = useMarkRead();
  const list = n.data?.notifications ?? [];
  const unread = n.data?.unread ?? 0;
  return (
    <Popover>
      <PopoverTrigger asChild>
        <Button variant="ghost" size="icon" aria-label={unread ? `Notifications, ${unread} unread` : "Notifications"} className="relative">
          <Bell />
          {unread > 0 && (
            <span className="absolute top-1 right-1 flex min-w-4 items-center justify-center rounded-full bg-fail px-1 text-[10px] leading-4 font-semibold text-white dark:text-[#1a0505]">
              {unread > 9 ? "9+" : unread}
            </span>
          )}
        </Button>
      </PopoverTrigger>
      <PopoverContent className="w-80">
        <div className="flex items-center justify-between border-b border-border px-3 py-2">
          <p className="text-sm font-semibold">Notifications</p>
          <Button size="sm" variant="ghost" disabled={unread === 0 || mark.isPending} onClick={() => mark.mutate({ all: true })}>
            Mark all read
          </Button>
        </div>
        {n.isError ? (
          <p className="p-3 text-sm text-fail">Could not load notifications.</p>
        ) : list.length === 0 ? (
          <p className="p-4 text-center text-sm text-fg-muted">{n.isPending ? "Loading…" : "Nothing needs attention."}</p>
        ) : (
          <ul className="max-h-80 divide-y divide-border overflow-y-auto">
            {list.slice(0, 8).map((item) => (
              <li key={item.key} className="flex gap-2 px-3 py-2.5">
                <StatusDot tone={item.severity === "critical" ? "fail" : item.severity === "warning" ? "warn" : "info"} className="mt-1.5" />
                <div className="min-w-0 flex-1">
                  <p className={cn("truncate text-sm", !item.read && "font-medium")}>{item.title}</p>
                  <p className="truncate text-xs text-fg-muted">
                    {item.app} · <Time value={item.at} />
                  </p>
                </div>
                {!item.read && <span className="sr-only">Unread</span>}
              </li>
            ))}
          </ul>
        )}
        <div className="border-t border-border p-2">
          <Button asChild variant="ghost" size="sm" className="w-full justify-center">
            <Link to="/notifications">View all notifications</Link>
          </Button>
        </div>
      </PopoverContent>
    </Popover>
  );
}

const THEME_ICON: Record<ThemeChoice, LucideIcon> = { light: Sun, dark: Moon, system: Monitor };

function ThemeMenu() {
  const { theme, setTheme } = useTheme();
  const prefs = usePreferences();
  const qc = useQueryClient();
  const Icon = THEME_ICON[theme];
  function choose(next: ThemeChoice) {
    setTheme(next);
    if (!prefs.data) return;
    const saved = { ...prefs.data, theme: next };
    qc.setQueryData(keys.preferences, saved);
    // The preference follows the account; a failed save only loses it on other devices.
    void api("/account/preferences", { method: "PUT", body: saved }).catch(() => undefined);
  }
  return (
    <Menu>
      <MenuTrigger asChild>
        <Button variant="ghost" size="icon" aria-label={`Theme: ${theme}`}>
          <Icon />
        </Button>
      </MenuTrigger>
      <MenuContent>
        <MenuLabel>Theme</MenuLabel>
        <MenuRadioGroup value={theme} onValueChange={(v) => choose(v as ThemeChoice)}>
          <MenuRadioItem value="light">Light</MenuRadioItem>
          <MenuRadioItem value="dark">Dark</MenuRadioItem>
          <MenuRadioItem value="system">System</MenuRadioItem>
        </MenuRadioGroup>
      </MenuContent>
    </Menu>
  );
}

export const ROLE_LABEL = { admin: "Administrator", operator: "Operator", viewer: "Read-only" } as const;

function UserMenu() {
  const session = useSession();
  const { logout } = useAuth();
  const navigate = useNavigate();
  const initials = (session.user.display_name || session.user.username).slice(0, 2).toUpperCase();
  return (
    <Menu>
      <MenuTrigger asChild>
        <button
          type="button"
          className="flex items-center gap-2 rounded-md px-1.5 py-1 hover:bg-muted"
        >
          <span aria-hidden className="flex size-7 items-center justify-center rounded-full bg-primary-soft text-xs font-semibold text-primary">
            {initials}
          </span>
          {/* Named by its text (no aria-label), so the spoken name matches what is shown. */}
          <span className="sr-only">Account menu, </span>
          <span className="sr-only lg:hidden">{session.user.display_name || session.user.username}</span>
          <span className="hidden text-left leading-tight lg:block">
            <span className="block text-xs font-medium text-fg">{session.user.display_name || session.user.username}</span>
            <span className="block text-[11px] text-fg-muted">{ROLE_LABEL[session.user.role]}</span>
          </span>
        </button>
      </MenuTrigger>
      <MenuContent>
        <MenuLabel>
          Signed in as <span className="font-medium text-fg">{session.user.username}</span>
        </MenuLabel>
        <MenuSeparator />
        <MenuItem onSelect={() => void navigate("/settings/account")}>
          <UserRound aria-hidden /> My account
        </MenuItem>
        <MenuItem onSelect={() => void logout()}>
          <LogOut aria-hidden /> Sign out
        </MenuItem>
      </MenuContent>
    </Menu>
  );
}

function AppSwitcher() {
  const { apps, app, setApp } = useSelectedApp();
  const { pathname } = useLocation();
  if (apps.length < 2 || !APP_SCOPED.some((p) => pathname.startsWith(p))) return null;
  return (
    <label className="flex items-center gap-2 text-xs text-fg-muted">
      <span className="hidden sm:inline">Application</span>
      <Select aria-label="Application" value={app ?? ""} onChange={(e) => setApp(e.target.value)} className="h-7 w-36 text-xs">
        {apps.map((a) => (
          <option key={a} value={a}>
            {a}
          </option>
        ))}
      </Select>
    </label>
  );
}

function BackendBanner() {
  const system = useSystem();
  const b = system.data?.backend;
  if (!b || (b.reachable && b.compatible)) return null;
  return (
    <Alert tone="fail" title={b.reachable ? "Incompatible Vaultline server" : "Vaultline is not reachable"} className="mx-4 mt-4 sm:mx-6">
      {b.reachable
        ? `This dashboard speaks API v1; the server reports API v${b.api ?? "?"} (Vaultline ${b.vaultline ?? "unknown"}). Pages are read-only until versions match.`
        : (b.error ?? "The dashboard server cannot reach vaultline serve. Backups scheduled on the host keep running.")}
    </Alert>
  );
}

export function AppShell({ children }: { children?: ReactNode }) {
  const [mobileOpen, setMobileOpen] = useState(false);
  return (
    <div className="min-h-screen bg-surface">
      <OperationWatcher />
      <a href="#main" className="sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-50 focus:rounded-md focus:bg-bg focus:px-3 focus:py-2">
        Skip to content
      </a>
      <aside className="fixed inset-y-0 left-0 z-30 hidden w-60 flex-col border-r border-border bg-bg lg:flex">
        <div className="flex h-14 items-center border-b border-border px-3">
          <Brand />
        </div>
        <div className="flex-1 overflow-y-auto p-3">
          <SidebarNav />
        </div>
        <div className="border-t border-border p-3 text-[11px] text-fg-subtle">
          <Activity aria-hidden className="mr-1 inline size-3" /> Schedules run on the server, not here.
        </div>
      </aside>
      <Sheet open={mobileOpen} onOpenChange={setMobileOpen} title="Navigation" side="left">
        <div className="p-3">
          <SidebarNav onNavigate={() => setMobileOpen(false)} />
        </div>
      </Sheet>
      <div className="lg:pl-60">
        <header className="sticky top-0 z-20 flex h-14 items-center gap-2 border-b border-border bg-bg/95 px-3 backdrop-blur sm:px-6">
          <Button variant="ghost" size="icon" className="lg:hidden" aria-label="Open navigation" onClick={() => setMobileOpen(true)}>
            <MenuIcon />
          </Button>
          <div className="min-w-0 flex-1">
            <Breadcrumbs />
          </div>
          <AppSwitcher />
          <HealthIndicator />
          <NotificationsButton />
          <ThemeMenu />
          <UserMenu />
        </header>
        <BackendBanner />
        <main id="main" className="mx-auto w-full max-w-7xl px-4 py-6 sm:px-6 lg:py-8">
          {children ?? <Outlet />}
        </main>
      </div>
    </div>
  );
}
