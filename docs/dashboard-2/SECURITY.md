# Dashboard 2.0 — security model and threat analysis

Scope: `vaultline-dashboard` (crate `crates/vaultline-dashboard`), the
web app it serves (`dashboard/web`), and its use of `vaultline serve`.
Decisions are in [ADR-015](../adr/015-dashboard-2-accounts-and-server.md);
`vaultline serve`'s own model is in [security.md](../security.md#the-local-api-and-the-dashboard-adr-014).

## Assets

| Asset | Where | Why it matters |
|---|---|---|
| serve's API token | a read-only file the dashboard reads; its process memory | root-level: backups, verifications, restores as serve's user |
| account passwords | Argon2id hashes in `dashboard.db` | sign-in |
| TOTP secrets, recovery codes | `dashboard.db` (codes as SHA-256) | the second factor |
| sessions | the browser's cookie; SHA-256 in `dashboard.db` | an authenticated identity |
| restore authority | the dashboard's role and confirmation gates | a restore writes files on the host |
| the audit log | `dashboard.db` | accountability |

## Trust boundaries

1. **Browser ↔ reverse proxy**: the internet. TLS is the proxy's.
2. **Proxy ↔ dashboard**: a container network. Only `--trusted-proxy`
   addresses are believed about the client address and the scheme.
3. **Dashboard ↔ serve**: a private network or loopback, plain HTTP,
   serve's bearer token.
4. **Host administrator ↔ dashboard**: `vaultline-dashboard admin …`
   through `docker exec` or a shell; whoever can run it owns the
   dashboard (as whoever can read the token owns serve).

## Threats and defenses

