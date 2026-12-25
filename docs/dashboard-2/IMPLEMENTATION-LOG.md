# Dashboard 2.0 — implementation log

Newest first. Results are what ran, where it ran; a skipped test is
reported as skipped.

### 2026-12-25 — Release and first production deployment

- **Released** `v3.1.0` and `dashboard-v2.0.0` from merge `1c41c79`
  ([3.1.0](../release/3.1.0.md), [dashboard 2.0.0](../release/dashboard-2.0.0.md),
  publication records there). The CLI release picked up three dashboard
  files through a `vaultline*` glob; they were removed and `release.yml`
  now ships only the CLI (PR #28).
- **Deployed** on the reference single-host installation, in stages:
  1. the CLI upgraded to 3.1.0 (checksum verified, the previous binary
     kept), `serve` restarted, `validate` and `doctor` clean;
  2. Dashboard 2.0 put in place of Dashboard 1 *behind the existing
     client-certificate route*, so nothing was reachable without a
     certificate while it was tested. Forwarded headers are believed
     only from the proxy's own address, not the proxy network: another
     container on that network gets 403 `https-required`;
  3. the acceptance run below, through the certificate route, with a
     one-day test certificate and random-password test accounts;
  4. the certificate requirement removed from this router only, then
     the outside checks over the internet;
  5. the owner's administrator created on the host (`admin create`,
     password never in a URL, a log or a transcript); the test
     accounts disabled; the test key and passwords shredded.
- **Acceptance through the certificate route** (Python `http.client`
  on the host, through the proxy): 65 checks in two parts, 61 passed,
  plus two scans of the container log. Passed:
  TLS refused without a client certificate; a per-page CSP nonce and no
  `unsafe-inline`; HSTS, `nosniff`, `no-store`; 401 without a session;
  the same 401 and message for a wrong password and an unknown user;
  cross-site `Origin` refused at login and on state changes; the cookie's
  `__Host-`, `Secure`, `HttpOnly`, `SameSite=Strict`; CSRF 403; forced
  password change for accounts created with a temporary password; the
  viewer's permission set exactly `view` + `restore.preview` and six
  viewer refusals; operator configuration read and restore refused
  without re-authentication; an administrator's overwrite refused while
  `admin_can_overwrite` is off; a restore preview by the viewer (1205
  files, 0 conflicts, nothing written); `args` hidden from non-admins;
  a client-supplied `X-Forwarded-For` not believed; TOTP enrolment, the
  enrolment code and a used code refused (replay), a wrong code refused,
  the next code accepted, a recovery code accepted once; logout ending
  the session; the settings at their defaults; no token or password in
  any response, in the audit trail, or in the container log.
  Four checks failed **in the test, not the server**, for three
  reasons, and were re-checked: a locked account answers with the generic 401 (by design,
  audited `login.locked`), not 429; the run's own 20+ sign-ins from one
  address tripped the per-address limit (429, which is that limit
  working), so the TOTP part re-ran after the window; the recovery-code
  "leak" was the enrolment response that shows the codes once.
- **Outside, over the internet, no client certificate**: 19 checks
  passed (verified HTTPS, headers, every privileged route refused
  without a session, generic login failure, a viewer's sign-in, cookie
  flags, a refused backup, logout). The audit recorded the client's
  public address, not the proxy's. HTTP answers 301 to HTTPS; no HTTP
  login exists.
- **Not run in production**: a real restore (it would write into the
  restore zone the weekly restore test uses; covered by the browser
  test in CI, which checks the restored file on disk), a backup and a
  verify (they write to the repository; covered in CI and by the
  scheduled jobs).
- **Found**: the "Administrators may overwrite existing files" switch
  said overwrites concern "the staging target"; they concern the
  destinations of the restore procedure. Fixed on master, with a test;
  it ships with the next dashboard release. The web tests' viewer
  fixture lacked `restore.preview`, which the server grants every role;
  the fixture now matches the server and the viewer tests check the
  real behaviour (preview yes, real restore no).

