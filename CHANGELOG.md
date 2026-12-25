# Changelog

Vaultline Dashboard has its own changelog section in its release notes
([docs/release/dashboard-2.0.0.md](docs/release/dashboard-2.0.0.md)).

## 3.1.0 — 2026-12-25

A minor release for Vaultline Dashboard 2.0:
[docs/release/3.1.0.md](docs/release/3.1.0.md). No configuration,
state, history or CLI change.

### Added
- **`GET /api/v1/apps/<app>/doctor`** in `vaultline serve`: the
  `vaultline doctor --json` document, read-only, like the other reads.
  The dashboard's Diagnostics page uses it.

### Changed
- **The dashboard image is no longer built by a `v*` release.** It is
  now Vaultline Dashboard, released on its own (`dashboard-v*` tags,
  ADR-015). The 3.0.x images stay on GHCR.

## 3.0.1 — 2026-12-25

A patch release: [docs/release/3.0.1.md](docs/release/3.0.1.md). No
configuration, state or JSON change.

### Fixed
- **Restores keep owners and directory modes.** Since 2.0.1 both
  restore paths (`restore --from-engine` and the plan-based
  `restore`) promote from a staging directory, and promotion
  recreated every directory as the restoring user with the umask, and
  every file without its owner. A root restore therefore brought
  service files back owned by root and directories `0700` under
  `umask 077`: found on a production host, where a restored MySQL init
  directory was unreadable to MySQL and a restored secret to the app.
  New files and directories now get the owner and mode the snapshot
  recorded, as restic does. The snapshots were never affected.
  Affected: 2.0.1, 2.0.2, 2.0.3, 3.0.0.

## 3.0.0 — 2026-12-25

The first 3.0 release. Release notes:
[docs/release/3.0.0.md](docs/release/3.0.0.md); upgrading:
[docs/migration-3.0.md](docs/migration-3.0.md). The design is in
`docs/3.0/`. The 2.0.x line continues on `release/2.0.x`.

### Breaking
- **restic 0.17.1 or newer is required.** An older restic is refused
  with exit 8, naming the upgrade path. Ubuntu 24.04's package (0.16.4)
  is too old. Vaultline 2.0.x keeps supporting it.
- **New exit codes** ([docs/exit-codes.md](docs/exit-codes.md)):
  - 3 for an incomplete backup;
  - 4 for a failed verification (L3–L6, and app checks);
  - 5 when a lock is held;
  - 6 for a missing or rejected credential;
  - 7 for a missing repository;
  - 8 for a missing or old restic.

  Scripts testing `== 1` or `== 2` need updating. A non-zero test is
  unaffected.
- **`--json` prints exactly one document**, with `schema`, `outcome` and
  `exit_code`, and `category`/`message` on failure. `backup list --json`
  now prints `{"snapshots": [...]}`. `schedule run --json` now prints one
  document, and its progress lines go to stderr.
