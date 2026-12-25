# Dashboard 2.0 — implementation log

Newest first. Results are what ran, where it ran; a skipped test is
reported as skipped.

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
