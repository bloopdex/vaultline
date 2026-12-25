# Dashboard 2.0 server API

The API of `vaultline-dashboard` (ADR-015), used by its web app. It is
not `vaultline serve`'s API: the browser never talks to `serve`.

## Conventions

- JSON in and out, under `/api/`. Every response has
  `Cache-Control: no-store`.
- **Errors:** an HTTP status and
  `{"error": {"code": "<kebab-case>", "message": "<text for people>"}}`.
  Codes used:
  - 400 `invalid` (also 413 for a body over 64 KiB);
  - 401 `unauthenticated`, `reauth-failed`;
  - 403 `forbidden`, `csrf`, `https-required`, `reauth-required`,
    `password-change-required`, `mfa-enrollment-required`;
  - 404 `not-found`, 405 `method`;
  - 409 `conflict`, `restore-disabled`;
  - 421 `misdirected` (a Host not in `--public-host`);
  - 429 `rate-limited`;
  - 500 `internal`, 501 `unsupported`;
  - 502 `backend-unavailable`, `backend-auth`, `backend-error`,
    `backend-incompatible`;
  - 503 `busy` (too many connections).
- **HTTPS:** every `/api/` request must have come over HTTPS through a
  `--trusted-proxy` (`X-Forwarded-Proto: https`), or from loopback
  with no proxy; otherwise 403 `https-required`.
- **Session:** the cookie `__Host-vaultline_session`. Every method other
  than `GET` needs the header `X-CSRF-Token: <csrf_token>` from
  `GET /api/session` or the login response.
- **Backend pass-through:** where noted, the body is `serve`'s JSON
  document unchanged (see `docs/json.md`, `docs/health.md`), except that
  operation records lose `args` for callers who are not administrators.
- Times are RFC 3339 UTC strings.

## Public

| Route | Response |
|---|---|
| `GET /api/meta` | `{"product": "Vaultline Dashboard", "version": "2.0.0", "setup_required": bool}`. `setup_required` is true while no active administrator exists. |
| `POST /api/auth/login` `{"username", "password"}` | 200 `{"session": Session}`, or 200 `{"mfa_required": true}` with a pending cookie, or 401 `unauthenticated` with the message "Incorrect username or password.", or 429. |
| `POST /api/auth/mfa` `{"code"}` | completes a pending login: 200 `{"session": Session}`; a recovery code is accepted in place of a TOTP code. |

The login routes need no CSRF token but refuse a cross-site `Origin`.

## The signed-in user

```json
Session = {
  "user": {"id": 1, "username": "amina", "display_name": "Amina", "role": "admin|operator|viewer",
           "mfa_enabled": false, "must_change_password": false, "last_login_at": "…"},
  "csrf_token": "…",
  "expires_at": "…", "idle_timeout_seconds": 1800,
  "permissions": ["view", "config.read", "restore.preview", "backup.run", "verify.run",
                  "operation.cancel", "restore.run", "restore.overwrite", "users.manage",
                  "settings.manage", "audit.read"],
  "reauth_until": null,
  "mfa_enrollment_required": false
}
```

| Route | Notes |
|---|---|
| `GET /api/session` | `Session`, or 401. Also refreshes the idle timer. |

With `mfa_enrollment_required` (an administrator without TOTP while
`require_mfa_for_admins` is on), only session, logout, password and
`account/mfa/*` routes work; the rest get 403 `mfa-enrollment-required`.
| `POST /api/auth/logout` | 204; the session is deleted. |
| `POST /api/auth/reauth` `{"password"}` or `{"code"}` | `{"reauth_until": "…"}` (5 minutes). Needed before a real restore. |
| `POST /api/account/password` `{"current_password", "new_password"}` | 204; other sessions of the user are revoked. With `must_change_password`, this is the only route that works besides session, logout and meta. |
| `GET /api/account/sessions` | `{"sessions": [SessionInfo]}` for the caller. |
| `DELETE /api/account/sessions/<id>` | 204 |
| `POST /api/account/mfa/setup` | `{"secret": "BASE32", "otpauth_uri": "otpauth://totp/…"}`; not active until enabled. |
| `POST /api/account/mfa/enable` `{"code"}` | `{"recovery_codes": ["xxxxx-xxxxx", …]}` (10, shown once). |
| `POST /api/account/mfa/disable` `{"password"}` | 204 |
| `GET /api/account/preferences` / `PUT` `{"theme": "system|light|dark", "density": "comfortable|compact", "default_app": "…"|null}` | the stored preferences. |

