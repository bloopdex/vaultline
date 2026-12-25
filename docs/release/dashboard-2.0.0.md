# Vaultline Dashboard 2.0.0

The first release of Vaultline Dashboard as its own product: a
redesigned web app and a new server, `vaultline-dashboard`, with user
accounts. It replaces the token page of the 3.0.x images (Dashboard 1).
Design: [ADR-015](../adr/015-dashboard-2-accounts-and-server.md);
operation: [dashboard.md](../dashboard.md); security model:
[dashboard-2/SECURITY.md](../dashboard-2/SECURITY.md).

- **Tag** `dashboard-v2.0.0`. **Image** `ghcr.io/bloopdex/vaultline-dashboard:2.0.0`
  (also `2.0`, `latest`), with build provenance. **Tarball**
  `vaultline-dashboard-2.0.0-x86_64-unknown-linux-musl.tar.gz` and
  `SHA256SUMS`.
- **Needs** `vaultline serve` 3.x (API 1); Diagnostics needs 3.1.0.
- Vaultline itself never needs the dashboard.

## What is new

### Accounts and security
- Username and password accounts, created by an administrator; the first
  one with `vaultline-dashboard admin create` on the host. No default
  account, no self-registration. Passwords hashed with Argon2id.
- Roles enforced by the server: Viewer, Operator, Administrator
  (table in [dashboard.md](../dashboard.md#roles)).
- Server-side sessions in a `__Host-` cookie (`Secure`, `HttpOnly`,
  `SameSite=Strict`), idle and absolute expiry, a new session at each
  sign-in, revocation (own, by an administrator, from the host), CSRF
  tokens, same-origin checks.
- Sign-in throttling per address and per account, one generic failure
  message.
- Optional TOTP two-factor authentication with one-time recovery codes;
  an option to require it for administrators.
- Audit log of sign-ins, account and role changes, setting changes and
  every operation started or cancelled.
- serve's token stays in the server: the browser never receives it.
- HTTPS only through a trusted reverse proxy; plain HTTP is refused
  (loopback excepted).
- A strict Content-Security-Policy with a per-page style nonce; no
  inline script.

### Pages
Overview, Applications, Backups, Snapshots, Restore, Verification,
Retention & schedules, History, Notifications, Diagnostics, and
Settings (Account, Users, Sessions, Security, Audit, Configuration,
Server). Light and dark themes, a compact density, phone layouts, and
keyboard and screen-reader support (axe-checked).

- **Restore** is a stepper: application, snapshot, scope, a preview
  that writes nothing, then a confirmation with the application's name
  typed and the password re-entered. Overwriting needs an administrator
  and the `admin_can_overwrite` setting. Restores stage under
  `--restore-staging`; destinations come only from the Vaultline
  configuration.
- **Snapshot sizes** are shown as "not reported": Vaultline does not
  record them.
- **Notifications** are derived from health and failed operations and
  shown in the page only. Nothing is sent by email or webhook.
- **Configuration** is read-only. The dashboard never edits a Vaultline
  configuration, schedule or repository.

### Packaging
- One static binary that serves the web app itself (nginx removed),
  Alpine pinned by digest, uid 10001, read-only root, `tini`.
- Its own SQLite database in its own volume, with schema versions,
  integrity checks, a pre-migration copy and an online backup command.

## Feature classification and roadmap

Each requested feature was classified (assessment §5): **1** works with
serve's API as it is, **2** needs a compatible API extension, **3**
needs a core Vaultline change, **4** not safe or not feasible now.

| Done in 2.0.0 | Class |
|---|---|
| Overview, trends, alerts, running operations, multiple applications | 1 |
| Snapshot explorer, restore center, retention preview, schedules, history with CSV and JSON export | 1 |
| Diagnostics (`doctor`) | 2 (serve 3.1.0) |
| Accounts, roles, sessions, MFA, audit, preferences | dashboard |

| Not done | Class | Next step |
|---|---|---|
| Snapshot and repository sizes, growth | 3 | Record sizes at backup time in Vaultline, then show them |
| Streaming progress of a running operation | 3 | A progress channel in serve's operations |
| External notifications (email, webhook) | 4 for 2.0 | A provider with its own secrets, opt-in, tested delivery |
| Configuration editing | 4 for 2.0 | Field-level edits through serve's limited config writes, with review |
| Prune, unlock, state rebuild from the browser | 4 | Stay CLI-only: destructive or recovery-only |
| Several Vaultline hosts in one dashboard | 4 for now | One dashboard per host |
| WebAuthn, single sign-on (OIDC) | later | After 2.0 has run in production |

## Tests

- Server: 28 unit tests and 12 integration tests against a real
  `vaultline serve` and restic (sign-in, lockout, CSRF, Host, proxy
  trust, HTTPS, every route per role, temporary passwords, expiry,
  revocation, fixation, TOTP, the MFA-enrollment gate, operation gates,
  audit, no secret in any response, log or database).
- Web app: 163 component and page tests (Vitest, Testing Library, axe in
  both themes, contrast tokens).
- Browser: 9 Playwright tests against the real stack (sign-in, cookie
  flags, no token or password reachable from the page, every page
  without a CSP violation, an operator's backup, a confirmed and
  re-authenticated restore whose file is checked on disk, a viewer
  refused by the server, TOTP enrollment and sign-in, a phone layout
  with no sideways scrolling, axe in light and dark).
- Image: built, scanned with Trivy, and smoke-tested under Docker and
  Podman in CI.

## Known issues

- The Security setting "Administrators may overwrite existing files"
  says overwrites concern "the staging target". They concern the
  destinations of the application's `restore:` procedure; the staging
  directory only holds restic's copy. Corrected on master; ships with
  the next dashboard release.

## Upgrading from Dashboard 1

See [dashboard.md, Moving from Dashboard 1](../dashboard.md#moving-from-dashboard-1-the-token-page).
Keep the old deployment and its access control until the new one has
passed its checks behind that same access control.

## Publication record

- **Tag** `dashboard-v2.0.0` (annotated, tag object `693260e`) on merge
  `1c41c79`. Published 2026-12-25 16:46Z, not marked latest; the latest
  release stays Vaultline's.
- **Release** run 51816522383, green on its first attempt (the first GHCR
  push of the 2.0 tags was accepted). **Tag CI** run 51816522234, all green
  (same results as `v3.1.0`'s).
- **Image** `ghcr.io/bloopdex/vaultline-dashboard@sha256:9d2ef8b97c1c0eafb39ef243a4404002273f71a77e49febf50c01dbd14035a3a`.
  - Tags `2.0.0`, `2.0` and `latest` all resolve to that digest; `3.0.1`
    (Dashboard 1) is unchanged.
  - `gh attestation verify` OK: signer
    `dashboard-release.yml@refs/tags/dashboard-v2.0.0`, source `1c41c79`.
- **Tarball** `vaultline-dashboard-2.0.0-x86_64-unknown-linux-musl.tar.gz`,
  sha256 `747eccdf1419c186a7c96d0a7ee74b54359d86d84765dc198c46d92256ffadf3`,
  verified against the release's `SHA256SUMS`.
