# ADR-015 — Dashboard 2.0: a dashboard server with accounts

*Status: accepted · recorded 2026-12-25 · amends ADR-014 points 2 and 8
for the dashboard (not for `vaultline serve`) · assessment:
[dashboard-2/ASSESSMENT.md](../dashboard-2/ASSESSMENT.md)*

## Context

ADR-014 gave the dashboard one bearer token, typed into the browser.
That is fine for one operator on loopback. It is not fine for public,
everyday access from any computer: the browser holds a root-equivalent
credential, there are no people, no roles and no audit, and production
had to add client certificates to be safe. The brief for Dashboard 2.0
asks for username/password accounts, roles, revocable sessions and a
redesigned interface, with the dashboard still optional.

## Decision

1. **A dashboard server stands between the browser and `serve`.** A new
   crate, `crates/vaultline-dashboard`, builds the `vaultline-dashboard`
   binary. It serves the web app's files and its own JSON API under
   `/api/`. It calls `serve` with the token, which it reads from a file.
   The token never reaches the browser.
   - Its API is an explicit allowlist mapped onto `serve` routes. There
     is no generic proxy.
   - `vaultline-cli` does not depend on it; `serve` is unchanged except
     for decision 9.
2. **Accounts.** Username and password. Passwords are hashed with
   Argon2id (19 MiB, 2 passes, 1 lane: the OWASP baseline), with a
   random salt, in the PHC string format. At most two hashes run at
   once. The rules: 12 to 256 characters, not the username, not in a
   short list of common passwords.
   - No self-registration and no default account. The first
     administrator is created with `vaultline-dashboard admin create`,
     run on the host (or with `docker exec`), which reads the password
     from the terminal or standard input.
   - Administrators create, disable and re-enable accounts, change
     roles, set a temporary password (the user must change it at next
     login) and revoke sessions.
3. **Sessions.**
   - 32 random bytes from the OS, base64url, in the cookie
     `__Host-vaultline_session` (`Secure`, `HttpOnly`,
     `SameSite=Strict`, `Path=/`). The database keeps only its SHA-256.
   - A new id at every login (no fixation); expiry after 12 hours, or
     after 30 minutes without a request (both configurable by an
     administrator within bounds); logout and revocation delete it.
   - A password change revokes the user's other sessions. Disabling an
     account revokes all of them.
4. **CSRF.** `SameSite=Strict`, plus a per-session token that the web
   app sends in `X-CSRF-Token` on every request that changes something,
   plus a refusal of any `Origin` or `Sec-Fetch-Site` that is not the
   dashboard's own. The API sends no CORS headers.
5. **Brute force.** Failed logins are counted per account and per
   client address. After 5 failures an account waits 2^n seconds (up to
   15 minutes) before the next attempt is even checked; an address gets
   20 attempts per 10 minutes. Every refusal says the same thing:
   "Incorrect username or password." An unknown name costs a hash too.
6. **Roles.** Enforced by the server on every route; the web app only
   hides what the role cannot do.

   | Permission | Administrator | Operator | Viewer |
   |---|---|---|---|
   | Status, history, snapshots, retention preview, schedules, diagnostics | yes | yes | yes |
   | Configuration text (credentials in URLs are already redacted by `serve`) | yes | yes | no |
   | Restore preview | yes | yes | yes |
   | Start a backup or a verification, cancel an operation | yes | yes | no |
   | Restore without overwriting (`overwrite: never`) | yes | if the setting allows (default: yes) | no |
   | Restore with overwrite (`if-newer`, `always`) | if the setting allows (default: no) | no | no |
   | Accounts, sessions of others, security settings, audit log | yes | no | no |

   A real restore also needs the caller's password again (or, with MFA,
   a code) within the last 5 minutes.
7. **Optional TOTP MFA** (RFC 6238, SHA-1, 6 digits, 30 s, one step of
   drift, no code accepted twice). Enrollment shows the secret and a QR
   code; ten single-use recovery codes are shown once and stored
   hashed. An administrator can reset a user's MFA, and a setting can
   require it for administrators.