`SessionInfo = {"id": "<public id>", "created_at", "last_seen_at", "expires_at", "ip", "user_agent", "current": bool, "username"?}`

## Administration (`users.manage`, `settings.manage`, `audit.read`)

| Route | Notes |
|---|---|
| `GET /api/users` | `{"users": [User]}` with `active`, `created_at`, `last_login_at`, `failed_logins`, `locked_until`. |
| `POST /api/users` `{"username", "display_name", "role", "temporary_password"}` | 201 `User`; the user must change the password at first login. |
| `PATCH /api/users/<id>` `{"display_name"?, "role"?, "active"?}` | `User`. An administrator cannot demote or disable the last active administrator, nor themselves. Disabling revokes the sessions. |
| `POST /api/users/<id>/password` `{"temporary_password"}` | 204; revokes the user's sessions; must change at next login. |
| `POST /api/users/<id>/mfa/reset` | 204 |
| `GET /api/sessions` | every active session (`SessionInfo` with `username`). |
| `DELETE /api/sessions/<id>` | 204 |
| `GET /api/audit?limit=&before=&event=&username=` | `{"events": [{"id", "at", "event", "outcome", "username", "ip", "target", "detail"}], "next_before": id|null}` |
| `GET /api/settings` / `PUT` | `Settings` (below). |

```json
Settings = {"session_idle_minutes": 30, "session_max_hours": 12,
            "operator_can_restore": true, "admin_can_overwrite": false,
            "require_mfa_for_admins": false}
```

Bounds: idle 5–240 minutes, maximum 1–72 hours.

## Vaultline (through `serve`)

| Route | Permission | Response |
|---|---|---|
| `GET /api/system` | `view` | `{"dashboard": {"version"}, "backend": {"reachable", "api", "vaultline", "compatible", "features": {"doctor": bool}, "error"}, "restore_staging": bool}` |
| `GET /api/apps` | `view` | `{"apps": [{"name"}]}` |
| `GET /api/apps/<app>/status` | `view` | pass-through (`vaultline.status/1`) |
| `GET /api/apps/<app>/history?limit=&kind=` | `view` | pass-through (`vaultline.history/1`) |
| `GET /api/apps/<app>/snapshots` | `view` | pass-through (`vaultline.backup-list/1`) |
| `GET /api/apps/<app>/retention` | `view` | pass-through (`vaultline.backup-prune/1`, preview only) |
| `GET /api/apps/<app>/config` | `config.read` | pass-through, without `path` for operators |
| `GET /api/apps/<app>/doctor` | `view` | pass-through (`vaultline.doctor/1`); 501 `unsupported` with `serve` 3.0 |
| `POST /api/apps/<app>/operations` | see below | the operation record (pass-through) plus `"started_by"` |
| `GET /api/operations` | `view` | `{"operations": [Op]}`, each with `"started_by"` when the dashboard started it |
| `GET /api/operations/<id>` | `view` | `Op` |
| `POST /api/operations/<id>/cancel` | `operation.cancel` | `Op` |
| `GET /api/notifications` | `view` | `{"notifications": [Notification], "unread": n}` |
| `POST /api/notifications/read` `{"keys": [...]}` or `{"all": true}` | `view` | 204 |

Operation request: `{"kind": "backup"|"verify"|"restore-preview"|"restore", "snapshot"?, "policy"?, "source"?, "include"?: [], "overwrite"?: "never"|"if-newer"|"always", "verify"?: bool, "confirm"?: "<app name>"}`.

- `backup`: `backup.run`. `verify`: `verify.run`.
- `restore-preview`: `restore.preview`.
- `restore`: `restore.run`, a valid `reauth_until`, and `confirm` equal to
  the application's name; `overwrite` other than `never` also needs
  `restore.overwrite` (and sends `yes` to `serve`).
- The staging target is the server's `--restore-staging` directory
  joined with the application name. It only holds restic's staging
  copy: files are written to the destinations of the application's
  `restore:` procedure, which the preview lists. Without that option,
  restores and previews are refused (409 `restore-disabled`).

`Notification = {"key", "severity": "critical|warning|info", "title", "detail", "app", "op"?, "at", "read": bool}`,
derived from each application's health reasons and its failed,
partial or interrupted operations of the last 30 days. Notifications
are shown in the dashboard only; nothing is sent elsewhere.