### 2026-12-25 — Phases B–F: server, web app, packaging, tests

- **Phase A** (assessment): [ASSESSMENT.md](ASSESSMENT.md). Decisions:
  [ADR-015](../adr/015-dashboard-2-accounts-and-server.md). API
  contract: [API.md](API.md). Threat analysis: [SECURITY.md](SECURITY.md).
- **serve 3.1.0**: `GET /api/v1/apps/<app>/doctor`. Written test first
  (`a_backup_through_the_api_is_a_cli_backup` got 404, then 200).
- **Server** (`crates/vaultline-dashboard`, 2.0.0): accounts, sessions,
  roles, CSRF, throttling, TOTP, audit, the serve client, static files,
  the host `admin` commands. Dependencies added: argon2, rusqlite
  (bundled SQLite), hmac, sha1, sha2, getrandom, clap, chrono, tracing.
  `cargo vet` exemptions recorded for the 27 new crates
  (`supply-chain/config.toml`); `cargo deny` clean. A terminal-password
  crate was tried and dropped: it pulled a second `windows-sys`; the
  hidden prompt is 30 lines of termios / console mode instead.
- **Web app** (`dashboard/web`): React 19, TypeScript, Vite, Tailwind,
  Radix primitives, TanStack Query, Recharts. Written by a subagent from
  the API contract and the recorded fixtures, then reviewed and
  integrated. Defects the integration found and fixed:
  - no handling of `mfa_enrollment_required` (an administrator would
    have met 403 on every page): a dedicated enrollment page that keeps
    the recovery codes on screen until the user moves on;
  - audit outcome `refused` was not shown as a failure.
- **Browser tests** (Playwright, real stack, Edge) found, and the fixes
  closed:
  - **the dialogs' scroll-lock `<style>` was refused by the CSP**.
    Fixed without `unsafe-inline`: the server puts a fresh nonce into
    `index.html` and into that response's `style-src`; the app passes
    it to `get-nonce`, which the dialog library reads;
  - a phone layout scrolled sideways: grid cards lacked `min-w-0`, and
    a table's `sr-only` header escaped its scroll box (made the box
    `relative`);
  - the account menu's `aria-label` did not contain its visible text
    (axe `label-content-name-mismatch`): named by its text instead;
  - a sign-in race in the test itself (it navigated before the session
    was set).
- **Packaging**: `scripts/build-dashboard.sh` (musl binary + web app),
  a new `dashboard/Containerfile` (Alpine pinned by digest, uid 10001,
  `tini`, no nginx), `scripts/ci-dashboard-smoke.sh` rewritten for
  accounts, `dashboard-release.yml` for `dashboard-v*` tags (never
  marked latest). `release.yml` no longer builds the image. The nginx
  image files are removed.

**Local results** (Windows 11, restic 0.20.0, Edge):

| Suite | Result |
|---|---|
| `cargo test -p vaultline-dashboard` | 28 unit + 12 integration passed |
| `cargo test --workspace --no-fail-fast` (`VAULTLINE_TEST_REQUIRE=1`) | 485 passed, 20 ignored (Docker suites), 1 failed: `malicious_symlink_does_not_escape`, which needs the symlink privilege this host lacks (OS error 1314) and refuses to skip under `VAULTLINE_TEST_REQUIRE`; it runs on the CI hosts |
| `cargo clippy --workspace --all-targets -D warnings`, `cargo fmt --check` | clean |
| `cargo vet --locked`, `cargo deny check` | clean |
| `npm run typecheck`, `npm run lint` | clean |
| `npm test` | 163 passed |
| `npm audit` | 0 vulnerabilities |
| `npm run e2e` (Playwright, Edge) | 9 passed |
| image build, Trivy, Docker/Podman smoke | not run locally (no container engine on this host): CI only |