8. **Storage: one SQLite file**, `dashboard.db` in the dashboard's data
   directory (`/var/lib/vaultline-dashboard` in the image). Tables:
   users, sessions, audit events, settings, preferences, notification
   read marks. The schema version is `PRAGMA user_version`; migrations
   run in a transaction at start, after a copy of the file is kept
   (`dashboard.db.pre-<n>`); `PRAGMA integrity_check` runs at start and
   on `admin check`. `admin backup <file>` makes an online copy
   (`VACUUM INTO`). Nothing is written to Vaultline's state directory
   or repositories.
9. **Restore targets.** A restore's destinations are the
   configuration's `restore:` procedure; `serve`'s `target` is only the
   staging directory. The dashboard server chooses it
   (`--restore-staging <dir>`, then `<dir>/<app>`); no user types a
   path. The configuration stays the boundary: on a host whose
   procedure restores into a recovery area, nothing reachable from the
   dashboard can overwrite live files.
10. **`serve` gains one backward-compatible endpoint** (Vaultline 3.1):
    `GET /api/v1/apps/<app>/doctor`, running `doctor --json`, for the
    diagnostics page. The dashboard works with any 3.x `serve`; with
    3.0 it says that diagnostics need 3.1.
11. **Proxy trust.** The server reads `X-Forwarded-For` and
    `X-Forwarded-Proto` only from addresses listed in `--trusted-proxy`.
    It refuses to log anyone in over plain HTTP unless the connection
    comes from loopback (development). The `Host` header must be one of
    `--public-host`.
12. **Packaging and versions.** The dashboard has its own version line,
    starting at **2.0.0**, and its own tag (`dashboard-v2.0.0`). Its
    release publishes the image `ghcr.io/bloopdex/vaultline-dashboard`
    (`2.0.0`, `2.0`, `latest`) and a Linux tarball (binary and web
    files). The images tagged `3.0.x` were Dashboard 1; they stay
    published. A Vaultline release no longer builds the image.
13. **Web app:** React 19, TypeScript, Vite, Tailwind CSS 4 with design
    tokens, Radix primitives, TanStack Query, React Router, Recharts;
    tested with Vitest, Testing Library, axe-core and Playwright. Its
    dependencies are pinned by `package-lock.json`, installed with
    `npm ci`, and checked by `npm audit` in CI.

## Alternatives considered

- **A login page in front of the old page, token still in the browser.**
  Rejected: the brief's own counter-example. It hides the token behind a
  form without taking it away.
- **Traefik forward-auth with an identity provider** (Authelia,
  oauth2-proxy). Strong, but a second service to run and keep secure,
  and it still gives no per-operation roles or audit inside the
  dashboard.
- **Accounts in `serve` itself.** Rejected: it would put a user
  database and an internet-facing login into the root process and into
  the core binary, which must not depend on the dashboard.
- **An HTTP framework (axum/hyper) for the dashboard server.** Not
  needed: it sits behind Traefik, handles a few dozen routes, and can
  reuse the bounded, fuzzed parser `serve` already uses. Fewer crates to
  vet.
- **JSON files instead of SQLite.** Simpler at first, but the
  administrator command and the running server write the same data;
  SQLite gives transactions, locking, an integrity check and online
  backups.
- **Direct-port access with built-in TLS.** Not built: it would add a
  TLS stack and a second exposure. The supported remote path is HTTPS
  through the reverse proxy; the break-glass path is an SSH tunnel.

## Consequences

- The browser holds only a session cookie that JavaScript cannot read.
  An XSS bug could still act as the logged-in user while the page is
  open, so the strict CSP and text-only rendering stay.
- `serve`'s token now lives in the dashboard server's secret file. Who
  controls that container can still do anything a token holder can.
  The configuration's restore procedure bounds what that is.
- People are now named in the dashboard's audit log. Vaultline's own
  history still records the runs; the audit log links them to a user.
- The dashboard needs a writable data volume and its own backup.
