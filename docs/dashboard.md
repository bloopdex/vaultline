# The dashboard and `vaultline serve`

The dashboard is optional. It is a container image with a web page that
shows each application's health, history and snapshots, and starts
backups, verifications and restores. It talks to `vaultline serve`, a
command of the normal `vaultline` binary that runs on the host.

The CLI does not need either one. Both read and write the same
configuration, state and history as the CLI. Removing them changes
nothing for the CLI ([Removing it](#removing-it)). The design is
[ADR-014](adr/014-dashboard-and-local-api.md).

```
browser ──▶ dashboard image (nginx, 127.0.0.1:8080) ──/api/──▶ vaultline serve (127.0.0.1:8737) ──▶ vaultline <command> --json
```

## What the token allows

Anyone who holds the API token can run backups, verifications and
restores, as the user who runs `vaultline serve`. A restore can
overwrite files when the request says so. Treat the token like a
password for that user.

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
  `--allow-remote`. The API is plain HTTP, so for remote access put a
  TLS reverse proxy in front of it ([Remote access](#remote-access)).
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

## Running the dashboard image

The image is `ghcr.io/bloopdex/vaultline-dashboard`, tagged with the
release version (`3.0.1`), `3.0` and `latest`. It holds nginx and the
static page: no Vaultline binary, no restic, no configuration and no
secret.

Linux, Docker or Podman:

```
docker run -d --name vaultline-dashboard --network host \
  --read-only --tmpfs /tmp --cap-drop ALL --security-opt no-new-privileges \
  ghcr.io/bloopdex/vaultline-dashboard:3.0
```

Open `http://127.0.0.1:8080/` and paste the token. The page keeps it in
the tab's `sessionStorage`: it is forgotten when the tab closes, and
"Forget token" removes it at once.

The settings, as environment variables (`-e NAME=value`):

| Variable | Default | Meaning |
|---|---|---|
| `VAULTLINE_DASHBOARD_LISTEN` | `127.0.0.1:8080` | where nginx listens |
| `VAULTLINE_DASHBOARD_HOSTS` | `localhost 127.0.0.1` | the host names it answers for (space-separated); any other Host header gets 421 |
| `VAULTLINE_API_URL` | `http://127.0.0.1:8737` | where `vaultline serve` is, scheme, host and port only (no path) |

The image runs nginx as Alpine's unprivileged `nginx` user and works
with a read-only root filesystem: nginx writes only to `/tmp`. Its base
image (Alpine) is pinned by digest, and its packages are upgraded when
the image is built, so each release carries the fixes published by
then; a fixable critical or high finding fails the build. Every page sets `Content-Security-Policy: default-src
'self'` (no inline script), `X-Frame-Options: DENY`, `Referrer-Policy:
no-referrer` and `X-Content-Type-Options: nosniff`. The page renders
server data as text only, never as HTML.

The dashboard reads `GET /api/v1/version` first. When the server's API
major version is not the one the page speaks, it shows a banner and does
nothing else. Any 3.x image works with any 3.x `serve`.

### Docker Desktop (macOS, Windows)

Host networking may not reach the host there. Run `serve` on an address
the container can reach, and tell both sides the name:

```
vaultline serve --config shop.yml --listen 0.0.0.0:8737 --allow-remote \
  --public-host host.docker.internal:8737
docker run -d -p 127.0.0.1:8080:8080 \
  -e VAULTLINE_DASHBOARD_LISTEN=0.0.0.0:8080 \
  -e VAULTLINE_API_URL=http://host.docker.internal:8737 \
  ghcr.io/bloopdex/vaultline-dashboard:3.0
```

`serve` then listens on every interface of the host, without TLS. Use a
firewall so that only the container network reaches port 8737. CI tests
the Linux host-network setup only.

### Remote access

Neither `serve` nor the image has TLS. To use the dashboard from another
machine, keep both on loopback and put a reverse proxy with TLS and its
own authentication in front of the dashboard. Add the proxy's name to
`VAULTLINE_DASHBOARD_HOSTS`. Or use an SSH tunnel:
`ssh -L 8080:127.0.0.1:8080 backup-host`.

## Removing it

`docker rm -f vaultline-dashboard` and `docker rmi` remove the image.
Stopping `serve` and deleting `<state_dir>/api-token` remove the rest.
The configuration, state, history and repositories are not touched.
CI checks this: after the container is removed, `vaultline history`
still lists the backup the dashboard started.

## The API

`/api/v1/`, JSON in and out. Every request but `GET /api/v1/version`
needs `Authorization: Bearer <token>`; a missing or wrong token gets
401. No cookies are set and no CORS headers are sent, so another web
site cannot call the API from a browser.

| Request | Answer |
|---|---|
| `GET version` | `{"api": 1, "vaultline": "3.0.1"}`, no token needed |
| `GET apps` | the served applications, and whether config writes are on |
| `GET apps/<app>/status[?offline=1]` | the `vaultline status --json` document ([health.md](health.md#status---json)) |
| `GET apps/<app>/history[?limit=N&kind=K]` | the `vaultline history --json` document (`limit` 1–1000) |
| `GET apps/<app>/snapshots` | the `vaultline backup list --json` document |
| `GET apps/<app>/retention` | the `vaultline backup prune --json` preview (never `--apply`) |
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
| token rule, Host rule, malformed requests, a backup, preview and restore through the API that the CLI's history shows, 409 and cancel, config writes | `vaultline-cli/tests/serve.rs` |
| the image: headers, 421, 401, a backup through nginx, non-root, read-only root, no Vaultline or restic inside, removal | `scripts/ci-dashboard-smoke.sh`, CI job `dashboard`, under Docker and Podman |
| fixable critical and high vulnerabilities | Trivy in CI and in the release workflow |

## Not in 3.0

- Built-in TLS, user accounts or roles: one token, one operator.
- Streaming progress: an operation shows its elapsed time and, at the
  end, its result.
- Pruning, unlocking and state rebuilds from the dashboard.
- A check of the token file's ACL on Windows.