| # | Threat | Defense | Tested by |
|---|---|---|---|
| T1 | The browser, or a script in it, obtains serve's token | The token is read from a file by the server and sent only to serve. No route returns it; operation records lose their `args` for non-administrators and never carry the token; the log never holds headers | `tests/api.rs` `no_secret_reaches_responses_logs_or_the_audit_trail`; CI smoke greps every response and the container log |
| T2 | An unauthenticated request reaches a Vaultline operation | Every `/api/` route but `meta`, `auth/login`, `auth/mfa`, `auth/logout` needs a valid session; the backend client exists only behind it | `every_protected_route_needs_a_session_and_roles_are_enforced_by_the_server` (walks the route table) |
| T3 | A user exceeds their role | Permissions are computed on the server from the role and the settings on every request (`permissions()`); the page's hiding is cosmetic | the same test, per role; restore and overwrite gates in `backups_verifications_and_restores_run_through_the_dashboard_with_the_restore_gates` |
| T4 | Password guessing, credential stuffing | 20 attempts per client address per 10 minutes; per account, after 5 failures a wait of 2^(n−4) s up to 15 min; a generic message and a dummy Argon2id verification for unknown users; at most 2 hashes at once (CPU exhaustion) | `wrong_credentials_get_one_generic_answer_then_a_lockout` |
| T5 | Weak or reused passwords | 12–256 characters, not the user name, not in the common list, at least 5 distinct characters; temporary passwords must be changed before anything else | unit tests in `crypto.rs`; `temporary_passwords_must_be_changed_and_changing_one_ends_other_sessions` |
| T6 | Password database theft | Argon2id, 19 MiB, t=2, p=1, a 16-byte random salt per hash; no plaintext anywhere | `no_secret_reaches_…` checks the stored hashes are `$argon2id$` and no password is in the file |
| T7 | Session theft or fixation | 256-bit random token; cookie `__Host-` prefixed, `Secure`, `HttpOnly`, `SameSite=Strict`; stored as SHA-256; a new session at each sign-in, the presented one dropped; idle and absolute expiry; revocation by the user, an administrator or the host; password change ends other sessions | `bootstrap_then_login_sets_a_strict_cookie_and_logout_ends_it`, `sessions_expire_when_idle_or_old_and_survive_a_restart` |
| T8 | CSRF | A per-session CSRF token in `X-CSRF-Token` on every state change (logout included), plus `Origin` and `Sec-Fetch-Site` same-origin checks; `SameSite=Strict`; no CORS headers | `csrf_origin_host_and_scheme_are_enforced` |
| T9 | DNS rebinding, host confusion | A Host allowlist; any other Host gets 421 before routing | the same test; `server.rs` unit tests |
| T10 | Client address or scheme spoofing | `X-Forwarded-For` / `-Proto` are read only from `--trusted-proxy` peers, using the rightmost untrusted address; without a trusted proxy the peer address is used | `behind_a_proxy_only_https_counts_and_forwarded_addresses_are_trusted_only_from_it`; `server.rs` unit tests |
| T11 | Plain-HTTP sign-in | Every API request must arrive over HTTPS (trusted `X-Forwarded-Proto: https`), loopback clients excepted; 403 `https-required` otherwise. The cookie is `Secure` | `behind_a_proxy_only_https_counts_…` |
| T12 | MFA bypass or replay | TOTP checked on the server; the password step yields a 5-minute pending session that can do nothing else; a code is accepted once (the last used step is stored); recovery codes are single-use and hashed; `require_mfa_for_admins` limits an unenrolled administrator to enrollment | `totp_mfa_enrolls_challenges_refuses_replays_and_takes_recovery_codes_once` |
| T13 | XSS | React renders text only (no `dangerouslySetInnerHTML`); CSP `default-src 'self'`, no inline script, `frame-ancestors 'none'`; `X-Content-Type-Options: nosniff`; static files are served with their types | `csrf_origin_host_and_scheme_are_enforced` (headers); the Playwright run checks the page for CSP violations |
| T14 | Clickjacking | `X-Frame-Options: DENY`, `frame-ancestors 'none'` | header test |
| T15 | Path traversal in static files | Only plain path segments: hidden names (so `..`), backslashes and colons are refused, `%` is refused by the parser, and the resolved file must stay inside the canonical web directory; a path without an extension falls back to `index.html` | `the_web_app_is_served_with_its_routes_and_nothing_else`; `server.rs` `static_files_stay_inside_the_web_directory` |
| T16 | A destructive restore by mistake or by a stolen session | Restores stage into `--restore-staging/<app>`; destinations come only from the Vaultline configuration; a preview step; the application's name typed as confirmation; the password re-entered within 5 minutes; overwrite only for administrators and only with `admin_can_overwrite`; the CLI's own refusals still apply | `operations_go_through_serve_with_their_gates` |
| T17 | Request smuggling, oversized requests, slow clients | The shared parser of `vaultline-core::http` (one Host header, no `Transfer-Encoding`, no `%` in targets, bounded head); JSON bodies at most 64 KiB; at most 64 connections; timeouts | `vaultline-core` parser unit, mutation and fuzz tests |
| T18 | Secrets in logs or the audit trail | Log lines hold method, path without query, status and time only; audit entries hold event, outcome, user, address and non-secret details | `no_secret_…` reads the log and the audit table |
| T19 | Loss of the last administrator | The last active administrator cannot be disabled or demoted, in the page or on the host; administrators cannot demote or disable themselves; the host can reset a password or MFA, enable an account or end sessions | `every_protected_route_…`, `the_database_checks_backs_up_and_lists_from_the_host` |
| T20 | A dashboard failure disturbs backups | The dashboard has no scheduler and no write access to Vaultline's files; timers run backups without it; serve's failure is shown as 502, not as success | `backups_verifications_and_restores_…` (serve stopped and restarted mid-test) |
| T21 | Incompatible serve | The API major version is checked; anything but 1 is refused and shown | `backend.rs` unit tests |

## Residual risks

- Whoever can run `vaultline-dashboard admin` on the host, or read
  serve's token file, has full control. That is the host's root boundary.
- The dashboard trusts its reverse proxy for TLS and for the scheme.
  A wrong `--trusted-proxy` (too wide) lets a peer on that network
  claim any client address; keep it to the proxy's network.
- Rate limits are per process and kept in memory; a restart resets them.
- Notifications are not delivered outside the page.
- No WebAuthn or single sign-on in 2.0.

## Reporting

See [SECURITY.md](../../SECURITY.md) at the repository root.
