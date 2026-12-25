# Security model

The threat model was recorded before implementation (ADR-003). Each entry:
threat → boundary → defense → status.

## Encryption at rest and in transit

- **Threat**: an attacker reads the backup repository (stolen disk, exposed
  bucket).
- **Boundary**: the repository.
- **Defense**: reuse restic's audited cryptography — content-defined
  chunking, authenticated encryption, integrity-checked metadata.
  Vaultline never invents cryptography.
- **Status**: active — every repository initialized by `backup run` is a
  restic repository with its own password; wrong passwords surface as
  configuration errors, never fallbacks.

## Remote storage transport (ADR-011)

- **Threat**: an attacker on the network path reads or captures the
  storage login, impersonates the storage server, or redirects the
  connection.
- **Boundary**: the connection between this host and the repository's
  server (sftp, ftp).
- **Defense**:
  - **Repository contents are encrypted before they leave the host**
    (restic, above) on every transport, including plaintext FTP. The
    transport protects the *login* and the *metadata*: whoever holds the
    storage credentials can delete or replace repository files. restic
    detects tampering, but cannot undo a deletion.
  - **SFTP**: the server's host key is verified by OpenSSH. With
    `known_hosts` declared, that file replaces the user's known-hosts
    file (`StrictHostKeyChecking=yes`, which overrides `~/.ssh/config`):
    an unknown or changed key fails and is never learned. ssh still
    also accepts a key from the system-wide known-hosts file and from a
    configured `KnownHostsCommand`; both are admin-controlled
    (`docs/limitations.md`). Without it, the
    user's ssh configuration governs (an `accept-new` setting there means
    trust-on-first-use; declare `known_hosts` to rule that out). Hosts
    that could reach ssh's argv as an option (a leading `-`) are
    rejected by validation.
  - **FTP**: `tls` must be declared. `explicit`/`implicit` are FTPS with
    the server certificate **always** verified against the system trust
    store; Vaultline exposes no switch to skip it, pins rclone's
    `no_check_certificate=false` in the connection string, and forces the
    global `RCLONE_NO_CHECK_CERTIFICATE=false` (the one variable that
    otherwise disables verification). Every non-secret setting lives in
    the connection string, so stray `RCLONE_FTP_*` variables cannot
    redirect the login, and the user's `rclone.conf` is ignored
    (`RCLONE_CONFIG=""`). `tls: none` (plaintext) is allowed only as an
    explicit choice: it warns at `validate`, on every command that touches
    the repository, and in the `validate`/`status` storage label.
  - Passwords (repository, FTP) reach child processes only through the
    environment, never argv; the FTP password is obscured for rclone on
    stdin.
- **Status**: enforced and integration-tested against loopback servers
  (`tests/remote_storage.rs`): unknown and changed host keys refused with
  `known_hosts` untouched, a rejected key, an untrusted FTPS certificate
  refused even with the disabling variables set, stray `RCLONE_FTP_*`
  variables and a decoy `rclone.conf` ignored, and no password (or its
  obscured form, or private-key material) in any output at trace
  logging.

## Key and credential management

- **Threat**: secrets leak through configuration files, backups of the
  backup tooling, or repository access.
