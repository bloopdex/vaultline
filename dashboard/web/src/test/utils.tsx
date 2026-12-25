import { render } from "@testing-library/react";
import { RouterProvider, createMemoryRouter } from "react-router";
import { vi } from "vitest";
import { Providers, makeQueryClient, routes } from "../App";
import { setCsrfToken } from "../lib/api";
import type { Permission, Role, Session } from "../lib/types";
import apps from "./fixtures/apps.json";
import statusShop from "./fixtures/status-shop.json";
import statusBlog from "./fixtures/status-blog.json";
import historyShop from "./fixtures/history-shop.json";
import snapshotsShop from "./fixtures/snapshots-shop.json";
import retentionShop from "./fixtures/retention-shop.json";
import configShop from "./fixtures/config-shop.json";
import doctorShop from "./fixtures/doctor-shop.json";
import operations from "./fixtures/operations.json";

const VIEW: Permission[] = ["view", "config.read"];
const OPERATOR: Permission[] = [...VIEW, "restore.preview", "backup.run", "verify.run", "operation.cancel", "restore.run"];
const ADMIN: Permission[] = [...OPERATOR, "restore.overwrite", "users.manage", "settings.manage", "audit.read"];
// The server's sets (crates/vaultline-dashboard/src/api.rs, `permissions`): every role may preview a restore.
export const PERMISSIONS: Record<Role, Permission[]> = { viewer: ["view", "restore.preview"], operator: OPERATOR, admin: ADMIN };

export function makeSession(role: Role, user: Partial<Session["user"]> = {}): Session {
  return {
    user: {
      id: role === "admin" ? 1 : role === "operator" ? 2 : 3,
      username: role === "admin" ? "alice" : role === "operator" ? "oscar" : "vera",
      display_name: role === "admin" ? "Alice Admin" : role === "operator" ? "Oscar Operator" : "Vera Viewer",
      role,
      mfa_enabled: false,
      must_change_password: false,
      last_login_at: "2026-12-25T09:00:00Z",
      ...user,
    },
    csrf_token: "csrf-test-token",
    expires_at: "2026-12-25T21:00:00Z",
    idle_timeout_seconds: 1800,
    permissions: PERMISSIONS[role],
    reauth_until: null,
  };
}

export const emptyHistory = (app: string) => ({
  schema: "vaultline.history/1",
  application: app,
  exists: true,
  operations: [],
  problems: [],
  skipped: { malformed: 0, newer_schema: 0, torn_tail: false },
});

export const system = {
  dashboard: { version: "2.0.0" },
  backend: { reachable: true, api: 1, vaultline: "3.0.1", compatible: true, features: { doctor: false } },
  restore_staging: true,
};

export const notifications = {
  unread: 1,
  notifications: [
    {
      key: "op:20261225T020000Z-shop",
      severity: "critical",
      title: "Backup failed for shop",
      detail: "restic could not reach the repository.",
      app: "shop",
      op: "20261225T020000Z-shop",
      at: "2026-12-25T02:00:40Z",
      read: false,
    },
    {
      key: "health:blog:missed-runs",
      severity: "warning",
      title: "blog missed a scheduled run",
      detail: "No backup since the last scheduled time.",
      app: "blog",
      at: "2026-12-24T02:31:00Z",
      read: true,
    },
  ],
};

export type Reply = { status?: number; body?: unknown } | ((req: { method: string; path: string; body: unknown }) => { status?: number; body?: unknown });
export type Routes = Record<string, Reply>;

export const err = (status: number, code: string, message = code) => ({ status, body: { error: { code, message } } });

