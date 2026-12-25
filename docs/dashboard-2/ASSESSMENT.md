# Dashboard 2.0 — Phase A assessment

*Recorded 2026-12-25, before any Dashboard 2.0 code. Inputs: the
repository at `796ace2` (Vaultline 3.0.1), ADR-014, `docs/dashboard.md`,
the 3.0 implementation log, the JSON documents of a live local
`vaultline serve` (two applications, real restic repositories), and a
read-only look at the production host.*

## 1. Current architecture

```
browser ──HTTPS + client cert──▶ Traefik ──▶ dashboard image (nginx, static page)
        ──/api/──▶ vaultline serve (root, 172.31.250.1:8737) ──▶ vaultline <command> --json
```

- **Frontend** (`dashboard/site/`): one `index.html`, `app.js` (278
  lines, vanilla JS, no build step), `style.css` (40 lines). nginx serves
  it and proxies `/api/` verbatim to `vaultline serve`.
- **Backend** (`crates/vaultline-cli/src/serve.rs`): a std::net HTTP/1.1
  server inside the CLI binary. Routes:

  | Route | What it runs |
  |---|---|
  | `GET /api/v1/version` (no token) | API major and Vaultline version |
  | `GET /api/v1/apps` | the served configurations |
  | `GET /api/v1/apps/<app>/status` | `status --json` |
  | `GET /api/v1/apps/<app>/history` | `history --json` (`limit`, `kind`) |
  | `GET /api/v1/apps/<app>/snapshots` | `backup list --json` |
  | `GET /api/v1/apps/<app>/retention` | `backup prune --json` (preview only) |
  | `GET /api/v1/apps/<app>/config` | the file, URL credentials redacted, with its validation |
  | `POST /api/v1/apps/<app>/config/validate` | validation of a candidate |
  | `PUT /api/v1/apps/<app>/config` | atomic write, only with `--allow-config-write` |
  | `POST /api/v1/apps/<app>/operations` | backup, verify, restore-preview, restore as a child process |
  | `GET /api/v1/operations`, `GET …/<id>`, `POST …/<id>/cancel` | the children `serve` started (in memory) |

- **Production**: `vaultline serve` runs as root (it needs
  the secrets and must restore as root). Traefik requires a client
  certificate from a private CA for the dashboard's public name only; the
  dashboard container and `serve` share an internal Docker network,
  and a UFW rule lets only that network reach port 8737.

## 2. UI and UX problems

- One long page. There is no navigation, no hierarchy, no application
  detail and no responsive layout.
- Raw values: ISO timestamps, operation ids and exit codes are shown as
  the API returns them. Imported 2.x rows show an empty start time.
- No trend or overview. The most important facts (is my data
  recoverable, when was the last verified backup, what failed) are
  spread over tables.
- A restore is a form with free-text fields. The preview and the real
  restore look the same. There is no conflict summary, and no warning
  when a configuration without a `restore:` procedure restores 0 files
  and reports success.
- Running operations are polled into a table with no progress or link
  to their result. No notifications, no search, no filters.
- No dark/light theme choice, no empty/loading/error states beyond
  plain text, no keyboard affordances beyond native controls.

## 3. Authentication and authorization weaknesses

| # | Weakness | Consequence |
|---|---|---|
| A1 | The browser holds `serve`'s token (pasted by the user, kept in `sessionStorage`). | Any XSS, malicious extension or shared computer exposes a root-equivalent credential. The token never expires and cannot be scoped. |
| A2 | One token, one operator. No accounts, roles or audit of *who* did what. | Every holder can restore as root; history records the run, not the person. |
| A3 | Access from another computer needs a client certificate installed first. | Unusable from an arbitrary computer; certificate revocation means a new CA. |
| A4 | A token holder chooses the restore's staging `target` (any absolute path) and `overwrite: always`. | Files land where the configuration's `restore:` procedure says, so the configuration is the real boundary; but every token holder can overwrite those destinations and stage a snapshot's contents under any path root can write. |
| A5 | Operation records returned by `serve` include the child's argv (configuration paths, targets). | Internal paths reach every token holder. Acceptable for one root operator, not for read-only users. |
| A6 | Containers on the internal network reach `serve` without the client certificate. | Only the token protects that path. |
| A7 | No rate limiting on the token check. | Not exploitable in practice (256-bit token), but there is no lockout or alert. |

The token design is sound for what ADR-014 decided (one local operator,
loopback by default). It is not a basis for public, multi-user access.

## 4. API security boundaries

- `serve` is the privileged boundary: it runs Vaultline as root, with
  the secrets in its environment. It validates operation parameters and
  never runs a shell or an arbitrary program.
- It has no notion of users. A front service must decide *who may ask
  for what*; `serve` decides *what is a valid request*.
- **Root-only operations:** every operation on the production host runs as root,
  because the sources (the application's `.env`, owned by uid 10001 with
  mode 0400), the secrets and the restore owners need it. Reads (status,
  history, snapshots, retention preview) also run as root children.

## 5. Missing features (classified)

Classes: **1** supported by the current API · **2** needs a
backward-compatible API extension · **3** needs a core Vaultline change ·
**4** not safe or feasible now.

