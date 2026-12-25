import { createContext, useCallback, useContext, useEffect, useMemo, type ReactNode } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ApiError, api, setAuthErrorListener, setCsrfToken } from "./api";
import type { Permission, Session } from "./types";

type LoginResult = { kind: "ok" } | { kind: "mfa" };

interface AuthValue {
  session: Session | null;
  loading: boolean;
  login(username: string, password: string): Promise<LoginResult>;
  verifyMfa(code: string): Promise<void>;
  logout(): Promise<void>;
  refresh(): Promise<void>;
  can(permission: Permission): boolean;
}

const AuthContext = createContext<AuthValue | null>(null);
const SESSION_KEY = ["session"] as const;

async function fetchSession(): Promise<Session | null> {
  try {
    return await api<Session>("/session", { quiet: true });
  } catch (e) {
    if (e instanceof ApiError && e.status === 401) return null;
    throw e;
  }
}

export function AuthProvider({ children }: { children: ReactNode }) {
  const qc = useQueryClient();
  const query = useQuery({ queryKey: SESSION_KEY, queryFn: fetchSession, staleTime: 60_000, retry: false });
  const session = query.data ?? null;

  useEffect(() => {
    setCsrfToken(session?.csrf_token ?? null);
  }, [session]);

  const adopt = useCallback(
    (next: Session | null) => {
      setCsrfToken(next?.csrf_token ?? null);
      qc.setQueryData(SESSION_KEY, next);
    },
    [qc],
  );

  useEffect(() => {
    setAuthErrorListener((error) => {
      if (error.status === 401) {
        // Drop every cached document: they belong to the session that ended.
        // Keep the session query itself: its observer must see the null below.
        qc.removeQueries({ predicate: (q) => q.queryKey[0] !== "meta" && q.queryKey[0] !== SESSION_KEY[0] });
        adopt(null);
      } else if (error.code === "password-change-required") {
        const current = qc.getQueryData<Session | null>(SESSION_KEY);
        if (current) adopt({ ...current, user: { ...current.user, must_change_password: true } });
      }
    });
    return () => setAuthErrorListener(null);
  }, [qc, adopt]);

  const value = useMemo<AuthValue>(
    () => ({
      session,
      loading: query.isPending,
      async login(username, password) {
        const r = await api<{ session?: Session; mfa_required?: boolean }>("/auth/login", {
          method: "POST",
          body: { username, password },
          quiet: true,
        });
        if (r.mfa_required) return { kind: "mfa" };
        if (r.session) adopt(r.session);
        return { kind: "ok" };
      },
      async verifyMfa(code) {
        const r = await api<{ session: Session }>("/auth/mfa", { method: "POST", body: { code }, quiet: true });
        adopt(r.session);
      },
      async logout() {
        try {
          await api<void>("/auth/logout", { method: "POST", quiet: true });
        } finally {
          qc.clear();
          adopt(null);
        }
      },
      async refresh() {
        adopt(await fetchSession());
      },
      can(permission) {
        return !!session?.permissions.includes(permission);
      },
    }),
    [session, query.isPending, adopt, qc],
  );

  return <AuthContext.Provider value={value}>{children}</AuthContext.Provider>;
}

export function useAuth(): AuthValue {
  const v = useContext(AuthContext);
  if (!v) throw new Error("useAuth outside AuthProvider");
  return v;
}

/** The signed-in session; only for components under RequireAuth. */
export function useSession(): Session {
  const { session } = useAuth();
  if (!session) throw new Error("useSession without a session");
  return session;
}

export function useCan(permission: Permission): boolean {
  return useAuth().can(permission);
}