/** Fixture answers for every read route, as a given role sees them. */
export function baseRoutes(session: Session | null = makeSession("admin")): Routes {
  return {
    "GET /api/meta": { body: { product: "Vaultline Dashboard", version: "2.0.0", setup_required: false } },
    "GET /api/session": session ? { body: session } : err(401, "unauthenticated"),
    "GET /api/system": { body: system },
    "GET /api/apps": { body: apps },
    "GET /api/apps/shop/status": { body: statusShop },
    "GET /api/apps/blog/status": { body: statusBlog },
    "GET /api/apps/shop/history": { body: historyShop },
    "GET /api/apps/blog/history": { body: emptyHistory("blog") },
    "GET /api/apps/shop/snapshots": { body: snapshotsShop },
    "GET /api/apps/blog/snapshots": { body: { schema: "vaultline.snapshots/1", snapshots: [] } },
    "GET /api/apps/shop/retention": { body: retentionShop },
    "GET /api/apps/shop/config": { body: configShop },
    "GET /api/apps/shop/doctor": { body: doctorShop },
    "GET /api/operations": { body: operations },
    "GET /api/notifications": { body: notifications },
    "GET /api/account/preferences": { body: { theme: "system", density: "comfortable", default_app: null } },
    "GET /api/account/sessions": {
      body: {
        sessions: [
          { id: "s1", created_at: "2026-12-25T09:00:00Z", last_seen_at: "2026-12-25T15:00:00Z", expires_at: "2026-12-25T21:00:00Z", ip: "10.0.0.5", user_agent: "Mozilla/5.0 (X11; Linux x86_64) Firefox/140.0", current: true },
          { id: "s2", created_at: "2026-12-24T09:00:00Z", last_seen_at: "2026-12-24T15:00:00Z", expires_at: "2026-12-24T21:00:00Z", ip: "10.0.0.9", user_agent: "Mozilla/5.0 (Windows NT 10.0) Chrome/140.0", current: false },
        ],
      },
    },
    "GET /api/users": {
      body: {
        users: [
          { id: 1, username: "alice", display_name: "Alice Admin", role: "admin", active: true, mfa_enabled: true, created_at: "2026-12-01T00:00:00Z", last_login_at: "2026-12-25T09:00:00Z" },
          { id: 2, username: "oscar", display_name: "Oscar Operator", role: "operator", active: true, mfa_enabled: false, created_at: "2026-12-02T00:00:00Z", last_login_at: null },
        ],
      },
    },
    "GET /api/sessions": { body: { sessions: [] } },
    "GET /api/settings": {
      body: { session_idle_minutes: 30, session_max_hours: 12, operator_can_restore: true, admin_can_overwrite: false, require_mfa_for_admins: false },
    },
    "GET /api/audit": {
      body: {
        events: [{ id: 7, at: "2026-12-25T09:00:00Z", event: "login", outcome: "success", username: "alice", ip: "10.0.0.5", target: null, detail: null }],
        next_before: null,
      },
    },
  };
}

export interface Call {
  method: string;
  path: string;
  body: unknown;
  headers: Headers;
}

/** Replaces fetch with the route map; the query string is ignored when matching. */
export function mockApi(routes: Routes) {
  const calls: Call[] = [];
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init: RequestInit = {}) => {
    const url = new URL(String(input), "http://localhost");
    const method = (init.method ?? "GET").toUpperCase();
    const body = typeof init.body === "string" ? (JSON.parse(init.body) as unknown) : undefined;
    calls.push({ method, path: url.pathname + url.search, body, headers: new Headers(init.headers) });
    const reply = routes[`${method} ${url.pathname}`];
    if (!reply) return new Response(JSON.stringify({ error: { code: "not-found", message: `no mock for ${method} ${url.pathname}` } }), { status: 404 });
    const r = typeof reply === "function" ? reply({ method, path: url.pathname, body }) : reply;
    const status = r.status ?? 200;
    return status === 204 ? new Response(null, { status }) : new Response(JSON.stringify(r.body ?? {}), { status, headers: { "Content-Type": "application/json" } });
  });
  vi.stubGlobal("fetch", fetchMock);
  return { calls, routes };
}

export function renderApp(path: string, routesMap: Routes = baseRoutes()) {
  setCsrfToken(null);
  const api = mockApi(routesMap);
  const client = makeQueryClient();
  const router = createMemoryRouter(routes, { initialEntries: [path] });
  const view = render(
    <Providers client={client}>
      <RouterProvider router={router} />
    </Providers>,
  );
  return { ...view, ...api, router, client };
}
