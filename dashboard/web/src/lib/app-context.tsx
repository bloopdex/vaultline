import { createContext, useContext, useState, type ReactNode } from "react";
import { useApps, usePreferences } from "./queries";

interface SelectedApp {
  apps: string[];
  app: string | undefined;
  setApp(app: string): void;
  loading: boolean;
  error: unknown;
}

const Ctx = createContext<SelectedApp | null>(null);
const EMPTY: string[] = [];

/** The application the operate pages work on: the user's choice, else the preference, else the first one. */
export function SelectedAppProvider({ children }: { children: ReactNode }) {
  const apps = useApps();
  const prefs = usePreferences();
  const [chosen, setApp] = useState<string | undefined>(undefined);
  const list = apps.data ?? EMPTY;
  const preferred = prefs.data?.default_app;
  const app =
    chosen && list.includes(chosen) ? chosen : preferred && list.includes(preferred) ? preferred : list[0];

  return (
    <Ctx.Provider value={{ apps: list, app, setApp, loading: apps.isPending, error: apps.error }}>
      {children}
    </Ctx.Provider>
  );
}

export function useSelectedApp(): SelectedApp {
  const v = useContext(Ctx);
  if (!v) throw new Error("useSelectedApp outside SelectedAppProvider");
  return v;
}