| Feature | Class | Notes |
|---|---|---|
| Overview: health, last successful / verified backup, next schedule, retention, snapshot count | 1 | `status` carries all of it, including the next cron occurrence. |
| Success/failure trend, duration analytics, verification trend | 1 | Computed from `history`. |
| Recent alerts, failed operations needing attention | 1 | From `status.health.reasons` and `history`. |
| Running operations with elapsed time | 1 | `GET /operations`. Per-file progress is not streamed (class 3). |
| Multiple applications | 1 | `serve` takes several `--config`. Multiple *hosts* is class 4 for now. |
| Snapshot explorer: list, filter, search, metadata, verification level, compare sources | 1 | `backup list`. |
| Snapshot sizes, repository size and growth | 3 | Not recorded by Vaultline. Shown as "not reported", never as 0. |
| Restore center with preview, conflicts, confirmation, result | 1 | `restore-preview` and `restore` operations. |
| Diagnostics: restic version, doctor checks | 2 | New `GET /apps/<app>/doctor` running `doctor --json`. |
| Dashboard version, backend version and compatibility | 1 | `GET /version`. |
| Retention preview and its reasons per snapshot | 1 | `GET /retention`. Applying it (prune) stays CLI-only (class 4 through the dashboard: destructive). |
| Schedules and next execution | 1 | `status.schedules`. Host timers (systemd) are outside Vaultline and are not shown. |
| Operation timeline with search and filters | 1 | `history`, imported records included. |
| Accounts, roles, sessions, audit, MFA, preferences, notification read state | dashboard-only | Kept in the dashboard's own store. |
| Exportable reports (CSV/JSON of history and snapshots) | 1 | Generated in the browser from the same data. |
| Configuration editing | 4 for 2.0 | `PUT config` exists but is off in production and rewrites the whole file; the dashboard shows the configuration read-only. |
| External notification delivery (mail, chat) | 4 for 2.0 | No provider is implemented; the dashboard says so. |
| Snapshot deletion, unlock, state rebuild | 4 | Destructive or recovery-only: CLI. |

## 6. Recommended architecture

```
browser ──HTTPS──▶ Traefik ──▶ vaultline-dashboard (non-root container)
                                 ├─ the web app (static files)
                                 ├─ /api/…: accounts, sessions, roles, CSRF, audit (SQLite, own volume)
                                 └─ the serve token, server-side only ──▶ vaultline serve (internal network) ──▶ vaultline <command>
```

- A **dashboard server** (backend-for-frontend) replaces nginx. It
  authenticates people, checks each request against the caller's role,
  and calls `serve` itself with the token. The browser receives a
  session cookie (`HttpOnly`, `Secure`, `SameSite=Strict`) and never the
  token.
- It exposes **its own API**, an explicit allowlist mapped onto `serve`
  routes. There is no generic proxy: an endpoint that is not mapped does
  not exist.
- **Restore policy** lives in the dashboard server. The staging target
  is chosen by the server from its configuration, never typed by a
  user; destinations are the configuration's `restore:` procedure,
  which the dashboard cannot change. Overwriting needs an
  administrator, and every real restore needs a fresh password
  confirmation.
- **Storage**: one SQLite file in the dashboard's own data directory
  (`/var/lib/vaultline-dashboard`). It never touches Vaultline's state
  directory or repositories.
- **Packaging**: a new workspace crate `vaultline-dashboard` with its own
  binary and version (2.0.0). `vaultline-cli` does not depend on it. The
  image bundles that binary and the built web app; nginx and the static
  page go away.

## 7. Framework recommendation

| Layer | Choice | Why |
|---|---|---|
| UI | **React 19 + TypeScript** | Largest ecosystem of accessible primitives and test tooling; long support; types for the API contract. Vue and Svelte would also work; React has the most mature accessible component primitives (Radix) and testing story. |
| Build | **Vite** | Fast, static output, no server runtime needed. |
| Styling | **Tailwind CSS 4** with design tokens as CSS variables | Consistent spacing/typography scale, dark and light themes from one token set, no runtime CSS-in-JS (works under a strict CSP). |
| Components | **Radix UI primitives**, wrapped in local components (the shadcn/ui pattern) | Keyboard navigation, focus management and ARIA done right; the code is ours, not a theme. |
| Data | **TanStack Query** | Caching, polling of running operations, retries, stale states. |
| Routing | **React Router** | Nested layouts, breadcrumbs. |
| Charts | **Recharts** | SVG, accessible enough with labels, themeable. |
| Tests | **Vitest + Testing Library + axe-core**, **Playwright** end to end | Component, page, accessibility and real-browser tests. |
| Server | **Rust**, in the workspace | The project's language (ADR-001). Reuses `vaultline-core::http`, the fuzzed request parser already behind `serve`. Argon2id from RustCrypto, SQLite through `rusqlite` (bundled). |

## 8. Migration strategy

1. Build and test everything locally against real `vaultline serve`
   processes and real restic repositories.
2. Release Vaultline 3.1.0 (the `serve` doctor endpoint) and Dashboard
   2.0.0 (image and binary), each with their own tag and artifacts.
3. On the production host: upgrade the binary to 3.1.0 and restart `serve`.
   Backups and timers are not touched.
4. Deploy Dashboard 2.0 **behind the existing client-certificate route**
   first. Create the first administrator with the bootstrap command.
   Run the acceptance and security tests through the certificate.
5. Only when they pass, remove the client-certificate requirement from
   that one router. Re-run the tests from a computer without a
   certificate.
6. Rollback at any step: the previous compose file and image digest are
   kept, and the Traefik option is one label.

## 9. Risks to production

| Risk | Mitigation |
|---|---|
| A defect in the new login exposes a root-capable interface to the internet. | The client certificate stays until the security tests pass; restore destinations fixed by the configuration (on the production host, the recovery area only); MFA available; rate limits and lockout; audit trail. |
| The dashboard disturbs backups. | It schedules nothing; `serve` uses Vaultline's state lock; the timers and scripts are not changed. |
| Traefik change interrupts the hosted application. | Only labels of the dashboard's own router change; no container recreation of Traefik is needed. |
| Losing dashboard accounts. | SQLite file on its own volume, with documented online backup and an integrity check at start. |
| Upgrading `serve` breaks the restore test. | 3.1.0 changes only `serve`; the restore test is re-run after the upgrade. |
