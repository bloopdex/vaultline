# The dashboard and `vaultline serve`

Two optional pieces, each released on its own:

- **`vaultline serve`**: a command of the normal `vaultline` binary. It
  is a local HTTP API on the host, guarded by one root-level token
  ([The serve API](#the-serve-api)).
- **Vaultline Dashboard**: a separate server, `vaultline-dashboard`,
  with its own version (2.0.0), tag (`dashboard-v2.0.0`), image and
  tarball. It has user accounts, roles and sessions, and serves the web
  app. It holds serve's token and never gives it to a browser.

The CLI needs neither. Both read and write the same configuration, state
and history as the CLI. Removing them changes nothing for the CLI
([Removing it](#removing-it)). The design is
[ADR-014](adr/014-dashboard-and-local-api.md) (serve) and
[ADR-015](adr/015-dashboard-2-accounts-and-server.md) (Dashboard 2.0);
the dashboard's own API is [dashboard-2/API.md](dashboard-2/API.md) and
its security model [dashboard-2/SECURITY.md](dashboard-2/SECURITY.md).

```
browser ──HTTPS──▶ reverse proxy (TLS) ──▶ vaultline-dashboard (accounts, sessions, web app)
                                               │  serve's token, read from a file
                                               ▼
                                        vaultline serve (host) ──▶ vaultline <command> --json
```

| Dashboard | Needs `vaultline serve` | Notes |
|---|---|---|
| 2.0.x | 3.x (API 1) | 3.1.0 or newer for the Diagnostics page (`doctor`); with 3.0.x that page says the server is too old |
| 1 (the 3.0.x images) | 3.x | token pasted in the page; kept on GHCR, not developed further |

The dashboard reads serve's `GET /api/v1/version` and refuses to talk to
any API major version but 1: every page then shows the server's version
and the reason instead of data.

## What the token allows

Anyone who holds serve's API token can run backups, verifications and
restores, as the user who runs `vaultline serve`. A restore can
overwrite files when the request says so. Treat the token like a
password for that user. The dashboard keeps it in its server process
only: it is never in a page, a cookie, a response, a log line or the
dashboard's database.

The token cannot run a command, a shell string or an arbitrary program.
Each operation runs `vaultline` itself with a fixed argument list. Its
configuration cannot be rewritten through the API unless
`--allow-config-write` is given, and even then only retention,
schedules and verification settings can change.

## Running `vaultline serve`

```
vaultline serve --config /etc/vaultline/shop.yml [--config other.yml]
```

It prints:

```
vaultline serve: listening on http://127.0.0.1:8737 (API v1)
applications: shop
token: in /root/.local/share/vaultline/api-token, just created (--show-token prints it)
config writes: off
```

- **The token** is 32 random bytes from the operating system, written
  hex-encoded to `<state_dir>/api-token` on first start. On unix the
  file is created `0600`, and `serve` refuses to start when it is open
  to group or others, is not a regular file (a symlink, for example) or
  is owned by another user. On Windows its ACL is not checked. Delete the file
  and restart to make a new token. `--show-token` prints it.
- **The address** is `127.0.0.1:8737` unless `--listen` says otherwise.
  An address that is not loopback is refused (exit 2) without
  `--allow-remote`. The API is plain HTTP: keep it on loopback or on a
  private container network that only the dashboard reaches.
- **The Host header** of every request must be the listen address
  (`127.0.0.1:8737`, and `localhost:8737` on loopback) or a
  `--public-host` value. Anything else gets 421. This stops a web page
  on another name that resolves to this host (DNS rebinding) from
  talking to the API.
- **Secrets.** `serve` passes its whole environment to the commands it
  runs, so export the configuration's secret variables before you start
  it, as for the CLI. Each command still scrubs restic's and rclone's
  variables for its own children ([execution.md](execution.md#the-child-environment)).
- **Stopping.** Ctrl-C or SIGTERM stops `serve`. Running operations get
  SIGTERM (unix), record their interruption and end before `serve`
  exits with 130.
- `serve` schedules nothing. Timers and cron still run backups
  ([scheduling](cli.md#vaultline-timer-generate--vaultline-timer-install)).
  A stopped or broken dashboard therefore never stops a backup.

As a systemd service (optional):

```ini
[Unit]
Description=Vaultline local API for the dashboard

[Service]
EnvironmentFile=/etc/vaultline/shop.env
ExecStart=/usr/local/bin/vaultline serve --config /etc/vaultline/shop.yml
# SIGTERM to serve only; it forwards it to running operations.
KillMode=mixed
TimeoutStopSec=60

[Install]
WantedBy=multi-user.target
```

## Vaultline Dashboard 2.0

### Getting it

- **Image**: `ghcr.io/bloopdex/vaultline-dashboard:2.0.0` (also `2.0`
  and `latest`), with build provenance attested
  (`gh attestation verify oci://ghcr.io/bloopdex/vaultline-dashboard:2.0.0 --owner bloopdex`).
  Alpine pinned by digest, the server as uid 10001, `tini` as PID 1, a
  read-only root works. No Vaultline CLI, restic, configuration or
  secret inside.
- **Tarball**: `vaultline-dashboard-2.0.0-x86_64-unknown-linux-musl.tar.gz`
  on the `dashboard-v2.0.0` release, with `SHA256SUMS`. It holds the
  static binary, `web/`, `LICENSE` and `README.md`. Run the binary with
  `--web-dir <the web directory>`.
- **From source**: `sh scripts/build-dashboard.sh <out dir>` (Node,
  Rust with the musl target, musl-tools), then
  `docker build -f dashboard/Containerfile -t vaultline-dashboard <out dir>`.

### Configuration

Every option is a flag of `vaultline-dashboard serve` and an
environment variable:

| Flag | Variable | Default | Meaning |
|---|---|---|---|
| `--data-dir` | `VAULTLINE_DASHBOARD_DATA` | `/var/lib/vaultline-dashboard` | the directory of `dashboard.db` (created `0700`, the file `0600`) |
| `--listen` | `VAULTLINE_DASHBOARD_LISTEN` | `127.0.0.1:8080` (image: `0.0.0.0:8080`) | where it listens, plain HTTP |
| `--public-host` | `VAULTLINE_DASHBOARD_HOSTS` | required | the host names it answers for, comma-separated, with the port unless it is 443 or 80; any other Host gets 421 |
| `--trusted-proxy` | `VAULTLINE_DASHBOARD_TRUSTED_PROXIES` | none | addresses or CIDR networks of reverse proxies whose `X-Forwarded-For` and `X-Forwarded-Proto` are believed |
| `--api-url` | `VAULTLINE_API_URL` | `http://127.0.0.1:8737` | serve's address, `http://host:port` only |
| `--api-token-file` | `VAULTLINE_API_TOKEN_FILE` | required (image: `/run/secrets/vaultline-api-token`) | the file holding serve's token |
| `--restore-staging` | `VAULTLINE_DASHBOARD_RESTORE_STAGING` | none | an absolute directory for restic's staging copy (`<dir>/<app>/.vaultline/<snapshot>`). Files are then written where the application's `restore:` procedure says, never into this directory; the preview lists those destinations. Without it, restore previews and restores are refused (409 `restore-disabled`) |
| `--web-dir` | `VAULTLINE_DASHBOARD_WEB` | `/usr/share/vaultline-dashboard/web` | the built web app |

`VAULTLINE_DASHBOARD_LOG` sets the log filter (`info` by default). Logs
are JSON lines on standard error. A request line holds the method, the
path without its query, the status and the time; never a header, a
cookie, a body or a password.

**HTTPS is required.** The dashboard has no TLS of its own. It accepts
a sign-in, or any API request, only when the request came over HTTPS:
`X-Forwarded-Proto: https` from a trusted proxy. A request from the
proxy's network that is not trusted, or plain HTTP, gets 403
`https-required`; there is no HTTP fallback. The one exception is a
client on loopback with no proxy in between (development, an SSH
tunnel). Redirect HTTP to HTTPS and send HSTS at the proxy.

**Settings in the page** (administrators, Settings):
`session_idle_minutes` (30, 5–240), `session_max_hours` (12, 1–72),
`operator_can_restore` (on), `admin_can_overwrite` (off) and
`require_mfa_for_admins` (off). They live in the dashboard's database.
The dashboard never changes a Vaultline configuration file, schedule
or repository setting.

### Running it behind a reverse proxy

serve on a private network that only the dashboard container joins,
the dashboard on the proxy's network. A Docker Compose sketch:

```yaml
services:
  vaultline-dashboard:
    image: ghcr.io/bloopdex/vaultline-dashboard:2.0.0
    restart: unless-stopped
    read_only: true
    cap_drop: [ALL]
    security_opt: [no-new-privileges:true]
    environment:
      VAULTLINE_DASHBOARD_HOSTS: backups.example.com
      VAULTLINE_DASHBOARD_TRUSTED_PROXIES: 172.18.0.0/16   # the proxy's network
      VAULTLINE_API_URL: http://172.30.0.1:8737             # serve's address on that private network
      VAULTLINE_DASHBOARD_RESTORE_STAGING: /var/lib/restore-staging
    volumes:
      - dashboard-data:/var/lib/vaultline-dashboard
      - /etc/vaultline-dashboard/api-token:/run/secrets/vaultline-api-token:ro
    networks: [proxy, vaultline-api]
volumes:
  dashboard-data:
```

The token file the container reads is a copy of serve's
`<state_dir>/api-token`, owned by uid 10001 and mode `0400`:

```
install -o 10001 -g 10001 -m 0400 /var/lib/vaultline/api-token /etc/vaultline-dashboard/api-token
```

Copy it again when serve's token changes. `--restore-staging` must name
a path that serve (on the host) can write: the dashboard sends it to
serve; it never writes there itself.

Locally, without a proxy:

```
vaultline-dashboard serve --public-host 127.0.0.1:8080 \
  --api-token-file ~/.local/share/vaultline/api-token \
  --web-dir ./web --data-dir ./dashboard-data
```

then open `http://127.0.0.1:8080/` on that machine, or through
`ssh -L 8080:127.0.0.1:8080 backup-host`.

### The first administrator

There are no default accounts and no self-registration. A fresh
dashboard shows "No administrator yet" and how to create one, on the
host:

```
docker exec -it vaultline-dashboard vaultline-dashboard admin create --username alice
```

It asks for the password without echo (or reads standard input's first
line). Passwords are 12 to 256 characters, not the user name, not a
common password, with at least 5 different characters. They are stored
as Argon2id hashes (19 MiB, 2 passes). Other accounts are created in
the page (Users) by an administrator, with a temporary password that
must be changed at first sign-in.

### Roles

| | Viewer | Operator | Administrator |
|---|:-:|:-:|:-:|
| status, history, snapshots, retention preview, verification, diagnostics, notifications | ✓ | ✓ | ✓ |
| configuration (operators without its file path) | | ✓ | ✓ |
| start a backup or a verification, cancel an operation | | ✓ | ✓ |
| restore preview (writes nothing) | ✓ | ✓ | ✓ |
| restore without overwrite | | ✓ when `operator_can_restore` | ✓ |
| restore with overwrite | | | ✓ when `admin_can_overwrite` |
| users, sessions of others, audit log, settings | | | ✓ |

The server enforces this on every request; the page only hides what
the role cannot do. A restore needs a re-entered password (within 5
minutes) and the application's name typed as confirmation. Pruning,
unlocking, `state rebuild`, repository initialization and configuration
edits stay CLI-only.

### Sessions and sign-in

- The session is a random 256-bit token in the cookie
  `__Host-vaultline_session` (`Secure`, `HttpOnly`, `SameSite=Strict`,
  `Path=/`); the database keeps only its SHA-256. A new session is made
  at every sign-in (the one presented is dropped), sessions end after
  the idle timeout or the maximum lifetime, and a password change ends
  the user's other sessions. Users see and end their own sessions;
  administrators see and end anyone's.
- Every request that changes something needs the session's CSRF token
  in `X-CSRF-Token` and a same-origin `Origin` / `Sec-Fetch-Site`.
  No CORS headers are sent.
- A failed sign-in says only "Incorrect username or password.", for an
  unknown user as for a wrong password, in about the same time. Per
  client address, 20 attempts in 10 minutes; per account, after 5
  failures each attempt waits 2^(n−4) seconds, up to 15 minutes.
- **Two-factor authentication** (optional, per user, in Account): TOTP
  (RFC 6238, 6 digits, 30 seconds, ±1 step, a code is accepted once),
  and 10 one-time recovery codes shown once and stored hashed. With
  `require_mfa_for_admins`, an administrator without it can only enroll
  until they have.
- No password, session id or token is ever in a URL. The page keeps
  nothing in `localStorage` or `sessionStorage` but the theme.

### Audit log

Sign-ins (successful and failed), sign-outs, password changes and
resets, MFA changes, user and role changes, session revocations,
setting changes and every operation started or cancelled, with the
user, the client address and the time. Never a password, a code, a
token or a cookie. Administrators read it in the page (Audit).

### The dashboard's database

`<data dir>/dashboard.db`, SQLite, WAL, `synchronous=FULL`. Its schema
is versioned: on start it checks its integrity, refuses a schema newer
than the binary, and before migrating an existing database it writes
`dashboard.db.pre-<version>` beside it. It holds accounts, sessions,
audit, settings, preferences and which user started which operation.
Nothing of Vaultline's: losing it loses accounts, not backups.

- **Back it up** while it runs: `vaultline-dashboard admin backup <new file>`
  (an online, consistent copy; it refuses to overwrite a file). Copy
  the file somewhere safe; it holds password hashes and TOTP secrets,
  so treat it as sensitive.
- **Check it**: `vaultline-dashboard admin check`.
- **Restore it**: stop the dashboard, replace `dashboard.db` with the
  copy (remove `dashboard.db-wal` and `dashboard.db-shm`), run
  `admin check`, start it. Every session from after the copy is gone.
- **Lost the last administrator's password or device**, on the host:
  `admin reset-password --username alice` (a temporary password),
  `admin reset-mfa --username alice`, `admin enable --username alice`
  (also clears a lockout), `admin revoke-sessions [--username alice]`,
  `admin list`.

### Upgrade and rollback

Pull the new image (or unpack the new tarball) and restart. A schema
change writes `dashboard.db.pre-<version>` first. To roll back across a
schema change, stop the dashboard, put that file back as
`dashboard.db` and start the old version: an old binary refuses a
newer schema instead of using it.

### Moving from Dashboard 1 (the token page)

Dashboard 1 asked for serve's token in the page. Moving keeps serve,
its token and everything of Vaultline's as they are:

1. Leave the old deployment, and any access control in front of it,
   running.
2. Start Dashboard 2.0 behind the same access control (a client
   certificate, a VPN), create the first administrator, sign in and
   check every page and role.
3. Only then remove the extra access control from the dashboard's
   route, keeping HTTPS. Never expose an unauthenticated dashboard in
   between.
4. Remove the old container and image when the new one has run well.
   The old image tags stay on GHCR for a rollback.

## Removing it

`docker rm -f vaultline-dashboard`, `docker rmi`, and the data volume
remove the dashboard. Stopping `serve` and deleting
`<state_dir>/api-token` remove the rest. The configuration, state,
history and repositories are not touched. CI checks this: after the
container is removed, `vaultline history` still lists the backup the
dashboard started.

## The serve API

`/api/v1/`, JSON in and out. Every request but `GET /api/v1/version`
needs `Authorization: Bearer <token>`; a missing or wrong token gets
401. No cookies are set and no CORS headers are sent, so another web
site cannot call the API from a browser.

| Request | Answer |
|---|---|
| `GET version` | `{"api": 1, "vaultline": "3.1.0"}`, no token needed |
| `GET apps` | the served applications, and whether config writes are on |
| `GET apps/<app>/status[?offline=1]` | the `vaultline status --json` document ([health.md](health.md#status---json)) |
| `GET apps/<app>/history[?limit=N&kind=K]` | the `vaultline history --json` document (`limit` 1–1000) |
| `GET apps/<app>/snapshots` | the `vaultline backup list --json` document |
| `GET apps/<app>/retention` | the `vaultline backup prune --json` preview (never `--apply`) |
| `GET apps/<app>/doctor` | the `vaultline doctor --json` document (3.1.0 and newer) |
| `GET apps/<app>/config` | the file's text, its path, its validation result, and `writable` |
| `POST apps/<app>/config/validate` | `{"text": …}` → the validation result of that text |
| `PUT apps/<app>/config` | `{"base": …, "text": …}` → writes the file ([Config writes](#config-writes)) |
| `POST apps/<app>/operations` | starts an operation → 202 and the operation |
| `GET operations` | the running and the last 100 finished operations, newest first |
| `GET operations/<id>` | one operation |
| `POST operations/<id>/cancel` | stops a running operation → 202 (409 when it has finished) |

The reads run the CLI command and return its document with 200, whatever
its outcome; the document's own `outcome` and `exit_code` say how it
went ([cli.md](cli.md#output-contract)). A read that takes over 5
minutes fails.

### Operations

```json
{"kind": "backup", "policy": "nightly"}
{"kind": "verify", "snapshot": "latest"}
{"kind": "restore-preview", "snapshot": "latest", "target": "/srv/restore-staging"}
{"kind": "restore", "snapshot": "shop-1798166521-19c49a14", "target": "/srv/restore-staging",
 "overwrite": "if-newer", "yes": true, "source": "uploads", "include": ["photos"], "verify": true}
```

Each kind maps to one command line: `backup run`, `backup verify`,
`restore --preview` and `restore`. `target` must be an absolute path:
the restore's staging directory ([restore.md](restore.md)). `yes` is the
CLI's `--yes`, needed when the plan overwrites files. Unknown fields,
names that are not plain names, and a snapshot that is not an id or
`latest` are refused with 400 before anything runs. Pruning
(`backup prune --apply`), `backup unlock`, `state rebuild` and
`--path-map` are CLI-only.

An operation is:

```json
{"id": "op-3", "app": "shop", "kind": "backup", "args": ["backup", "run", "--config=…", "--json"],
 "started_at": "2026-12-25T02:42:01Z", "elapsed_seconds": 5, "state": "finished",
 "cancel_requested": false, "outcome": "success", "exit_code": 0, "error": null,
 "result": { …the command's JSON document… }}
```

`state` is `running`, `cancelling` or `finished`. `outcome` is the
command's own outcome; when there is no document it is `interrupted`
after a cancel and `failed` otherwise.

- **One operation per application at a time**: a second one gets 409
  while the first runs. A CLI command or a timer that holds the
  application's state lock makes the operation itself fail with
  `lock-busy` (exit 5), shown in its result.
- **Cancel** sends SIGTERM on unix, as Ctrl-C does: the command stops
  restic, records `interrupted` in the history and exits 130. On
  Windows the command's whole process tree is ended (`taskkill /T /F`).
  It cannot record anything, so the next command to take the lock
  closes the operation as interrupted and reclaims the lock.
- The server keeps its operation list in memory. Restarting it loses
  that list, not the history: every operation is in the history,
  written by the command itself. The server never writes history.

### Config writes

Off by default: `PUT` gets 403. With `serve --allow-config-write`:

- `base` must be the exact text the edit started from. When the file
  on disk is different, the write is refused with 409, so a concurrent
  edit on the host is never overwritten.
- The new text must pass the same strict validation as the CLI's, or it
  is refused with 422 and the validation result.
- Only these may differ from the current file, at the application level
  and in each policy: `schedule`, `retention`, `verification.level` and
  `verification.schedule`. Any other difference is refused with 403,
  naming the first path that differs (`application.storage.path`).
  Comments and layout may change.
- The old text is kept as `<file>.bak`, replaced on each write. The new
  text replaces the file atomically, keeping its permissions.

The API never returns a secret's value. The configuration holds only
the names of secret sources ([credentials.md](credentials.md)). A
credential written inline in a URL (a git `remote:` such as
`https://user:token@host/…`) is redacted in `GET …/config`, and a file
shown redacted is reported `writable: false`, so a redacted text can
never be written back over the real one.

### Errors and limits

Errors are `{"error": {"status": 400, "message": "…"}}`.

- A request head is at most 16 KiB (431), a body at most 1 MiB (413).
  A body is framed by `Content-Length` only; `Transfer-Encoding` is
  refused (501). Percent-encoded paths are refused (400).
- A connection is closed after one answer. At most 16 are served at
  once; more get 503. A request whose head and body have not arrived
  within 15 seconds in all, or that stalls for 10 seconds, gets 408.


## Tests

| What | Where |
|---|---|
| request parsing, limits, a 2000-round mutation run | `vaultline-core/src/http.rs` (unit), `fuzz/fuzz_targets/http_request.rs` (weekly) |
| which config edits are allowed | `vaultline-core/src/edit.rs` (unit) |
| operation argv, refused parameters, Host values, token file | `vaultline-cli/src/serve.rs` (unit) |
| token rule, Host rule, malformed requests, a backup, preview and restore through the API that the CLI's history shows, 409 and cancel, config writes, `doctor` | `vaultline-cli/tests/serve.rs` |
| password rules and hashing, TOTP (RFC 6238 vectors), recovery codes, proxy trust, Host rule, static files, settings bounds | `vaultline-dashboard/src/*.rs` (unit) |
| the dashboard against a real serve and restic: bootstrap, cookie flags, generic failures and lockout, CSRF and origin rules, 421, proxy trust and HTTPS, every route signed out and per role, temporary passwords, expiry, revocation and fixation, TOTP and recovery codes, backup, verify, preview and restore gates, overwrite setting, audit, serve restarting, no secret in any response, log or database | `vaultline-dashboard/tests/api.rs` |
| the web app: components, pages, role gating, restore stepper, accessibility (axe) | `dashboard/web/src/**/*.test.tsx` (Vitest) |
| the web app in a browser against the real stack | `dashboard/web/e2e/` (Playwright) |
| the image: headers, 421, sign-in, CSRF, a backup by a signed-in user, no token or password in a response or the log, non-root, read-only root, no Vaultline CLI or restic inside, removal | `scripts/ci-dashboard-smoke.sh`, CI job `dashboard`, under Docker and Podman |
| fixable critical and high vulnerabilities | Trivy in CI and in the release workflow; `npm audit` and `cargo deny` in CI |

## Not in this release

- External notification delivery (email, webhooks): notifications are
  shown in the page only.
- Streaming progress: an operation shows its elapsed time and, at the
  end, its result.
- Pruning, unlocking, state rebuilds, repository initialization and
  configuration edits from the dashboard.
- Single sign-on (OIDC), WebAuthn and passkeys.
- A check of serve's token file ACL on Windows.
