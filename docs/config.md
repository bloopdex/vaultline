# Configuration reference — `vaultline.yml`

One file declares **one application** (the Application Recovery Definition,
ADR-003). The configuration format is **YAML** (ADR-010).

## Format

- Since **v2.0.0** the configuration format is YAML — `vaultline.yml`.
  The v1 TOML format was removed without a migration command (the v1.0.0
  release predates v2 by days and had no users; ADR-010 records the
  decision). A `.toml` file at a configuration path is refused with a
  named error pointing here.
- The state file (`$VAULTLINE_STATE_DIR/state.json`) is a separate JSON
  document and was never part of the configuration format.
- Parsing is strict: unknown fields are rejected (with the parser's
  line/column span), **duplicate keys are rejected** (YAML's default of
  silently keeping the last is disabled — the same strictness the v1 TOML
  format had), and every semantic failure is reported at once.
- The file may not exceed 10 MiB (the hardening limit, enforced before
  parsing by every command).
- **Versions.** A file starting with `version: 2` is the Vaultline 3
  format, with named [policies](policies.md). A file with no `version`
  (or `version: 1`) is the 2.x format: Vaultline 3 reads it unchanged,
  as one policy named `default`, and prints a warning on every run that
  names `vaultline config migrate`. See [Versions](#versions) below.

The annotated example (a full-shape definition; `vaultline init` writes
a smaller template with the same rules — the template is re-validated at
write time):

```yaml
version: 2                       # the format; absent means version 1 (2.x)
application:
  name: "thornwa"                # the application-name rule, below
  description: "What this application is"

  # --- sources -----------------------------------------------------------
  sources:
    files:
      - name: uploads            # unique among all sources
        paths: ["/srv/thornwa/uploads"]
        # policy: nightly        # optional: the policy (default_policy otherwise)
        excludes: ["**/*.tmp"]       # relative patterns apply under
                                     # THIS source's paths only
        # quiesce: { command: sync, args: [], timeout: 10m }
        #                          # optional, shell-free argv; timeout
        #                          # defaults to 10m (docs/execution.md)
    git:
      - name: code
        remote: "https://example.com/thornwa.git"
        reference: main
        capture: mirror          # mirror | reference
    config_refs:
      - name: env                # recorded, NEVER copied
        path: /srv/thornwa/.env
        note: "secrets — reference only"

  # --- databases ---------------------------------------------------------
  databases:
    - name: main                 # unique among databases
      kind: postgresql           # postgresql | mysql | mariadb | sqlite
      url_env: THORNWA_DATABASE_URL   # the env var holding the connection string
      consistency:
        logical:
          format: custom         # custom (-Fc) | sql
      # timeout: 1h              # optional limit for the dump (none by
      #                          # default; docs/execution.md)
  # sqlite databases use `path: /srv/app/app.db` instead of `url_env`
  # and require `format: sql` (the backup API produces plain SQL).

  # --- volumes -----------------------------------------------------------
  volumes:
    - name: thornwa_pgdata
      capture: direct            # direct | sidecar | pause-first
      # container: app           # pause-first only: the writer to pause
      # image: alpine:3.20       # sidecar only: the capture container,
      #                          # also used by the restore containers
      #                          # (defaults to `alpine`; pin it on
      #                          # air-gapped hosts)

  # capture semantics:
  #   direct       capture the volume's path (host path or docker mountpoint)
  #   sidecar      copy it out through a read-only sidecar container
  #                (works where the host cannot reach docker mountpoints,
  #                e.g. Docker Desktop; the image is pulled on first use)
  #   pause-first  pause `container` first, capture directly, ALWAYS unpause
  #                (a stopped writer is already quiescent - it proceeds with
  #                a note)

  # --- storage (ADR-004) -------------------------------------------------
  storage:
    kind: local                  # local | s3 | sftp | ftp
    path: /var/backups/thornwa   # local only
    password_env: RESTIC_PASSWORD_THORNWA   # never a literal
    # repository: thornwa        # defaults to the application name

  # s3 fields:  endpoint, bucket, region (optional), access_key_env,
  #             secret_key_env — every credential field names an
  #             ENVIRONMENT VARIABLE, never a literal: region names the
  #             variable whose value is exported as AWS_DEFAULT_REGION
  #             (write `region: AWS_REGION_ENV`, not a literal value)
  # sftp fields: host, port, user, path (remote directory),
  #              key_file (optional), known_hosts (optional)
  #   key_file:     the private key for authentication (instead of the
  #                 agent / ~/.ssh/config). Must be unencrypted; for a
  #                 passphrase-protected key, load it into ssh-agent and
  #                 omit key_file
  #   known_hosts:  the known-hosts file restic verifies the server key
  #                 against (replaces the user's ~/.ssh/known_hosts). When
  #                 declared it is AUTHORITATIVE: an unknown or changed
  #                 host key always fails (StrictHostKeyChecking=yes, which
  #                 overrides ~/.ssh/config), and the file is never
  #                 appended to
  #   Both are passed to the native ssh client through restic's own argv
  #   pipeline (no shell anywhere); paths must not contain quote or
  #   newline characters, and must exist as files at backup time.
  #   Every sftp target also gets ConnectTimeout=30 and keepalives
  #   (ServerAliveInterval=15, ServerAliveCountMax=4): an unresponsive
  #   server fails within about a minute.
  #   Password authentication is not supported (use a key — ADR-011).
  # ftp fields:  host, port, user, ftp_password_env, path, tls (ADR-011)
  #   kind: ftp
  #   host: ftp.example.com
  #   port: 21                     # usually 21; 990 for implicit FTPS
  #   user: backup
  #   ftp_password_env: FTP_PASSWORD_THORNWA   # the FTP login password (env var)
  #   path: backups                # remote directory holding repositories
  #                                # (relative to the login directory, or
  #                                # absolute with a leading /)
  #   tls: explicit                # REQUIRED: explicit | implicit | none
  #   tls:  explicit = FTPS via AUTH TLS; implicit = FTPS on a TLS-only
  #         port; none = PLAINTEXT — the FTP password and all traffic are
  #         unencrypted (warns at validate and on every run). The server
  #         certificate is always verified; there is no option to skip it.
  #   Needs the rclone binary (PATH or VAULTLINE_RCLONE_BIN). Passive
  #   mode only. key_file/known_hosts are rejected on ftp (SSH-only).

  # --- policies (docs/policies.md) ----------------------------------------
  # default_policy: nightly      # optional: defaults to the first policy
  policies:
    - name: nightly              # the application-name rule; unique
      # schedule: "30 2 * * *"   # backup schedule: 5-field cron
      #                            (minute hour day-of-month month day-of-week)
      retention:
        keep_last: 14            # at least one count must be non-zero
        keep_daily: 7
        keep_weekly: 4
        keep_monthly: 6
        keep_yearly: 1
      verification:              # ADR-003
        level: 3                 # 1..=6, the levels L1..L6
        # schedule: "0 3 * * 1"  # verification schedule: 5-field cron
        # app_checks:            # executable checks (ADR-006)
        #   - name: pg-integrity
        #     command: psql      # shell-free argv — never a shell string
        #     args: ["-c", "SELECT 1"]
        #     timeout: 10m       # the default
      # --- execution (docs/execution.md) — all optional ---
      # timeout: 2h              # limit for the restic backup (none by default)
      # retry:                   # transient failures only (lock-busy)
      #   attempts: 3            # 1..=10; default 1 (no retry)
      #   backoff: 30s           # first wait, doubled each time; default 30s
      # hooks:                   # argv only, no shell; secrets removed
      #   pre:                   # before the backup
      #     - command: ["/usr/local/bin/maintenance-mode", "on"]
      #       timeout: 1m        # default 10m
      #       on_failure: abort  # abort (default: the backup does not run)
      #                          # | continue
      #   post:                  # after it; never changes its result
      #     - command: ["/usr/local/bin/notify"]
    # - name: hourly             # a second policy; components join it
    #   schedule: "0 * * * *"    # with `policy: hourly`
    #   retention: { keep_last: 48 }
    #   verification: { level: 2 }

  # rehearsal:                   # REQUIRED when level = 6 (the L6
  #   target: /srv/rehearsal     # recovery rehearsal's scratch root)

  # --- the ordered restore procedure --------------------------------------
  restore:
    steps:
      - restore_files: { source: uploads, target: "/srv/thornwa/uploads" }
      - restore_database: { database: main, target_database: thornwa }
      - restore_volume: { volume: thornwa_pgdata }
      - wait_healthy: { url: "http://localhost:3000/health" }  # http:// only

    # --- cross-platform restore (ADR-008) ---------------------------------
    # path_map:                  # declared (production) target prefixes
    #   - from: /srv             # translated to THIS host's layout;
    #     to: C:/srv             # longest prefix wins, whole path
    #                            # components only (/srv/app never
    #                            # matches /srv/application)
```

In a version 1 file, `schedule`, `retention` and `verification` sit
directly under `application` (the 2.x layout); `policies`,
`default_policy` and component `policy:` fields are refused there.

## Versions

| `version` | Format | Read by |
|---|---|---|
| absent or `1` | 2.x: `schedule`, `retention`, `verification` under `application` | 2.x and 3.x (3.x reads it as one policy, `default`, and warns) |
| `2` | 3.0: named `policies` | 3.x only. 2.x refuses it (`version` is an unknown field there) |
| `3` or higher | not defined | refused, naming the version |

- Version 1 is read throughout 3.x. Removing it is a 4.0 decision.
- `vaultline config migrate --config <file>` converts a version 1 file.
  It previews by default (the document and a line diff, nothing
  written), `--check` exits 0 when the conversion is lossless and 2
  otherwise, and `--write` keeps the original as `<file>.v1.bak` and
  replaces the file atomically. The converted document is generated,
  so **comments are not carried over**. See the
  [migration guide](migration-3.0.md).
- `vaultline init` writes version 2.

## Secrets

The value of a secret never appears in the file. Each secret takes
exactly one source: `<name>_env` (an environment variable),
`<name>_credential` (a systemd credential), `<name>_file` (an
owner-only file) or `<name>_command` (a command's output). Two sources
for one secret are a validation error. The examples below use `_env`;
[credentials.md](credentials.md) describes all four.

- `storage.password_env` (required, every backend) — the restic
  repository password.
- `storage.access_key_env` / `secret_key_env` (s3) — exported as
  `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` for restic.
- `storage.region` (s3, optional) — the variable whose value is exported
  as `AWS_DEFAULT_REGION`.
- `storage.ftp_password_env` (ftp) — the FTP login password. Vaultline
  converts it to rclone's obscured form through `rclone obscure -` on
  stdin (never argv) and hands it to rclone as `RCLONE_FTP_PASS` on the
  child process only. The obscured form is reversible encoding, not
  protection; it is never logged.
- `databases[].url_env` (server databases) — the connection string. In
  the URI form, percent-encode reserved characters in the user name and
  password (`p@ss` → `p%40ss`), as libpq expects; Vaultline decodes them
  (since 2.0.2; a `%` not followed by two hex digits stays literal).

Validation forbids literal credentials (`must name the environment
variable … (never a literal)`); the generated templates carry env-var
names only. Export the variables before running any command — Vaultline
fails with a named error (exit 6) when one is unset. The region is
always an environment variable.

## YAML quoting pitfalls

The parser is strict YAML 1.2 (noyalib). The rules that most often
surprise a configuration author, each pinned by a test:

- **Boolean-looking words**: only `true`/`false` (and case variants)
  resolve to booleans — `yes`, `no`, `on`, `off` are ordinary strings
  (YAML 1.2, not the legacy 1.1 rules). A *string* field holding the word
  `true` must be quoted: `name: "true"`.
- **Backslash paths**: double-quoted strings interpret escapes and reject
  unknown ones — `"C:\srv"` is a parse error. Write Windows paths
  single-quoted (`'C:\srv'`) or with forward slashes (`C:/srv`).
- **Indentation**: spaces only — a tab in indentation is a parse error.
- **One document**: the file must be exactly one YAML document
  (a second `---` is rejected).
- **Duplicate keys** are rejected (see Format, above) — the last-wins
  YAML default would silently hide a typo'd duplicate block.
- **Flow collections**: `{ a: b }` and `[x, y]` work anywhere a block
  form would; a scalar starting with `{` or `[` must be quoted.

## The application-name rule

1–63 characters, lowercase alphanumerics and dashes, starting and ending
with an alphanumeric (`thornwa`, `thorn-wa2`; not `Thornwa`, `-thornwa`,
`thornwa-`, `thorn_wa`).

## Validation rules (all applied; all reported)

- at least one capture target exists (sources, databases, or volumes)
- source names unique across all source kinds; database names unique;
  volume names unique (their identity is the name); every name
  non-empty
- `files.paths` non-empty, every path non-empty; git `remote`/`reference`
  non-empty; `config_refs.path` non-empty
- server databases require `url_env` (and reject `path`); SQLite requires
  `path` (and rejects `url_env`); SQLite rejects `format = "custom"`
- storage: a password source required for every kind (exactly one of
  `password_env`, `_credential`, `_file`, `_command`; the same rule for
  every other secret); per-kind required
  fields (local: `path`; s3: `endpoint`, `bucket`, `access_key_env`,
  `secret_key_env`; sftp: `host`, `user`, `path` (the remote repository
  directory), `port` 1–65535; ftp: `host`, `user`, `path`,
  `ftp_password_env`, `port` 1–65535, and `tls` — no default); sftp
  `key_file`/`known_hosts` must not contain quote or newline characters
  (restic's sftp.args tokenizer cannot represent them); sftp and ftp
  `host` must be a plain host name or address (no leading `-`, whitespace,
  control characters, `@`, `/`, or quotes — a leading `-` would reach
  ssh as an option); ftp `user`/`path` reject double quotes and control
  characters; `key_file`/`known_hosts` are rejected on ftp and
  `tls`/`ftp_password_env` on every other kind (a field that would do
  nothing is never silently ignored)
- volumes: `capture = "pause-first"` requires `container` (and rejects
  it otherwise); `capture = "sidecar"` alone accepts `image` (rejected
  otherwise; the default is `alpine`)
- version: absent, `1` or `2`; anything newer is refused, naming the
  version
- version 2: at least one policy; policy names follow the
  application-name rule and are unique; `default_policy`, when given,
  names a declared policy; every component `policy:` names a declared
  policy; every policy has at least one source, database or volume;
  `schedule`, `retention` and `verification` directly under
  `application` are refused
- version 1: `retention` and `verification` are required; `policies`,
  `default_policy` and component `policy:` are refused, naming
  `version: 2`
- retention (per policy): at least one keep count non-zero (an all-zero
  policy would delete everything on the first prune)
- verification level 1–6 (per policy; errors name the policy's path,
  such as `application.policies[1].verification.level`)
- schedules: each policy's `schedule` and `verification.schedule` (in
  version 1, `application.schedule` and
  `application.verification.schedule`) are 5-field cron expressions (minute hour day-of-month month
  day-of-week). Rejected: a different field count, invalid syntax, and
  both day fields restricted at once — the evaluation semantics differ
  between cron implementations (the engine ANDs them; systemd timers OR
  them), so the same definition could fire at different times (ADR-005).
  Day-of-week uses standard cron numbering: `0` and `7` are Sunday, `1`
  is Monday … `6` is Saturday (names `sun`–`sat` work too), so `1-5` is
  Monday to Friday. Before 2.0.1 numbers were read Quartz-style
  (`1` = Sunday) — re-check numeric weekdays written for an older
  version. **Every schedule is in UTC**: `schedule run` evaluates in
  UTC and the generated timers carry `OnCalendar=… UTC`, whatever the
  host's local zone
- app checks: unique names, non-empty `command` (args are argv)
- durations (`timeout` on a policy, hook, quiesce command, database or
  app check; `retry.backoff`): a whole number above zero followed by
  `s`, `m` or `h`. A bare number is refused when the file is parsed
- retry (per policy): `attempts` 1–10
- hooks (per policy): `command` non-empty, its first element a program
- L6 requires `application.rehearsal.target` (non-empty)
- restore: every step's referenced source/database/volume must exist in
  the definition; `restore_files` targets, `restore_database` targets
  (SQLite), and `wait_healthy` URLs non-empty; path-map halves
  non-empty with unique `from` prefixes. A `wait_healthy` URL must be
  plain `http://`: there is no TLS client, so an `https://` URL is a
  validation warning and the restore refuses it (before 2.0.2 it was
  probed as plain HTTP on port 80, a different endpoint)
- s3: a plain `http://` endpoint is accepted with a warning (requests
  and the access key id travel unencrypted; contents stay
  restic-encrypted)
- volumes: `pause-first` requires `container` (the writer to pause);
  `container` with any other capture is rejected (a meaningless field
  is never silently ignored)
- path map entries: non-empty `from` and `to`, unique `from`
  prefixes (duplicates would make the tie-break order-dependent)
- the configuration file may not exceed 10 MiB (the hardening limit)
- every restore-step reference resolves to a declared source / database /
  volume name
- warnings (non-blocking): ftp with `tls: none` (plaintext — also logged
  on every run); relative source paths (they resolve on the
  target host, not locally); a schedule the cron engine accepts but
  OnCalendar cannot express (`vaultline timer generate` will refuse it —
  `vaultline schedule run` still works)