- **`vaultline init` writes a version 2 configuration**, which 2.x
  cannot read. Version 1 files keep working
  ([docs/config.md](docs/config.md#versions)).
- **The state file is version 2**, which 2.x refuses. The first write
  keeps the 2.x file as `state.json.v1.bak`
  ([docs/migration-3.0.md](docs/migration-3.0.md#4-the-state-file)).
  `vaultline version` reports `state schema: v2`.

### Added
- **The repository describes itself** ([docs/manifest-format.md](docs/manifest-format.md)).
  - Every snapshot carries a redacted manifest
    (`.vaultline/manifest.json`) and the tags `vaultline`,
    `vl-format=1`, `vl-app=`, `vl-id=`, `vl-policy=` and
    `vl-manifest=`.
  - After each backup the manifest is read back. A manifest that cannot
    be read back makes the backup exit 3, with the category
    `manifest-unverified`.
- **`vaultline state rebuild`** reconstructs the state from the
  repository alone. It reports orphaned, corrupt, unsupported, gone and
  legacy snapshots, and never deletes anything.
- `backup run` adopts a snapshot that an interrupted run left
  unrecorded.
- **Configuration version 2 and named policies**
  ([docs/policies.md](docs/policies.md)). A policy holds a schedule,
  retention and verification; sources, databases and volumes join one
  with `policy:`. Each policy is its own snapshot, its own retention
  plan, its own schedule and its own systemd timers. `--policy` on
  `backup run`, `backup verify`, `backup inspect` and `restore`. A
  failed policy group makes the run partial (exit 3).
- **Operation history** ([docs/history-format.md](docs/history-format.md)).
  Backup, verify, prune, restore, unlock and rebuild each record a
  `started` and a `finished` line in
  `<state_dir>/history/<app>.jsonl`, with the outcome, exit code,
  redacted message, snapshot ids and the verification level reached.
  Torn and malformed lines are skipped and repaired, an operation a
  crash left open is closed as interrupted, and the file rotates at
  2000 lines or 4 MiB. A 2.x state is seeded into it once.
- **`vaultline history`** lists the operations, newest first, telling
  `running` from `interrupted (unclosed)` by the state lock, which now
  names the operation it is recording. A successful operation whose
  history cannot be written exits 3 (`history-io`).
- **Bounded execution** ([docs/execution.md](docs/execution.md)).
  - Every program Vaultline starts runs through one helper: a time
    limit, SIGTERM, a grace period (30 s,
    `VAULTLINE_STOP_GRACE_SECONDS`), then kill. A limit reached exits 9
    (`timeout`).
  - SIGTERM and Ctrl-C stop the running program, run the cleanup,
    record `interrupted` in the history, release the lock and exit 130,
    whatever restic's own exit code. A second signal exits at once.
  - Per policy: `timeout` for the restic backup, `retry` (`attempts`,
    `backoff`) for lock-busy failures, each attempt its own history
    operation, and `pre`/`post` hooks: argv only, no secrets in their
    environment, `on_failure: abort | continue`, `VAULTLINE_OPERATION_ID`
    and `VAULTLINE_OUTCOME`, results and output in the history.
  - `timeout` on a database dump, a quiesce rule and an app check.
  - `vaultline history --json` shows each operation's `attempt` and
    `reasons`.
- **Health** ([docs/health.md](docs/health.md)).
  - `vaultline status` reports OK, WARN, FAIL or UNKNOWN for the
    application and each policy, with reasons that each have a stable
    code. It exits 0, 10, 11 or 12 to match.
  - Per policy, status shows:
    - missed scheduled runs (UTC, 15-minute grace; two or more is FAIL);
    - the last backup, last verification and last repository check,
      each with what its level proves;
    - whether the policy is recoverable now (`yes`, `no` or `unknown`,
      with the reason). This lists the repository once, read-only;
      `--offline` skips that.
  - `vaultline doctor` adds checks for history (readable, undamaged,
    writable), the clock, the systemd version, and whether installed
    units still match the configuration. Every detail is redacted.
- **Restore preview and overwrite policies** ([docs/restore.md](docs/restore.md)).
  - `restore --preview` (`--dry-run` is an alias) prints the plan: for
    every destination, create, overwrite, skip or conflict, with counts
    and bytes, and every conflict.
  - The restore computes the same plan and promotes exactly its
    entries. Each entry is checked again before it is written; a
    destination that changed since the plan stops the restore.
  - `--overwrite never|if-newer|always` (default `never`); overwrites
    need `--yes`. Database files are never overwritten.
  - Selective restore: `--source <name>` and `--include <path>` (relative
    to the source; absolute and `..` paths are refused). A selective
    file restore stages only the selected paths.
  - Destination validation: `/`, the state directory and a local
    repository are refused as destinations, and a target inside a
    backed-up source is refused.
  - The history records `restore-preview`, and a restore's counts,
    overwrite policy, selection, first conflicts and, with `--verify`,
    level 5 when a SQLite copy passed `integrity_check`.
- **Retention names its policy.** Each `backup prune` decision has a
  `policy` field, the text form prints each policy's rules and the
  deciding policy, and the history records the snapshots the preview
  would forget and the apply forgot.
- **`vaultline serve` and the dashboard image**
  ([docs/dashboard.md](docs/dashboard.md), ADR-014). `serve` is a local
  JSON API (`/api/v1/`, 127.0.0.1:8737 by default) with a bearer token
  and a Host check. It runs each read and operation as a `vaultline`
  command, so locks, validation, history and exit codes are the CLI's.
  Operations: backup, verify, restore preview, restore, cancel. Config
  writes are off unless `--allow-config-write`, then limited to
  retention, schedules and verification. The optional image
  `ghcr.io/bloopdex/vaultline-dashboard` is static files on nginx run
  as an unprivileged user, on a digest-pinned Alpine base whose packages
  are upgraded at build time, Trivy-scanned and smoke-tested under
  Docker and Podman.
- **Credential sources** ([docs/credentials.md](docs/credentials.md)).
  Every secret (the repository password, S3 keys, the FTP password,
  database URLs) takes exactly one of `<name>_env`, `<name>_credential`
  (a systemd credential), `<name>_file` (owner-only on unix) or
  `<name>_command` (stdout, 30 s limit). Two sources for one secret are
  a validation error. Every value read is redacted from errors and the
  history. `timer generate` adds `LoadCredential=` lines for systemd
  credentials, and `doctor` gains a `credentials` check.
- **`vaultline config migrate`** converts a 2.x (version 1) file:
  preview, `--check`, and `--write`, which keeps `<file>.v1.bak`
  ([docs/migration-3.0.md](docs/migration-3.0.md)). `vaultline config
  validate` is `vaultline validate`.

### Changed
- **A restore that would overwrite a file is refused before anything is
  restored** (2.x failed part-way). `restore --dry-run` now reads the
  repository, takes the state lock and is recorded. `backup prune` text
  lines gain the policy column
  ([docs/migration-3.0.md](docs/migration-3.0.md#7-restore-plans-before-it-writes)).
- **`vaultline status` exits 10, 11 or 12** when health is WARN, FAIL or
  UNKNOWN. In 2.x it exited 0 whenever it could read the files. A state
  file that cannot be read is now an UNKNOWN reason, not an error. The
  2.x JSON fields are unchanged; `health` is added.
- **Quiesce commands and app checks stop after 10 minutes** by default
  (exit 9). They had no limit.
- **Child programs get a scrubbed environment**: every `RESTIC_*` and
  `RCLONE_*` variable except a tuning list, and the AWS key variables,
  are removed ([docs/migration-3.0.md](docs/migration-3.0.md#5-time-limits-signals-and-the-child-environment)).
  Children read an empty standard input.
- SIGTERM or Ctrl-C ends a command with exit 130 after cleanup: a
  pause-first container is unpaused and staged dumps are deleted. The
  process used to end at once, leaving both behind.
- The documentation gave the Linux state directory as
  `~/.local/state/vaultline`; it is `~/.local/share/vaultline` (the
  platform data directory). The code did not change.
- A version 1 configuration is read as one policy named `default`, and
  every run warns that it can be migrated.
- An incomplete backup exits 3, as the exit-code table says (the
  `backup run` reference still said 1).
- restic failures are classified by restic's exit code, never by message
  text.
- An unset secret variable is reported as `environment variable X
  (application.storage.password) is not set — export it before running
  vaultline`; the 2.x wording named the `_env` field. The exit code (6)
  is unchanged.
- Snapshot ids are fixed before capture (`<app>-<unix time>-<8 hex>`),
  because the manifest carries them. Ids stay opaque.

- The manifest is staged at a fixed path per application and policy
  (`<state_dir>/manifest-stage/…`), so restic finds the previous
  snapshot as parent and skips unchanged files. Development builds
  staged it in a new temporary directory each run, which made every
  backup re-read every file. The first 3.0 backup after an upgrade from
  2.x has no parent (its path set is new) and reads everything once.

### Security

Found by the 3.0 security review; none was critical or high.

- On unix a new state directory is created 0700 and `state.json` is
  written 0600 (2.x used the umask). An existing directory keeps its
  mode; `doctor` warns when it is open to group or others.
- A failure's JSON `message` is redacted of every secret value read in
  the run.
- `serve`: a request must arrive within 15 seconds in all (a slow
  trickle no longer holds a connection open); the token file must be a
  regular file owned by the user; `GET …/config` redacts credentials
  inline in URLs and reports such a file not writable.

## 2.0.3 — 2026-12-24

A narrowly scoped maintenance release on the 2.0.x line: one diagnosis
fix for restic 0.16.4, and CI coverage for restic 0.16.4 and 0.17.1. No
behavior change on any other restic version, no state or config format
change. The security advisory GHSA-qhhv-hjvj-4pwq is unchanged:
affected 0.8.0–2.0.0, fixed in 2.0.1.

### Fixes
- With restic 0.16.4 (Ubuntu 24.04's package), a missing repository is
  reported as "repository does not exist" again, instead of a generic
  "restic failed: …". 0.16.4 words the error differently from later
  versions. Found by the new restic 0.16.4 CI job; the exit code was
  already 1.

### CI
- Two more ubuntu jobs run the full Linux gate against pinned restic
  0.17.1 and 0.16.4.

## 2.0.2 — 2026-12-24

A maintenance release on the 2.0.x line: the remaining defects of the
2.x stability audit (`docs/VAULTLINE-2X-STABILITY-AUDIT.md` §9), each
with a regression test. No new features, no state or config format
change, the same restic support as 2.0.1. The security advisory
GHSA-qhhv-hjvj-4pwq is unchanged: affected 0.8.0–2.0.0, fixed in 2.0.1.

### Fixes

- **Volume restore onto a fresh host** (audit M9). A docker volume that
  does not exist yet (a new host) failed the restore at
  `docker volume inspect` before anything was copied; a missing
  host-path volume directory failed the same way. Both are now created
  by the restore. The restore containers use the volume's declared
  `image` instead of a hardcoded `alpine`.
- **An L6 rehearsal no longer writes into the live docker volume.**
  Found during the M9 work: path targets were mirrored under the
  rehearsal root, but docker volumes were restored into the production
  volume (never overwriting, but adding files it lacked). They are now
  mirrored under the rehearsal root like everything else.
- **`path_map` matches whole path components** (audit M10):
  `/srv/app` no longer rewrites `/srv/application`.
- **Health checks** (audit M8): a connect timeout (a black-holed host
  used to hold one probe for the OS timeout, minutes); an `https://`
  URL is refused before probing instead of being sent as plain HTTP to
  port 80.
- **Percent-encoded database credentials** (`postgresql://app:p%40ss@…`)
  are decoded, as libpq does. They used to reach the passfile /
  `MYSQL_PWD` still encoded, so a correctly encoded URI never
  authenticated.
- **SQLite `integrity_check`** (L5 and `restore --verify`) passes only on
  exactly `ok`. A substring test passed corruption reports containing
  "broken" or an index named `ok_…`.
- **`backup unlock`** no longer reports a lock it could not read as
  gone; it is listed as remaining and the command fails, as for any
  live lock.
- **`backup prune`**: `--json` prints its document after the apply, with
  `"applied"` reflecting the real outcome (it said `true` before
  anything ran, even when the apply failed); with an empty state stdout
  is still one JSON document; an apply that forgets nothing adds no
  prune record (`last_prune_at` still advances), so the state file no
  longer grows on every no-op run.
- **`timer generate` / `timer install`**: `ExecStart=` quotes a binary
  or config path containing spaces or quotes, and doubles `$`; a unit
  that belongs to another application (app `x-verify`'s backup unit is
  app `x`'s verification unit) is never overwritten.
- **git sources**: the remote is passed after `--`, and URL credentials
  are redacted from git's error text.
- **`doctor`** reports, when this application's systemd units are
  installed, whether `/etc/vaultline/<app>.env` exists and defines every
  secret variable (names only; audit B6's doctor part).
- **S3 over plain `http://`** is accepted with a warning, as plaintext FTP
  is.

### Behavior changes (read before upgrading)

- An `https://` `wait_healthy` URL now fails the restore step (and warns
  at validation). Use the application's plain `http://` endpoint.
- A `%XX` sequence in a database URI's user name or password is now
  decoded. A password that really contains `%` followed by two hex
  digits must be written encoded (`%25`).
- `backup prune --apply` no longer appends a record when it forgets
  nothing.
- `timer install` refuses to overwrite a unit whose `Description=` names
  another application's job.

### Not fixed in 2.0.2 (documented in `docs/limitations.md`)

Signal handling (paused containers and staged dumps left after SIGTERM),
HTTPS health checks, in-memory dumps and unvalidated mysqldump output,
the system-wide known-hosts file, and state fields erased by a
downgrade below 2.0.1 (audit M4: released binaries cannot be changed).
These need a redesign or a new dependency and are 3.0 design input.

## 2.0.1 — 2026-12-24

A security and stabilization release: it fixes every release blocker
of the 2.x stability audit (`docs/VAULTLINE-2X-STABILITY-AUDIT.md`),
and ships FTP/FTPS storage, SFTP hardening (ADR-011) and recovery after
interrupted runs (ADR-012). Upgrade from any earlier release; read the
advisory and "Behavior changes" first.

### Security

- **Every published release prints the repository password** on a
  wrong password, and with restic ≥ 0.17 on ordinary lock contention
  (then it is the *correct* password). Fixed below ("Security fix: a
  wrong repository password was printed"). Who is affected, how to
  check logs, how to rotate: [docs/security-advisory-2.0.1.md](docs/security-advisory-2.0.1.md).
- **Connection-string secrets stay out of argv and errors.** A URI
  password containing `/` no longer leaks into the dbname; a
  query-string `password=` goes to the passfile/`MYSQL_PWD`;
  `sslpassword` is refused (it could only travel on the command line);
  key=value values may be single-quoted; parse errors name the
  parameter's position, never its text. pgpass fields are escaped.
- **A literal secret in a `*_env` field is rejected** at validation
  without being echoed (`password_env`, `access_key_env`,
  `secret_key_env`, `region`, `ftp_password_env`, `url_env` must be
  variable names).
- **restic no longer inherits `RESTIC_PASSWORD_FILE` /
  `RESTIC_PASSWORD_COMMAND`**, which it would prefer over the declared
  password.
- An end-to-end test proves no command prints a password under a wrong
  password, a locked repository or a corrupted repository, in both log
  formats.

### Behavior changes (read before upgrading)

- **Cron day-of-week now uses standard numbering**: `0` and `7` are
  Sunday, `1-5` is Monday–Friday. Before, numbers were read Quartz-style
  (`1` = Sunday), so `1-5` ran Sunday–Thursday and `7` meant Saturday.
  Schedules written with weekday *names* are unaffected; re-check
  numeric weekdays. Weekday steps translate correctly (`1-5/2` →
  `Mon,Wed,Fri`).
- **Schedules are UTC everywhere.** Generated timers carry
  `OnCalendar=… UTC`, matching `schedule run`. Before, timers followed
  the host's local zone. Regenerate units with `vaultline timer install`.
- **Timer services read secrets from `/etc/vaultline/<app>.env`**
  (`EnvironmentFile=`, root-only `0600`). Services never saw the shell's
  exports, so scheduled runs could not find their password. Create the
  file and regenerate the units; `timer generate`/`install` print the
  variable names it must define. Units never contain secrets.
- **A restore that loses content fails.** A non-zero `restic restore`
  that reports data errors (unreadable blobs, corrupt packs) now fails
  the restore and promotes nothing; only metadata-only errors (e.g.
  timestamps on Windows) are tolerated with a warning. Before, a
  corrupted repository "restored successfully".
- **`restore --from-engine` never overwrites** existing files at
  `--target` (restic ≥ 0.17 defaults to overwriting): it stages and
  promotes with the same no-overwrite rule as `restore`. Promotion
  never writes through a dangling symlink, refuses a symlinked source
  root, and drops setuid/setgid/sticky bits.
- **A backup that could not read every file exits 1.** restic's exit 3
  (snapshot made, some files unreadable) used to be reported as
  "repository does not exist". The snapshot is now recorded, marked
  `incomplete` with the unreadable items, and the run fails naming
  them.
- **A missing or non-file SQLite `path` fails the backup** instead of
  silently capturing an empty database.
- **Relative `excludes` apply only to the source that declares them**
  (anchored under its paths); before, a files exclude such as `*.db`
  also dropped database dumps.

### Fixes

- **Prune counts only snapshots that still exist.** Snapshots forgotten
  out of band (or never recorded) no longer hold retention slots, so a
  kept snapshot is never forgotten in their place; dry run and apply
  plan identically and list the missing ones (`GONE`, JSON `missing`).
- **Stale state-lock reclaim is race-free.** Two processes reclaiming
  the same dead holder's lock could both proceed; reclaiming now takes
  a `lock.reclaim` guard and re-checks the holder.
- **State writes are durable.** `state.json` is written to a
  per-process temp file, fsynced, renamed, and the directory fsynced
  (unix), so a power loss cannot leave a truncated state.
- **Windows CI runs the integration suites for real**: pinned,
  checksum-verified restic, sqlite3 and rclone are installed and
  `VAULTLINE_TEST_REQUIRE=1` makes a skip fail the job.

### Also in 2.0.1: FTP/FTPS, SFTP hardening, unlock, pending reclamation

- **Security fix: a wrong repository password was printed.** The
  diagnostic for a rejected password interpolated the password *value*
  where it meant to name its environment variable ("check the
  <your password> environment variable"). That affected every restic
  command, on stderr and in the JSON log. The error path no longer
  receives the password. The message now points to
  `application.storage.password_env`, and tests assert the value is
  absent.
- **`vaultline backup unlock`** removes the stale restic locks a crashed
  run leaves in the repository. It uses restic's own `unlock` (never
  `--remove-all`), refuses while another Vaultline operation runs on
  this host, never creates a repository, and reports any remaining
  (live) lock with its holder and exit 1. Never run it while another
  machine may be using the repository. Recovery steps:
  `docs/cli.md#recovering-from-an-interrupted-run`.
- **Lock contention is no longer diagnosed as a wrong password.**
  restic ≥ 0.17 exits 11 when the repository is locked, and Vaultline
  read 11 as "password rejected". The message now decides: "locked by
  another restic process (… locked by PID … on HOST …)" plus the unlock
  hint. This applies to prune, verify, and the inline L2 check.
- **Prune finishes an interrupted space reclamation.** The forget is
  recorded before `restic prune` runs (`"reclaimed": false` until it
  completes). A failed or killed `restic prune` is reported as such, and
  the next `--apply` retries it even with nothing new to forget. Before,
  that space was never reclaimed. A snapshot the engine no longer holds
  but the state never recorded as forgotten is recorded and reclaimed.
  `--apply` with nothing to reclaim no longer runs `restic prune` and no
  longer claims "repository space reclaimed". The dry run mentions a
  pending reclamation. The state schema stays 1 (additive field).

- **`kind: ftp` storage** goes through restic's rclone backend (rclone
  is a runtime tool for ftp only, located through `VAULTLINE_RCLONE_BIN`
  or PATH; no new crate). `tls: explicit | implicit | none` is
  **required, with no default**. `none` (plaintext FTP) validates, but
  `validate` warns, every command that connects to the repository logs a
  warning, and doctor/status label it "PLAINTEXT — unencrypted". The
  password comes from `ftp_password_env` and is passed to rclone obscured
  through the child environment, never on argv. Every non-secret setting
  is pinned in an on-the-fly connection string. `RCLONE_CONFIG` is
  emptied and `RCLONE_NO_CHECK_CERTIFICATE` is forced to false, so
  neither an `rclone.conf` nor stray `RCLONE_FTP_*` variables can
  redirect the connection or turn off certificate verification (proven
  by test). Passive mode only. `vaultline init --template ftp` generates
  an FTPS definition. `doctor` checks for rclone when ftp storage is
  configured.
- **SFTP hardening.** `host` can no longer smuggle an ssh option:
  restic passes it to ssh with no `--`, so a host starting with `-` is
  rejected, along with whitespace, `@`, `/`, quotes and control
  characters. A declared `known_hosts` file is authoritative
  (`StrictHostKeyChecking=yes`, so unknown or changed keys are refused).
  Every sftp target gets `ConnectTimeout=30`, `ServerAliveInterval=15`
  and `ServerAliveCountMax=4`, so a silent server fails in about 30 s
  instead of hanging.
- **Clearer transport errors.** SFTP host-key and authentication
  failures, an SFTP session that cannot start, an FTP login rejection,
  FTPS certificate failures and FTP timeouts are named in the error,
  ahead of restic's own message.
- **Fix (reliability): a crashed run's state lock is reclaimed again.**
  Locks that recorded a process start time treated a dead holder as
  alive, so after a real crash every later run refused to start until
  the lock file was deleted by hand. Liveness is now checked first. On
  Linux this uses `/proc/<pid>`, which, unlike `kill -0`, also sees
  other users' processes. A regression test covers it.
- **Fix: `doctor` no longer aborts on a storage setup error** (an unset
  FTP password variable, a missing rclone). It is reported as a failed
  `storage` check, and the rest of the report is still printed.
- **Tests:** `tests/remote_storage.rs` (FTP/FTPS/SFTP against loopback
  rclone servers, including failure, interruption and secret-leak
  cases), plus new config, template, CLI and lock tests. CI installs a
  pinned, checksum-verified rclone on the ubuntu job.
- **FTPS is proven against a real server.** The ubuntu job starts vsftpd
  with explicit and implicit TLS. Both refuse plaintext logins and
  plaintext data connections, and a backup and restore must succeed
  through each. The first Linux run showed that rclone's own `serve ftp`
  cannot be the FTPS server: it answers `PBSZ 0` with 550, so no TLS
  client gets past login. That loopback test is replaced; the
  untrusted-certificate test stays on it, since it fails earlier.
- **Security updates (RustSec advisories published since 2.0.0).**
  - Shipped binary: serde_json 1.0.151 → 1.0.157 (RUSTSEC-2026-0649,
    -0650, -0659), and the noyalib config parser 0.0.43 → 0.0.53
    (RUSTSEC-2026-0333). Vaultline was not exposed to the noyalib issue:
    its parser configuration takes the budgeted path. A new test pins
    that on both versions.
  - Test-only (testcontainers): rustls 0.23.49, rustls-webpki 0.103.17,
    url 2.5.9.
  - `chrono` is flagged "unmaintained" (RUSTSEC-2026-0543) with no fix
    and no known vulnerability. It is ignored by that one ID in
    `deny.toml`, with a revisit trigger; replacing it also means replacing
    the `cron` parser. Every vulnerability advisory stays denied.
  - cargo vet records the updated versions as exemptions (delta audits
    queued), not as audits.
- **Skipped tests no longer count as passed in CI.** The 12 Docker-gated
  tests are `#[ignore]`d, so without Docker they show as ignored. Every
  "skipping" note goes through one helper, and with
  `VAULTLINE_TEST_REQUIRE=1` a skip fails the test. The ubuntu job sets
  that and passes `--include-ignored`, so on Linux every gated test must
  execute. Locally this immediately exposed one hidden skip: the symlink
  defense test had never run on Windows without admin rights.
- **The PostgreSQL restore test uses a server that matches the client.**
  The runner's client moved to 18, and pg_dump 17+ archives carry
  `SET transaction_timeout = 0`, which the old default server image
  (PostgreSQL 11, end-of-life) rejects. The test now picks the server
  image from the client's major version. docs/limitations.md tells users
  to match their pg_dump/pg_restore to the server; Vaultline still treats
  any pg_restore error as a failed restore.
- **The S3 end-to-end test runs against `rclone serve s3`.** MinIO's
  public images were withdrawn: Docker Hub returns 404 and quay.io
  returns 401, which broke the old container test (on `master` too). The
  test no longer needs Docker.
- Internal: `restic_sftp_opts` is renamed to `restic_storage_opts`.
  `doctor` checks each dump tool once, even when MySQL and MariaDB share
  one.

## 2.0.0 — 2026-09-14

The configuration format becomes **YAML** and `vaultline init` becomes a
template-driven, backend-aware first-run experience (ADR-010 — the
post-1.0 evolution round; after this release Vaultline returns to
MAINTENANCE).

- **YAML configuration, exclusively** — `vaultline.yml` is the format
  since 2.0.0. The parser is `noyalib` 0.0.43 (pure Rust, zero unsafe,
  the actively-maintained serde_yaml successor), pinned; the `toml`
  crate dependency is dropped. Strictness is preserved and extended:
  unknown fields rejected, **duplicate keys rejected** (YAML's silent
  last-wins default disabled — `duplicate_key_policy: Error`), and the
  parser's budgets (alias-expansion caps with the 10:1 ratio heuristic,
  depth 128, scalar/event/node caps) bound hostile input within the
  existing 10 MiB file cap. Every behavior was probed empirically and is
  pinned by tests (YAML 1.2 core schema — `yes/no/on/off` are strings;
  line/column spans in every error; multi-document and tab-indentation
  inputs rejected; the quoting pitfalls documented in docs/config.md).
- **Breaking by decision, not by accident**: the v1 TOML format is
  removed with **no migration command** (v1.0.0 shipped days ago with no
  users; ADR-010 records the decision). A `.toml` configuration path is
  refused with a named error directing to docs/config.md. The state
  file (JSON) and the canonical model are untouched.
- **Template-driven `vaultline init`** — `--template <local|s3|sftp>`
  generates a minimal working definition for the chosen storage backend:
  sensible defaults, commented advanced options, `# CHANGE` markers on
  must-change values, credentials only as environment-variable names.
  On a terminal, a missing flag prompts (numbered list on stderr);
  without a terminal the flag is required (exit 2 naming the kinds).
  Only the backends the implementation actually carries are selectable —
  **FTP stays excluded** (ADR-004; the security story is documented in
  docs/vps.md), GCS/Azure remain unimplemented (ADR-009 triggers
  unchanged). Every template is proven to parse+validate warning-free.
- **Hardening closure**: `vaultline validate` now enforces the same
  pre-parse gate as every other command (removed-format refusal,
  existence, the 10 MiB size cap — previously it read the file without
  the cap).
- **The first-run docs** — the README leads with the Getting Started
  flow (install → init → choose template → edit → validate → backup →
  verify → restore); docs/config.md is the YAML reference; the new
  docs/vps.md is the VPS walkthrough (SFTP storage, systemd scheduling
  via `vaultline timer install --now`, journalctl logs, recovery) with
  the explicit FTP-plaintext warning.
- The 2000-round mutation harness, the nightly fuzz job, and the
  `config_load_validate` benchmark now exercise the YAML parser (the
  benchmark is re-baselined — the measured unit changed).

## 1.0.0 — 2026-09-08

The final completion: every remaining recorded item classified and
resolved (ADR-009), the real disaster-recovery proof executed, and the
promised scope closed by evidence.

- **The two finalization defects, found by the completion audits
  themselves and fixed with regression tests**: `restore --verify`
  checked the LIVE SQLite path instead of the restored copy placed at
  the step's target (now the restored copy — corrupting the live file
  no longer fails the verify); a pg_dump exiting 0 with garbage output
  produced a silently-useless snapshot (the capture now validates the
  PGDMP signature and aborts named).
- **The raw-recovery path** (`restore --from-engine`): with the state
  file gone (it died with the VPS), the engine's own snapshot list
  drives a whole-snapshot restore — no state record, no procedure;
  the full procedure returns once the state file is recovered from its
  offsite copy. docs/disaster-recovery.md is the complete runbook for
  both paths, including the state-file backup step.
- **The disaster-recovery proof** on the real ThornWA-shaped stack:
  backup (1592 files / 72.57 MB, 20.8 s, L2) → the stack destroyed
  (`docker compose down -v`, the OpenWA volume deleted) → clean
  environment → restore path 1 (the definition: 8 migrations, the
  database back through pg_restore with the 2 users rows
  byte-identical, the 4 OpenWA files back inside the real volume —
  4.5 s) → restore path 2 (the entire postgres data volume into a
  never-booted empty volume, 1579 files, 6.5 s — postgres then BOOTED
  HEALTHY from the restored data with the database intact). The proof
  caught a real defect, fixed with a regression test: on hosts where
  the docker-reported mountpoint is unreachable (Docker Desktop) or
  unwritable (the hosted runner's root-owned docker data),
  `restore_volume` wrote the bytes to a phantom host path or failed
  with PermissionDenied — docker volumes now ALWAYS restore through a
  reverse-sidecar container with the never-overwrite contract
  preserved by a listing check. The clean-checkout smoke caught a
  fourth: single-FILE sources could not restore (the copy handled
  directories only) — fixed, with a regression test.
- **The failure-mode matrix closed**: every failure case has
  detect/report/safe-state/test; five new tests cover the genuine gaps
  (state-save atomicity, concurrent restore, the runtime
  invalid-restore-path messages, the missing-dependency message, the
  L3 engine-lost snapshot).
- **Targeted sanitizer fuzzing**: one cargo-fuzz target (the
  configuration parser) as a 60-second libFuzzer+ASan smoke on a
  nightly CI job (weekly + manual). The stable-rust mutation harness
  remains the every-push proof.
- **The startup benchmark** (SOT Section 12's CLI requirement): the
  release binary's spawn-to-exit for `version`, 9.05 ms median,
  committed with the 3x regression gate.
- **The documentation synchronized**: the docs audit's findings fixed
  (architecture, security, testing, cli, observability, config, the
  ADR amendments), the README gained the installers, the DR runbook
  written — the ten user-scope questions each answerable from a named
  doc section.
- **ADR-009** records the classification of every remaining item (the
  conditional items with their triggers, the optional-evolution items
  with their triggers, the by-design records verified) and the 1.0
  acceptance criteria.

## 0.9.0 — 2026-09-08

The fix round — every recorded product problem from the eight phases is
closed, and the first real-world dogfooding executed (see below):

- **SFTP `key_file`/`known_hosts` are wired** (ADR-002 amendment part
  3): the declared fields reach the native ssh client through restic's
  own argv pipeline — `-o sftp.args=` (present since restic 0.16.1, so
  apt's 0.16.4 included), which restic tokenizes and hands to
  `exec.Command` as argv. No shell executes anywhere (verified against
  restic's source, not probed blindly). The product quotes the paths
  (single quotes — unambiguous under restic's tokenizer); validation
  rejects quote/newline characters in either path; `BatchMode=yes`
  turns passphrase and host-key prompts into clean failures; the
  declared files are stat-checked with a named error. The opts thread
  through every engine invocation — backup, init, snapshots, forget,
  prune, check, restore, the L4/L5 scratch restores, the L6 rehearsal,
  and doctor's connectivity probe.
- **The SFTP end-to-end proof is agent-free**: the test declares
  `key_file` + `known_hosts` through the product and owns a temporary
  known_hosts file — no ssh-agent, no mutation of the user's real
  `~/.ssh/known_hosts`. It now executes locally on Windows (the
  OpenSSH agent service is irrelevant) and on the hosted ubuntu job.
- **The sidecar capture honors a user-declared image**: the volume's
  `image` field (sidecar-only, like the container rule; defaults to
  `alpine`) — the air-gapped-host condition of ADR-008's revisit list,
  discharged.
- **Lock start-time verification** (ADR-007 revisit condition): the
  lock records the holder's process start time (Linux
  `/proc/<pid>/stat`; Windows PowerShell `StartTime`; other unix
  degrades to liveness, honestly recorded). On contention, a live pid
  whose start time differs from the record is a REUSED pid — reclaimed
  with the same warning. Pid-only locks written by earlier builds fall
  back to liveness alone.
- **The named-volume direct-capture proof executes on the hosted
  runner**: CI grants docker-data traversal (non-fatal `chmod`), so
  the proof runs instead of skipping; the reachability gate still
  skips honestly where traversal cannot work (Docker Desktop VMs).
- **Dogfooding round 1 — the first real consumer**: the ThornWA
  compose stack (the stack's own postgres:16-alpine with the thornwa
  database, the OpenWA data volume with its
  sessions/media/plugins/sqlite shape, the Prisma migrations, the
  `.env` reference) backed up — 1289 files, L2 verified — and
  restored into scratch through the prod-shaped definition +
  `--path-map` (8 migration files, all 4 OpenWA data files, 1276
  pgdata files, 2 users rows in the restored database), each
  independently verified. The run surfaced two real defects, both
  fixed with regression coverage: Windows drive-absolute paths were
  validated as "relative" (now recognized), and the sftp.args
  quoting bug above (found by the SFTP proof's first local Windows
  execution).

## 0.8.0 — 2026-09-07

Release & ecosystem — the declared-but-not-captured era ends, restores
cross platforms, and the release machinery exists:

- **Sidecar volume capture** (ADR-008): `capture = "sidecar"` mounts
  the volume read-only into a throwaway alpine container that copies it
  into a staging dir (argv-only, no shell, no new dependencies) — the
  semantics that works where the host cannot reach docker mountpoints
  (Docker Desktop keeps volumes inside its VM). The image is pulled on
  first use.
- **Pause-first volume capture**: the volume declares its writer
  (`container`; validation requires it with pause-first and rejects it
  otherwise). The executor pauses the writer, captures through the
  direct mechanism, and unpauses ALWAYS — a drop guard, so even a
  failed capture unpauses (an unpause failure is logged CRITICAL with
  the manual fix); a stopped writer is already quiescent and proceeds
  with a note (decided by the engine's state, never stderr-message
  matching); a running writer whose pause fails aborts. All three
  semantics are proven against real Docker containers, including the
  failure-path unpause.
- **Snapshots record their capture paths**: every volume manifest entry
  carries where the bytes were captured; restores locate content
  through the record, never through the restore host's own resolution —
  a genuine cross-host property (and the sidecar staging path, which
  exists only during the backup, becomes restorable). Pre-0.8.0
  snapshots fall back to the restore host's resolution.
- **Cross-platform restore**: `[[application.restore.path_map]]` +
  repeatable `--path-map from=to` translate declared production target
  prefixes into this host's layout (longest prefix wins, CLI entries
  break ties; the dry-run plan shows each mapping). The snapshot-path
  translation became platform-independent (backslash/drive
  normalization), so content captured on either OS is located on
  either OS — engine-verified in both directions (probed 2026-09-07:
  Linux restic stages a Windows-made snapshot as a plain `C/...`
  directory tree, exactly the form the lookup addresses).
- **The Desktop mountpoint gap is named**: a direct/pause-first capture
  whose docker-reported mountpoint the host cannot reach aborts with an
  error naming the sidecar remedy (the pre-flight's Desktop signature)
  instead of a misleading "vanished source".
- **Release machinery**: `vaultline version` (binary / state schema /
  engine, human + `--json`); installers for both platforms with
  SHA-256 verification against the published checksums (release base =
  a marked placeholder until the repository is hosted); the local
  bundle script `scripts/release.ps1` (clean tree, release build,
  checksums, artifact smoke); the tag-driven `release.yml` (strict
  tag↔workspace-version check, static musl Linux + Windows builds,
  per-artifact smoke, gh-CLI publication); and the reproducible
  release checklist (`docs/release/RELEASE-CHECKLIST.md`).
- **The ecosystem edges stay declared**: the DeployScore/EnvFP signal
  edges activate only when both sides define the contract (SOT Section
  7) — recorded as the activation condition, no invented transport.
- **170 tests passing**, 0 failures, all gates green (the four new
  volume proofs and the two cross-platform restore proofs included).

## 0.7.0 — 2026-09-07

Reliability & performance — three recorded gaps closed, one pair
proven, one debt paid:

- **Stale-lock recovery** (ADR-007): the lock file carries the holder's
  pid; on contention a liveness probe decides — a dead holder (a
  crashed run) is reclaimed with a warning and retried once, an alive
  holder is refused as before, an unparsable lock is never reclaimed.
  The probe is CLI-side (`kill -0` / `tasklist`), fail-safe on
  "unknown" (counts as alive), and the core lock stays process-I/O-free.
- **The vanished-source defense**: restic SKIPS missing paths silently
  ("does not exist, skipping" — verified empirically), which would
  record a silently-incomplete snapshot. Every declared capture path is
  existence-checked before the engine runs; a vanished source aborts
  the backup naming the path.
- **Rehearsal isolation**: the remap root is the per-snapshot rehearsal
  directory (staging AND promoted layout), so rehearsals of different
  snapshots never collide and re-rehearsing clears only its own
  directory; the app checks run with that directory as CWD.
- **Prune removes the forgotten snapshots' rehearsal directories** —
  robustly on Windows: restic-restored directories carry mode-derived
  restrictive ACLs (recorded: not even the read-only attribute can be
  changed on them without an `icacls /reset` by the owner — the same
  root cause as its restore-timestamp quirk), so the removal resets
  ACLs, clears attributes, and retries briefly.
- **A partial restore explains itself**: promotion stopped part-way
  tells the operator what remains and how to retry.
- **The MariaDB restore round trip is proven** (dump → client into a
  second database → rows verified, source untouched) — the
  mysql/mariadb kind pair is closed; the mariadb:11.3 image's tool
  rename (`mysqldump` absent; `mariadb-dump`/`mariadb`) is recorded.
- **The benchmark baseline** (SOT Section 12): config load+validate,
  retention plan over 1000 snapshots, cron next-occurrence, and the
  state round trip measured as medians, committed to
  docs/benchmarks/baseline.json, and regression-checked by
  scripts/bench-check.py (3x threshold).
- **159 tests passing**, 0 failures, all gates green incl. the bench
  check.

## 0.6.0 — 2026-09-07

Hardening & security — the verification ladder is complete and the
boundaries are pinned by tests:

- **The L6 recovery rehearsal executes** (ADR-006): `backup verify` at
  policy level L6 restores the snapshot into
  `<rehearsal.target>/.vaultline-rehearsal/<snapshot-id>/` with the
  procedure's path targets mirrored under the rehearsal root (a scratch
  clone of the layout — never the live paths), runs the app checks, and
  records L6 durably. `schedule run` inherits it: a due verification at
  L6 IS the rehearsal. L3–L5 are recorded BEFORE the rehearsal attempt —
  a failing rehearsal does not erase the level actually proven.
- **App checks are executable** (`name`, `command`, shell-free `args`):
  CWD is the rehearsal root, `VAULTLINE_REHEARSAL_DIR` names it; a
  failing check fails the rehearsal with the stderr tail as the
  diagnosis. `restore --verify` runs them against its target. The wire
  format changes from name strings to check tables (nothing external
  depends on it).
- **`application.rehearsal.target`** joins the definition and is
  REQUIRED when the verification level is L6.
- **The hardening layer, tested not asserted**: a 10 MiB configuration
  size limit; a deterministic mutation harness proving the parser and
  validator never panic on hostile input (2000 seeded rounds); the
  malicious-archive defense — symlinks are recreated as links, never
  followed (a host that cannot create links fails loudly), pinned by
  unit + integration tests; the corrupt-repository fixture (a truncated
  pack fails the inline L2 check and the snapshot records L1 — the
  level actually reached); the redaction failure test (a failed dump
  with an embedded password prints the password nowhere).
- Follow-up proofs closed: the **MySQL restore round trip** (dump →
  mysql client into a second database → rows verified, source untouched)
  which pinned the `--databases` capture bug (the flag embedded CREATE
  DATABASE/USE, overriding declared restore targets); the **SFTP
  backend proof** and the **named docker-volume capture proof** written
  (agent- and Unix-gated; they execute on the hosted ubuntu job). CI
  installs the mysql client tools and the OpenSSH client.
- **152 tests passing**, 0 failures, all gates green. Docs updated;
  limitations narrowed to L6-rehearsal cleanup, app-check environment
  extensions, cross-platform restore, and the remaining backend proofs.

## 0.5.0 — 2026-09-07

Operations and scheduling — the backup runs itself, and retention
explains itself:

- **`vaultline backup prune`** enforces the retention policy with
  **per-snapshot explanations**: every decision prints with its reasons
  ("among the 14 most recent snapshots (keep_last)", "newest snapshot of
  2026-09-07 (keep_daily)", …). Dry-run by default — without `--apply`
  nothing changes. `--apply` forgets only recorded ids the engine still
  holds (cross-checked first, never blind), runs `restic prune`, and
  records the outcome in the state file (snapshots stay immutable; the
  operations record notes what was forgotten and when). Idempotent by
  construction and by test.
- **`vaultline schedule run`** — the due-ness executor: runs the backup
  and/or verification the definition's crons make due and explains what
  ran and why. Bookkeeping is recorded (a failing verification does not
  hot-loop; the attempt time is recorded before the run).
- **`vaultline doctor`** — environment checks (config, restic, dump
  tools, state file, storage connectivity) as ok/warning/error with
  details; exit 0 only when nothing errored.
- **`vaultline status`** — the application summary: snapshots, levels
  reached vs policy, next schedule occurrences, retention projection,
  prune history.
- **`vaultline timer generate|install`** — the systemd story: one
  service+timer pair per declared schedule with the cron translated to
  `OnCalendar` (Persistent=true). `install` is Linux-only, daemon-reloads,
  enables, and never starts (starting is an explicit `--now`).
- **Schedules are part of the definition**: `application.schedule`
  (backups) joins `verification.schedule`; both are 5-field cron,
  validated at configuration time.
- **The cron dependency decision by evidence** (ADR-005): the audited
  `cron` crate, with three recorded behavioral findings — it requires
  6/7 fields (5-field input is rejected outright; the wrapper prepends
  the fixed second), its day-of-week range is 1..=7 with Sunday=1 (0 is
  rejected), and both-restricted day fields AND rather than OR (standard
  cron ORs; systemd ORs) — so both-restricted day fields are rejected at
  validation rather than scheduled ambiguously. Crate + phf/rand/
  siphasher dependencies audited (94 crates certified).
- Metrics: prune_runs, prune_snapshots_kept, prune_snapshots_forgotten,
  schedule_runs, schedule_backups_due_run, schedule_verifications_due_run.
- **138 tests passing** (retention-plan fixtures, cron evaluation and
  OnCalendar translation, due-ness, unit-content generation, and 10
  real-restic operations integration tests including prune dry-run /
  apply / idempotence and the schedule executor).
- Docs updated; limitations narrowed (the scheduling and prune
  limitations are delivered; L6 rehearsal automation and app_checks
  remain).

## 0.4.0 — 2026-09-07

Restore and verification — the restore-first promise is executable:

- **`vaultline restore`** executes the definition's restore procedure,
  sandbox-then-promote: the snapshot is restored by restic into a
  staging area under the target, then each step promotes content into
  its declared destination — files copied with directories created and
  **existing files never overwritten** (a collision is an error naming
  the file), databases restored through their engine's tool (pg_restore
  / mysql, both fed by stdin — the dump never appears on argv), volumes
  copied, health endpoints polled. `--dry-run` prints the plan and
  writes nothing; `--verify` adds the restore-side SQLite checks.
- **`vaultline backup verify`** proves a snapshot against the policy:
  L3 (the engine still holds the snapshot — short-id aware), L4
  (recursive content comparison of restored files against the live
  files; any mismatch fails), L5 (SQLite restore rehearsal with
  integrity_check) — and records the level actually reached durably in
  the state file.
- **`vaultline backup inspect`** shows a snapshot's full record.
- Snapshot selectors: full id, unique prefix, or `latest`.
- Metrics: restore_duration_ms, restore_rehearsals_run,
  restore_rehearsal_failures.
- Integration proof: the disaster end-to-end (backup → destroy →
  restore → data and database intact), the PostgreSQL pg_restore round
  trip (dump restored into a second database, row count verified), L4
  tamper detection, L5 SQLite rehearsal, the no-overwrite contract.
- Docs updated; limitations narrowed (scheduling, prune, and
  cross-platform restore remain).

## 0.3.0 — 2026-09-07

Database capture and storage backends:

- **Per-engine database dumps** (ADR-V0-3 consistency mechanisms):
  PostgreSQL via `pg_dump -Fc` with the connection string sanitized on
  argv and authentication through a temporary PGPASSFILE; MySQL/MariaDB
  via `mysqldump --single-transaction --routines --triggers --events`
  with the password in `MYSQL_PWD`; SQLite via the CLI's `.backup`
  (Online Backup API — never `cp` of a WAL-mode database). Dumps stage
  into the same restic run; snapshot `database_metadata` records engine,
  mechanism, and format; a failed dump aborts the backup.
- **Volume direct capture**: host paths captured as-is; Docker volume
  names resolved via `docker volume inspect`; sidecar/pause-first stay
  declared-but-not-captured (recorded honestly).
- **Integration proof**: SQLite end-to-end including the restore-side
  check (integrity_check + row counts on the restored dump); PostgreSQL
  end-to-end against a testcontainers server (the dump proven a valid
  `-Fc` archive); S3-compatible end-to-end into MinIO; the Phase 1
  container harness is now proven (its ignored test runs green).
- Tool requirements documented (cli.md): restic/pg_dump/mysqldump/
  sqlite3 on PATH with `VAULTLINE_*` overrides; CI installs them on the
  ubuntu job.
- Docs updated to the implemented state; limitations narrowed to what
  remains unproven or deferred.

## 0.2.0 — 2026-09-07

Backup execution — the engine boundary is real:

- **`vaultline backup run`**: executes the recovery definition against
  restic — quiesce rules (shell-free argv), git mirror staging, config
  references recorded but never copied (proven by test), repository
  initialization on first use, the backup, and the inline L2 integrity
  check when the verification policy demands it. Sources declared but not
  captured (databases, volumes) are warned and recorded in the snapshot's
  configuration metadata — never silently claimed.
- **`vaultline backup list`**: the recorded snapshots per application.
- **The restic engine layer** (ADR-002 + amendment): argv-only
  invocation, password via environment, tolerant `--json` parsing, and
  failure classification by exit code + stderr message — the amendment
  records the empirically verified restic 0.19.1 exit-code behavior
  (missing repo → 10, wrong password → 12; the old table differs) and the
  classifier is tested against both tables.
- **Storage URL mapping** (ADR-004): local / s3 / sftp repository URLs
  built from the definition with credential environment forwarding; sftp
  gains the remote `path` field (key_file/known_hosts remain deferred
  rather than reintroducing shell parsing).
- **State persistence** (ADR-003): `state.json` (schema v1, atomic
  writes) + a create-new lockfile refusing concurrent runs; default state
  dir per platform, `VAULTLINE_STATE_DIR` override.
- **Named metrics emitted**: backups_run, backup_duration_ms,
  verification_level_reached, backup_files_new, backup_bytes_processed.
- **69 tests passing** (engine classifier + URL builders, state/lock
  units, CLI integration, and the real-restic end-to-end suite), CI
  installs restic on the ubuntu job.
- Documentation: ADR-002 amendment, cli/architecture/config/testing/
  observability/security/limitations updated to the implemented state.

## 0.1.0 — 2026-09-07

The foundation release (no binaries published; the repository is the
artifact):

- **The canonical Application Recovery Model** (ADR-003): `Application`
  and `BackupSnapshot` types — engine-agnostic, serialization pinned —
  with the verification levels L1–L6, explainable retention, and the
  ordered restore procedure.
- **Typed TOML configuration** (ADR-004): strict parsing (unknown fields
  rejected with span), aggregated validation (every failure reported with
  its field path), the shared application-name rule.
- **CLI foundation**: `init` (safe-by-default — never overwrites), and
  `validate` (human + `--json`), `--version`, with the documented exit-code
  contract (0/1/2).
- **Error model and structured logging**: JSON lines on stderr,
  `RUST_LOG`, `--log-format`.
- **Supply chain from day one**: cargo-vet (public audit-store imports +
  18 certified direct production dependencies) and cargo-deny (advisories,
  licenses, bans, sources — all green), in CI with the workflow
  self-validation script.
- **Test infrastructure**: 36 tests (model/config/error units, CLI
  integration), the ignored testcontainers harness for later phases.
- **Architecture decision records 001–004** migrated into docs/adr/.
- The research record (the tool landscape survey, the gap analysis, and
  the evaluation that commissioned the project) lives in the project
  graph.
