# ADR-014 — An optional dashboard image over a local API

*Status: accepted · recorded 2026-12-24 · amends ADR-013 decision 4 ·
points 3, 5, 7 and 8 amended after review: see
[DECISIONS §12](../3.0/VAULTLINE-3.0-DECISIONS.md)*

## Context

The 3.0 scope was amended to include a dashboard. It is an optional,
independently installable OCI image. It shows recoverability
(completed versus verified, failed and interrupted runs, health), and
it can start the same safe operations as the CLI. The CLI must stay
complete without it. The dashboard must use the same configuration,
policies, history, state and operation model. Removing it must leave
the CLI and its data untouched.

ADR-013 said "no daemon, no web dashboard, no REST API". This ADR
replaces that point. There is still no permanent daemon, no public
REST API, no remote management platform and no multi-user service.

## Decision

1. **`vaultline serve`**, a subcommand of the existing binary, serves a
   versioned JSON API under `/api/v1/`.
   - It runs only while the user runs it: in a terminal, or from an
     optional unit that the docs show. It schedules nothing. Timers and
     cron still trigger backups.
   - It binds to `127.0.0.1:8737` by default. Any other address needs
     `--allow-remote`, which prints a warning that TLS must come from a
     reverse proxy.
2. **Authentication: one bearer token.**
   - It is 32 bytes from the OS random source, hex-encoded, stored in
     `<state_dir>/api-token` (0600 on unix). It is created on first
     start, and printed once with `--show-token`.
   - Every request except `GET /api/v1/version` needs
     `Authorization: Bearer <token>`. The comparison takes constant
     time.
   - No cookie or session exists, so a cross-site request cannot carry
     the credential. There is no CSRF surface, and the API sends no CORS
     headers.
   - The `Host` header must match the listen address or a
     `--public-host` value, which blocks DNS rebinding.
   - Authorization is all or nothing: one token, one operator. There
     are no roles. A multi-user model is not justified for a
     single-host backup tool.
3. **Operations run as child processes of the same binary.**
   - Each API operation is an enum variant that maps to a fixed argv,
     for example `["backup", "run", "--config", <served config>,
     "--json"]`, plus validated typed parameters.
   - The CLI's own code therefore does all validation, locking,
     history, redaction and exit codes. The API adds no second
     implementation that could drift.
   - The application must be one of the configs passed to `serve`.
     Restore paths and targets are validated by the restore code
     itself, in the child.
   - No endpoint accepts a command, a shell string or an arbitrary
     path to run.
4. **Concurrency** is the CLI's: the state lock.
   - A dashboard operation and a CLI operation on the same state
     directory exclude each other.
   - The loser exits 5, which the API returns as HTTP 409 with the
     category `lock-busy`.
   - The server tracks only the children it started, so restarting the
     server loses no data, only that view. History records every run
     either way.
5. **Progress and cancellation.**
   - `GET /api/v1/operations` lists running and recent operations, with
     elapsed time and the final JSON document when done.
   - `POST /api/v1/operations/<id>/cancel` sends the child the same
     signal as Ctrl-C (SIGTERM on unix; on Windows the child is
     terminated, and the server records the outcome as interrupted).
     Per-file progress is not streamed in 3.0.
6. **Reads** (`status`, history, snapshots, retention preview) call
   the same core functions as the CLI commands, or the same child runs
   when restic must be called. Consistency equals the CLI's: history
   and state are read without the lock, tolerating a torn tail.
7. **Config management.** `GET` returns the file and its validation
   result. `POST …/validate` checks a candidate. `PUT` validates with
   the same strict parser, refuses an invalid document, keeps
   `<file>.bak` and writes atomically. The API never resolves or
   returns a secret value, only env-var or credential *names*, as in
   the file.
8. **The image.**
   - `ghcr.io/bloopdex/vaultline-dashboard:<version>` holds static
     files (vanilla HTML, CSS and JavaScript, with no build step and
     no npm dependencies) on `nginxinc/nginx-unprivileged`, pinned by
     digest.
   - It runs as a non-root user, on port 8080, with a read-only root
     filesystem possible.
   - nginx proxies `/api/` to `VAULTLINE_API_URL`, by default
     `http://127.0.0.1:8737`, for `--network host` on Linux.
   - The image holds no Vaultline binary, no restic, no configuration
     and no secret. The token is typed into the dashboard and kept in
     the tab's `sessionStorage`.
   - nginx sets a strict CSP (`default-src 'self'`), `X-Frame-Options:
     DENY` and `Referrer-Policy: no-referrer`.
