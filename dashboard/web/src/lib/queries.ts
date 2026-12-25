import { useMutation, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, enc } from "./api";
import type {
  AuditEvent,
  ConfigDoc,
  Doctor,
  History,
  Meta,
  Notification,
  Operation,
  OperationRequest,
  Preferences,
  Retention,
  SessionInfo,
  Settings,
  SnapshotList,
  Status,
  SystemInfo,
  User,
} from "./types";

// Reads run Vaultline commands on the server: cache them for a while.
const READ = { staleTime: 30_000 } as const;

export const keys = {
  meta: ["meta"] as const,
  system: ["system"] as const,
  apps: ["apps"] as const,
  status: (app: string) => ["status", app] as const,
  history: (app: string, limit: number) => ["history", app, limit] as const,
  snapshots: (app: string) => ["snapshots", app] as const,
  retention: (app: string) => ["retention", app] as const,
  config: (app: string) => ["config", app] as const,
  doctor: (app: string) => ["doctor", app] as const,
  operations: ["operations"] as const,
  notifications: ["notifications"] as const,
  users: ["users"] as const,
  sessions: ["sessions"] as const,
  mySessions: ["my-sessions"] as const,
  preferences: ["preferences"] as const,
  settings: ["settings"] as const,
  audit: (filter: string) => ["audit", filter] as const,
};

export const useMeta = () => useQuery({ queryKey: keys.meta, queryFn: () => api<Meta>("/meta", { quiet: true }) });

export const useSystem = () =>
  useQuery({ queryKey: keys.system, queryFn: () => api<SystemInfo>("/system"), staleTime: 60_000 });

export const useApps = () =>
  useQuery({
    queryKey: keys.apps,
    queryFn: async () => (await api<{ apps: { name: string }[] }>("/apps")).apps.map((a) => a.name),
    staleTime: 300_000,
  });

export const useStatus = (app: string | undefined) =>
  useQuery({
    queryKey: keys.status(app ?? ""),
    queryFn: () => api<Status>(`/apps/${enc(app!)}/status`),
    enabled: !!app,
    ...READ,
  });

export function useStatuses(apps: string[]) {
  return useQueries({
    queries: apps.map((app) => ({
      queryKey: keys.status(app),
      queryFn: () => api<Status>(`/apps/${enc(app)}/status`),
      ...READ,
    })),
  });
}

export const useHistory = (app: string | undefined, limit = 200) =>
  useQuery({
    queryKey: keys.history(app ?? "", limit),
    queryFn: () => api<History>(`/apps/${enc(app!)}/history?limit=${limit}`),
    enabled: !!app,
    ...READ,
  });

export function useHistories(apps: string[], limit = 200) {
  return useQueries({
    queries: apps.map((app) => ({
      queryKey: keys.history(app, limit),
      queryFn: () => api<History>(`/apps/${enc(app)}/history?limit=${limit}`),
      ...READ,
    })),
  });
}

export const useSnapshots = (app: string | undefined) =>
  useQuery({
    queryKey: keys.snapshots(app ?? ""),
    queryFn: () => api<SnapshotList>(`/apps/${enc(app!)}/snapshots`),
    enabled: !!app,
    ...READ,
  });

export const useRetention = (app: string | undefined) =>
  useQuery({
    queryKey: keys.retention(app ?? ""),
    queryFn: () => api<Retention>(`/apps/${enc(app!)}/retention`),
    enabled: !!app,
    ...READ,
  });

export const useConfig = (app: string | undefined, enabled = true) =>
  useQuery({
    queryKey: keys.config(app ?? ""),
    queryFn: () => api<ConfigDoc>(`/apps/${enc(app!)}/config`),
    enabled: !!app && enabled,
    ...READ,
  });

export const useDoctor = (app: string | undefined) =>
  useQuery({
    queryKey: keys.doctor(app ?? ""),
    queryFn: () => api<Doctor>(`/apps/${enc(app!)}/doctor`),
    enabled: !!app,
    retry: false,
    ...READ,
  });

export const useOperations = () =>
  useQuery({
    queryKey: keys.operations,
    queryFn: async () => (await api<{ operations: Operation[] }>("/operations")).operations,
    refetchInterval: (q) => ((q.state.data ?? []).some((o) => o.state === "running") ? 2000 : 15000),
  });

export const useOperation = (id: string | null) =>
  useQuery({
    queryKey: ["operation", id],
    queryFn: () => api<Operation>(`/operations/${enc(id!)}`),
    enabled: !!id,
    refetchInterval: (q) => (q.state.data?.state === "running" || !q.state.data ? 1500 : false),
  });

/** Starting an operation refreshes the lists that it changes once it is known. */
export function useStartOperation(app: string | undefined) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (request: OperationRequest) =>
      api<Operation>(`/apps/${enc(app!)}/operations`, { method: "POST", body: request }),
    onSuccess: () => qc.invalidateQueries({ queryKey: keys.operations }),
  });
}

export function useCancelOperation() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => api<Operation>(`/operations/${enc(id)}/cancel`, { method: "POST" }),
    onSuccess: () => qc.invalidateQueries({ queryKey: keys.operations }),
  });
}

/** After an operation finishes, the app's reads are stale. */
export function invalidateApp(qc: ReturnType<typeof useQueryClient>, app: string) {
  for (const k of [["status", app], ["history", app], ["snapshots", app], ["retention", app]]) {
    void qc.invalidateQueries({ queryKey: k });
  }
  void qc.invalidateQueries({ queryKey: keys.notifications });
}

export const useNotifications = () =>
  useQuery({
    queryKey: keys.notifications,
    queryFn: () => api<{ notifications: Notification[]; unread: number }>("/notifications"),
    refetchInterval: 60_000,
    staleTime: 20_000,
  });

export function useMarkRead() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: { keys: string[] } | { all: true }) =>
      api<void>("/notifications/read", { method: "POST", body }),
    onSuccess: () => qc.invalidateQueries({ queryKey: keys.notifications }),
  });
}

export const useUsers = (enabled = true) =>
  useQuery({ queryKey: keys.users, queryFn: async () => (await api<{ users: User[] }>("/users")).users, enabled });

export const useAllSessions = (enabled = true) =>
  useQuery({
    queryKey: keys.sessions,
    queryFn: async () => (await api<{ sessions: SessionInfo[] }>("/sessions")).sessions,
    enabled,
  });

export const useMySessions = () =>
  useQuery({
    queryKey: keys.mySessions,
    queryFn: async () => (await api<{ sessions: SessionInfo[] }>("/account/sessions")).sessions,
  });

export const usePreferences = (enabled = true) =>
  useQuery({ queryKey: keys.preferences, queryFn: () => api<Preferences>("/account/preferences"), enabled });

export const useSettings = (enabled = true) =>
  useQuery({ queryKey: keys.settings, queryFn: () => api<Settings>("/settings"), enabled });

export const useAudit = (filter: { event?: string; username?: string; before?: number | null }, enabled = true) => {
  const params = new URLSearchParams({ limit: "100" });
  if (filter.event) params.set("event", filter.event);
  if (filter.username) params.set("username", filter.username);
  if (filter.before) params.set("before", String(filter.before));
  const qs = params.toString();
  return useQuery({
    queryKey: keys.audit(qs),
    queryFn: () => api<{ events: AuditEvent[]; next_before: number | null }>(`/audit?${qs}`),
    enabled,
  });
};
