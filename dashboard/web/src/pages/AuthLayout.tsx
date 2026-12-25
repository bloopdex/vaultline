import type { ReactNode } from "react";
import { DatabaseBackup } from "lucide-react";

/** The centered frame of the sign-in screens. */
export function AuthLayout({ title, subtitle, children }: { title: string; subtitle?: ReactNode; children: ReactNode }) {
  return (
    <main className="flex min-h-screen items-center justify-center bg-surface px-4 py-10">
      <div className="w-full max-w-sm">
        <div className="mb-6 flex items-center gap-2 text-fg">
          <span aria-hidden className="flex size-8 items-center justify-center rounded-lg bg-primary text-primary-fg">
            <DatabaseBackup className="size-4" />
          </span>
          <span className="text-base font-semibold tracking-tight">Vaultline</span>
        </div>
        <div className="rounded-xl border border-border bg-bg p-6 shadow-sm">
          <h1 className="text-lg font-semibold tracking-tight text-fg">{title}</h1>
          {subtitle && <p className="mt-1 text-sm text-fg-muted">{subtitle}</p>}
          <div className="mt-5">{children}</div>
        </div>
        <p className="mt-4 text-center text-xs text-fg-subtle">Backups keep running on the server whether or not you are signed in.</p>
      </div>
    </main>
  );
}