9. **Supply chain.** CI builds the image on every change. A Trivy scan
   fails the build on fixable critical or high findings. The release
   workflow pushes it to GHCR with a build-provenance attestation,
   tagged `<version>`, `<major>.<minor>` and `latest`.
10. **Version compatibility.** The API carries its major version in
    the path. The dashboard reads `GET /api/v1/version` and refuses to
    operate, with a visible banner, when the server's API major
    differs. A 3.x image works with any 3.x `serve`.

## Alternatives considered

- **Vaultline and restic inside the container, with the sources, the
  config and the secrets mounted into it.** Rejected. The container
  would need every source path, every dump tool and every secret. Its
  view of paths would differ from the host's, which breaks the "same
  state" requirement.
- **A dashboard that reads the state files directly, with no API.**
  Rejected. It cannot start an operation without re-implementing the
  CLI, and file reads from a container need the same mounts.
- **An embedded web UI served by `vaultline serve` itself.** Simpler to
  run, but the brief asks for an independently installable image.
  Serving the files from the binary would also tie UI releases to
  binary releases. Possible later, not in 3.0.
- **An HTTP framework dependency** (`axum`/`hyper`, `tiny_http`).
  Rejected for 3.0. The API is a handful of routes, one client and
  `Connection: close`. A bounded HTTP/1.1 reader on `std::net` is
  smaller than any of them, and avoids new supply-chain vetting. The
  bounds are a 16 KiB header and a 1 MiB body; `Content-Length` only,
  any `Transfer-Encoding` refused; read and write timeouts; at most 16
  concurrent connections. It is fuzzed and unit-tested.
- **Built-in TLS** (rustls). Rejected for 3.0, because it adds a large
  dependency. The default is loopback only. Remote access goes through
  a reverse proxy, which the docs show.
- **Cookie sessions with a login page.** Rejected: CSRF handling,
  session storage and expiry, for one operator who already holds a
  token.

## Implementation notes (Phase 7b, 2026-12-25)

- Reads (`status`, `history`, `backup list`, the retention preview) run
  as child commands too, not in-process, so they are exactly the CLI's
  documents. A read is limited to 5 minutes.
- The request-head parser lives in `vaultline-core::http`, where the
  fuzz crate can reach it; the config-edit rule is
  `vaultline-core::edit`.
- The token comes from `/dev/urandom` on unix and `BCryptGenRandom` on
  Windows: no new crate. `--show-token` prints it on every start, not
  only the first.
- Child commands get `serve`'s whole environment back (they are
  Vaultline and need the configuration's secrets) and, on unix, their
  own process group, so a terminal Ctrl-C reaches them once, through
  `serve`.
- The base is `alpine` pinned by digest, with `apk upgrade` and
  Alpine's `nginx` package at build time, instead of
  `nginxinc/nginx-unprivileged` (point 8): the pinned nginx image's
  last build had 39 fixable critical and high findings that Alpine had
  already fixed, and the Trivy gate refused it. nginx runs as the
  package's `nginx` user.
- The image renders its nginx server block into `/tmp` at start, so a
  read-only root works. Trivy is installed as a pinned,
  checksum-verified binary rather than through its GitHub Action.
- Not built: `backup prune --apply`, `backup unlock` and `state
  rebuild` through the API.

## Consequences

- The CLI is unchanged by the dashboard's presence or absence. `serve`
  is just one more subcommand.
- The browser holds the token for the life of the tab. An XSS bug in
  the dashboard would expose it. That is why the CSP is strict, why
  there is no inline script, and why the frontend renders text only
  through `textContent`.
- On Docker Desktop (macOS, Windows) host networking may be
  unavailable. There, `serve` must listen on an address the VM can
  reach, with `--allow-remote`. The install guide documents it, and
  its risk.
- Podman runs the same image (OCI). CI tests it on Linux.
