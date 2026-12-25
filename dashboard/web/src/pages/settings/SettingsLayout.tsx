import { NavLink, Outlet } from "react-router";
import type { ReactNode } from "react";
import { useAuth } from "../../lib/auth";
import type { Permission } from "../../lib/types";
import { PageHeader } from "../../components/ui/page";
import { EmptyState } from "../../components/ui/feedback";
import { Lock } from "lucide-react";
import { cn } from "../../lib/cn";

const SECTIONS: { group: string; items: { to: string; label: string; perm?: Permission }[] }[] = [
  {
    group: "Dashboard",
    items: [
      { to: "account", label: "My account" },
      { to: "users", label: "Users", perm: "users.manage" },
      { to: "sessions", label: "Sessions", perm: "users.manage" },
      { to: "security", label: "Security", perm: "settings.manage" },
      { to: "audit", label: "Audit log", perm: "audit.read" },
    ],
  },
  { group: "Vaultline", items: [{ to: "configuration", label: "Configuration", perm: "config.read" }] },
  { group: "Server", items: [{ to: "server", label: "Server information" }] },
];

export function SettingsLayout() {
  const { can } = useAuth();
  return (
    <>
      <PageHeader title="Settings" />
      <div className="flex flex-col gap-6 md:flex-row">
        <nav aria-label="Settings" className="md:w-48 md:shrink-0">
          {SECTIONS.map((s) => {
            const items = s.items.filter((i) => !i.perm || can(i.perm));
            if (!items.length) return null;
            return (
              <div key={s.group} className="mb-4">
                <p className="mb-1 px-2 text-[11px] font-semibold tracking-wide text-fg-subtle uppercase">{s.group}</p>
                <ul className="flex flex-wrap gap-1 md:flex-col">
                  {items.map((i) => (
                    <li key={i.to}>
                      <NavLink
                        to={i.to}
                        className={({ isActive }) =>
                          cn(
                            "block rounded-md px-2 py-1.5 text-sm",
                            isActive ? "bg-muted font-medium text-fg" : "text-fg-muted hover:bg-muted hover:text-fg",
                          )
                        }
                      >
                        {i.label}
                      </NavLink>
                    </li>
                  ))}
                </ul>
              </div>
            );
          })}
        </nav>
        <div className="min-w-0 flex-1 space-y-6">
          <Outlet />
        </div>
      </div>
    </>
  );
}

/** Renders children only with the permission; the server enforces it anyway. */
export function Guard({ perm, children }: { perm: Permission; children: ReactNode }) {
  const { can } = useAuth();
  if (can(perm)) return <>{children}</>;
  return (
    <EmptyState icon={Lock} title="You do not have access to this section">
      Ask an administrator if you need it.
    </EmptyState>
  );
}
