// Types of the dashboard server API (docs/dashboard-2/API.md) and of the
// Vaultline documents it passes through (docs/json.md, docs/health.md).
// Fields the backend may omit or null are typed optional/nullable.

export type Role = "admin" | "operator" | "viewer";

export type Permission =
  | "view"
  | "config.read"
  | "restore.preview"
  | "backup.run"
  | "verify.run"
  | "operation.cancel"
  | "restore.run"
  | "restore.overwrite"
  | "users.manage"
  | "settings.manage"
  | "audit.read";

export interface SessionUser {
  id: number;
  username: string;
  display_name: string;
  role: Role;
  mfa_enabled: boolean;
  must_change_password: boolean;
  last_login_at?: string | null;
}

export interface Session {
  user: SessionUser;
  csrf_token: string;
  expires_at: string;
  idle_timeout_seconds: number;
  permissions: Permission[];
  reauth_until: string | null;
  /** An administrator without TOTP while the server requires it: only enrollment works. */
  mfa_enrollment_required?: boolean;
}

export interface Meta {
  product: string;
  version: string;
  setup_required: boolean;
}

export interface SessionInfo {
  id: string;
  created_at: string;
  last_seen_at: string;
  expires_at: string;
  ip?: string | null;
  user_agent?: string | null;
  current: boolean;
  username?: string;
}

export interface Preferences {
  theme: "system" | "light" | "dark";
  density: "comfortable" | "compact";
  default_app: string | null;
}

export interface User {
  id: number;
  username: string;
  display_name: string;
  role: Role;
  active: boolean;
  mfa_enabled: boolean;
  must_change_password?: boolean;
  created_at: string;
  last_login_at: string | null;
  failed_logins?: number;
  locked_until?: string | null;
}

export interface AuditEvent {
  id: number;
  at: string;
  event: string;
  outcome: string;
  username: string | null;
  ip: string | null;
  target: string | null;
  detail: unknown;
}

export interface Settings {
  session_idle_minutes: number;
  session_max_hours: number;
  operator_can_restore: boolean;
  admin_can_overwrite: boolean;
  require_mfa_for_admins: boolean;
}

export interface SystemInfo {
  dashboard: { version: string };
  backend: {
    reachable: boolean;
    api?: number | null;
    vaultline?: string | null;
    compatible: boolean;
    features?: { doctor?: boolean };
    error?: string | null;
  };
  restore_staging: boolean;
}

export type HealthState = "ok" | "warn" | "fail" | "unknown";

export interface HealthReason {
  code: string;
  message: string;
  state: HealthState;
}

export interface Mark {
  at: string;
  op?: string;
  outcome?: string;
  level?: number;
  level_meaning?: string;
  snapshot_ids?: string[];
}

export interface PolicyHealth {
  policy: string;
  state: HealthState;
  reasons: HealthReason[];
  recoverable: "yes" | "no" | "unknown" | string;
  recoverable_reason?: string;
  last_backup: Mark | null;
  last_successful_backup: Mark | null;
  last_check: Mark | null;
  last_verified: Mark | null;
  missed_runs: number;
}

export interface Schedule {
  cron: string;
  next: string;
  last_run_at?: string | null;
}

export interface Status {
  schema: string;
  application: string;
  exit_code: number;
  outcome: string;
  storage?: string;
  health: { state: HealthState; offline: boolean; reasons: HealthReason[]; policies: PolicyHealth[] };
  operations?: { last_prune_at: string | null; prune_runs: number };
  retention?: {
    policy: Record<string, number>;
    projected_forgettable: number;
    projected_kept: number;
  };
  schedules?: { backup?: Schedule; verification?: Schedule };
  snapshots?: {
    last_backup_at: string | null;
    latest_id: string | null;
    latest_verification_level: number | null;
    policy_verification_level: number | null;
    pruned: number;
    recorded: number;
  };
}

export type OpStatus = "success" | "failed" | "partial" | "interrupted" | string;

export interface HistoryOp {
  op: string;
  kind: string;
  status: OpStatus;
  policy?: string | null;
  started_at?: string | null;
  ended_at?: string | null;
  duration_ms?: number | null;
  exit_code?: number | null;
  category?: string | null;
  message?: string | null;
  reasons?: string[];
  snapshot_ids?: string[];
  level_reached?: number | null;
  attempt?: number | null;
  imported?: boolean;
}

export interface History {
  schema: string;
  application: string;
  exists: boolean;
  operations: HistoryOp[];
  problems: unknown[];
  skipped: { malformed: number; newer_schema: number; torn_tail: boolean };
}

export interface Snapshot {
  id: string;
  application: string;
  policy: string;
  timestamp: string;
  engine_snapshot?: { engine: string; snapshot_id: string };
  integrity?: { engine_verified?: boolean; highest_verified_level?: string | null; verified_at?: string | null };
  source_manifest?: { entries: { kind: string; name: string }[] };
  restore_metadata?: { reconstructs?: string[] };
  configuration_metadata?: { note?: string };
  database_metadata?: unknown[];
}

export interface SnapshotList {
  schema: string;
  snapshots: Snapshot[];
}

export interface RetentionPlanEntry {
  action: "keep" | "forget" | string;
  policy: string;
  reasons: string[];
  snapshot_id: string;
  timestamp: string;
}

export interface Retention {
  schema: string;
  applied: boolean;
  kept: number;
  to_forget: number;
  missing: unknown[];
  plan: RetentionPlanEntry[];
  policies: { policy: string; rules: string }[];
}

export interface ConfigDoc {
  app: string;
  path?: string;
  text: string;
  writable: boolean;
  validation: {
    valid: boolean;
    version?: number;
    errors: { path: string; message: string }[];
    warnings: string[];
  };
}

export interface Doctor {
  schema: string;
  healthy: boolean;
  checks: { name: string; status: string; detail: string }[];
}

export interface RestoreChange {
  action: "create" | "overwrite" | "skip" | "conflict" | string;
  kind: string;
  path: string;
  size?: number;
  reason?: string;
}

export interface RestoreResult {
  schema?: string;
  application?: string;
  snapshot?: string;
  outcome?: string;
  overwrite?: string;
  files?: { bytes: number; conflict: number; create: number; overwrite: number; skip: number };
  changes?: RestoreChange[];
  steps?: { index: number; kind: string; detail: string }[];
  message?: string;
  category?: string;
}

export interface Operation {
  id: string;
  app: string;
  kind: "backup" | "verify" | "restore-preview" | "restore" | string;
  state: "running" | "finished" | string;
  started_at: string;
  elapsed_seconds: number;
  exit_code: number | null;
  outcome: string | null;
  error: string | null;
  cancel_requested: boolean;
  result: (RestoreResult & Record<string, unknown>) | null;
  started_by?: string | null;
  args?: string[];
}

export interface OperationRequest {
  kind: "backup" | "verify" | "restore-preview" | "restore";
  snapshot?: string;
  policy?: string;
  source?: string;
  include?: string[];
  overwrite?: "never" | "if-newer" | "always";
  verify?: boolean;
  confirm?: string;
}

export interface Notification {
  key: string;
  severity: "critical" | "warning" | "info";
  title: string;
  detail: string;
  app: string;
  op?: string | null;
  at: string;
  read: boolean;
}