- **Boundary**: the configuration file and the process environment.
- **Defense**: `vaultline.yml` names where each secret comes from —
  an environment variable, a systemd credential, an owner-only file or
  a command — never the secret itself, and exactly one source per
  secret ([credentials.md](credentials.md)). The validator rejects a
  field that is not a valid source, without quoting the value (it may
  be the secret). A secret file open to group or others is refused on
  unix. Every value read is added to the redaction list for errors and
  history. Config
  references (`.env` files) are recorded in manifests as pointers, never
  copied into backups. Database credentials never reach argv: PostgreSQL
  dumps authenticate through a temporary PGPASSFILE (0600 on Unix,
  removed after the dump); MySQL/MariaDB through the `MYSQL_PWD`
  environment variable; the connection string passed to `pg_dump` is
  sanitized (password stripped) by a unit-tested parser. The parser
  ends the userinfo at the last `@` (unencoded `/` in passwords), moves
  a query-string `password=` out of the URI, refuses `sslpassword` (no
  out-of-band channel exists for it, so it could only travel in argv),
  and never quotes the input in an error. Every child program's environment
  drops the `RESTIC_*` and `RCLONE_*` variables (a short tuning list
  excepted) and the AWS key variables, so only the declared password
  and credentials reach restic
  ([execution.md](execution.md#the-child-environment)). Hooks also lose
  every variable the configuration names as a secret, for every policy.
- **Status**: enforced — connection-string sanitization (including
  the shapes above, fixed in 2.0.1) and the pgpass format are
  unit-tested; the capture integration tests run against real servers;
  `tests/credentials.rs` runs each source with a hostile password and
  scans every output and state file for it.

## Malicious backup archives on restore

- **Threat**: a compromised or poisoned repository returns archives
  containing path traversal, symlinks, hardlinks, or setuid files that
  escape or weaponize the restore target.
- **Boundary**: the restore operation.
- **Defense**: restore-to-sandbox first, explicit promotion second — the
  restore procedure (ADR-003) is target-aware by design, and destructive
  actions are explicit, never implicit.
- **Status**: enforced — the executor stages the whole snapshot under
  `.vaultline/<id>/`, promotes only what the procedure declares, and
  **never overwrites an existing file** (a collision is an error naming
  the file; the contract is integration-tested). Since 2.0.1 this also
  holds for `restore --from-engine`, which before let restic ≥ 0.17
  overwrite files at `--target`; promotion opens every file create-new,
  never writes through a dangling symlink, refuses a symlinked source
  root, and drops setuid/setgid/sticky bits; and a restore whose engine
  reported data errors fails before promoting anything. Since 3.0 a
  procedure restore plans every destination first and refuses before
  restoring anything when a file exists, a link or non-directory stands
  on the way, or a destination is inside the state directory or the
  repository; `--overwrite` replaces files by rename (never through a
  link) and needs `--yes`. The guarantees and their tests are listed in
  [restore.md](restore.md#the-guarantees-and-their-tests).

## Subprocess safety

- **Threat**: command injection through source paths, environment values,
  or repository fields reaching a shell.
- **Boundary**: every restic invocation.
- **Defense**: argv arrays only — no shell interpolation, ever
  (ADR-002). Paths and values travel as arguments, not as strings to be
  parsed. The sftp `key_file`/`known_hosts` wiring (ADR-002 amendment
  part 3) runs through restic's own argv pipeline — `-o sftp.args=`,
  which restic tokenizes and hands to `exec.Command` as argv; no shell
  executes anywhere in the chain, and validation rejects the quote
  characters restic's tokenizer cannot represent.
- **Status**: enforced in the engine layer; integration-tested end to
  end (paths with spaces and odd characters are valid arguments; the
  sftp key-file proof runs agent-free on Windows and Linux).

## Secrets in logs and manifests

- **Threat**: connection strings, repository passwords, or environment
  values appear in logs or snapshot manifests.
- **Boundary**: the logging and manifest-writing code.
- **Defense**: the redaction contract — manifests carry shapes and names,
  never values; structured logging carries field paths and counts, never
  environment contents. Config references (`.env` files) are recorded as
  pointers and are structurally excluded from the backup path list.
- **Status**: enforced — an integration test proves the secret file's
  content never enters the repository, and a failure-path test proves a
  failed dump with an embedded password prints the password NOWHERE
  (argv sanitized, env never logged, engine stderr does not echo it).
  Corrected in the ADR-012 round: the wrong-password diagnostic for
  every restic command interpolated the password **value** where it
  meant to name the environment variable. A mistyped password reached
  stderr and the JSON log, and so did the **correct** password whenever
  restic ≥ 0.17 reported lock contention (exit 11, then misread as a
  wrong password). Every release up to 2.0.0 is affected; see
  [security-advisory-2.0.1.md](security-advisory-2.0.1.md). The
  engine's error path no longer receives the password at all, and an
  end-to-end test runs backup, prune, verify, unlock, restore and status
  under a wrong password, a locked repository and a corrupted
  repository, in both log formats, asserting neither password appears
  in any output or state file.

## Symlinks in malicious archives

- **Threat**: a hostile (or compromised) snapshot whose entries are
  symlinks pointing outside the captured tree — following them during
  promotion would exfiltrate the link targets into the restore, or
  recurse outside the sandbox.
- **Boundary**: the promotion copy (`copy_tree_into`).
- **Defense**: every entry is decided on `symlink_metadata`, never on
  the followed type; symlinks are recreated AS symlinks pointing where
  the archive declared — never followed, never written through. A host
  that cannot create the link (Windows without link privileges) fails
  loudly naming the file rather than silently following it.
- **Status**: enforced — unit + integration tests pin that the link
  target's content never lands in the restored tree.

## The local API and the dashboard (ADR-014)

- **Threat**: another local user, a web page in the operator's browser
  (CSRF, DNS rebinding) or a network peer drives backups and restores,
  or turns the API into command execution.
- **Boundary**: `vaultline serve`'s socket and the dashboard's
  server.
- **Defense**: loopback by default; any other address needs
  `--allow-remote`. A 32-byte bearer token from the OS random source,
  in an owner-only file on unix, compared in constant time; no cookies,
  so no CSRF, and no CORS headers. The Host header must be the listen
  address or a `--public-host` (421 otherwise), in `serve` and in the
  dashboard server. Requests are bounded (16 KiB head, 1 MiB body,
  `Content-Length` only, 15 s per request in all, 16 connections). The
  token file must be a regular file owned by the user running `serve`.
  `GET …/config` redacts credentials written inline in URLs. Each operation is a
  fixed argv of the `vaultline` binary with typed, checked parameters;
  no endpoint takes a command, and config writes are off unless
  `--allow-config-write`, then limited to retention, schedules and
  verification settings, so commands in the file cannot be changed. The
  image runs as a non-root user with a read-only root possible, holds
  no binary, configuration or secret, and sends a strict CSP. The page
  renders server data as text only.
- **Residual risk**: the token holder can run backups, verifications
  and restores (with overwrites when asked) as the user running
  `serve`. No TLS: remote use needs a reverse proxy or an SSH tunnel.
  On Windows the token file's ACL is not checked.
- **Status**: enforced — `tests/serve.rs` (token, Host, malformed
  requests, refused parameters, config-write rules), the parser's unit,
  mutation and fuzz tests, and the CI smoke of the image
  ([dashboard.md](dashboard.md#tests)).
- **Dashboard 2.0** (ADR-015) replaces the token page: the browser
  signs in with an account and never sees the token. Its own threat
  model, defenses and tests are in
  [dashboard-2/SECURITY.md](dashboard-2/SECURITY.md).

## Hostile configuration input

- **Threat**: malformed or adversarial configuration files crashing the
  parser or validator (panics are not diagnostics).
- **Boundary**: `config::parse_str` / `config::validate`.
- **Defense**: a 10 MiB file-size limit at load with a clear error, and
  a deterministic mutation harness (seeded byte flips/insertions/
  deletions over the valid template) asserting the parser and validator
  never panic — errors are the contract.
- **Status**: enforced — 2000 seeded mutation rounds in the unit suite.

## Corrupted backups

- **Threat**: silent corruption (FAST '08 measured it at material rates)
  turns "backup created" into false confidence.
- **Boundary**: the verification policy.
- **Defense**: the tiered verification levels L1–L6 (ADR-003) — engine
  integrity checks, restore rehearsal, and the full disaster-recovery
  test — with `doctor`/`status` reporting the last-known level per
  snapshot and the verification schedule executing it.
- **Status**: enforced — L1–L6 execute on demand and on schedule (L6
  is the full recovery rehearsal, ADR-006), the reached level is
  recorded durably, and the disaster scenario is pinned by tests. The
  vanished-source defense (ADR-007) guarantees a backup never claims a
  source it did not capture: missing paths abort before the engine
  runs.

## Reliability of destructive actions (ADR-007)

- **Threat**: a crashed run wedging every future run (stale lock), a
  vanished source producing a silently-incomplete snapshot, or a
  rehearsal colliding with another snapshot's layout.
- **Boundary**: the state lock, the backup pre-flight, the rehearsal
  executor.
- **Defense**: locks are reclaimed only on evidence of the holder's
  death (liveness probe; unanswerable counts as alive); capture paths
  are existence-checked before the engine runs; staging and promotion
  both live under the per-snapshot rehearsal directory.
- **Status**: enforced and integration-tested (live-holder refusal,
  dead-holder reclaim, vanished-source abort, rehearsal isolation).
  Corrected in the ADR-011 round: a lock written by a real run records
  the holder's start time, and for a dead holder that probe has no
  answer. Until then the silence counted as "alive", so a crashed run's
  lock was never reclaimed (the dead-holder test only covered the
  pid-only lock shape). Now a pid that no longer exists is dead;
  start-time comparison applies to live pids only. Regression test:
  `a_crashed_holder_with_a_recorded_start_time_is_reclaimed`.

## Destructive actions (prune)

- **Threat**: retention deletes the wrong snapshots (misconfigured
  policy, a bug in the bucket computation) and the data is gone.
- **Boundary**: `vaultline backup prune`.
- **Defense**: safe by default — without `--apply` nothing changes, and
  every decision prints with its reasons for human review first. With
  `--apply`: only snapshots the state file records are ever considered;
  the engine listing is cross-checked before any `forget` (an id the
  engine no longer holds is noted, never blindly sent); snapshot
  records are never rewritten — the outcome is appended to the
  operations record, so what was deleted and why stays auditable.
  The forget is recorded before `restic prune` runs, and a reclamation
  that does not finish stays pending and is retried (ADR-012). An
  interrupted cleanup therefore never leaves the state claiming
  snapshots the engine no longer holds.
- **Status**: enforced and integration-tested (dry-run purity, applied
  idempotence, the recorded outcome, a failed reclamation reported,
  recorded and retried, an unrecorded forget recorded).

## Removing repository locks (`backup unlock`)

- **Threat**: a lock of a running operation is removed, and a prune
  then deletes data that operation still writes or reads.
- **Boundary**: `vaultline backup unlock`.
- **Defense**: restic's own `unlock` only, never `--remove-all`, and no
  lock file is deleted by Vaultline. restic removes a lock only if it
  was not refreshed for 30 minutes, or if it came from this host and
  its process is gone. Vaultline's state lock makes the command refuse
  while another Vaultline operation runs on this host. Remaining locks
  are reported with their holder, with exit 1. The command never runs
  automatically.
- **Residual risk**: an operation on another machine that is stalled
  (not dead) for more than 30 minutes looks stale to restic. The docs
  tell operators never to unlock while any machine may use the
  repository.
- **Status**: integration-tested: a crashed holder's lock is removed, a
  live holder's lock survives and is reported, the command refuses
  while a Vaultline run is live, a wrong password is never printed, and
  a missing repository is never created.
