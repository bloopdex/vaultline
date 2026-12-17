# ADR-011 — FTP/FTPS storage through restic's rclone backend; SFTP hardening

*Status: accepted · recorded 2026-12-17*

## Context

ADR-004 excluded FTP/FTPS "as a preferred backend" and named its own
trigger: "a compatibility adapter would be added only if a concrete
requirement appeared". ADR-009 classified the exclusion BY DESIGN and
ADR-010 kept FTP out of `init`. The product owner has now made FTP a
concrete requirement (the post-2.0 evolution brief): some operators
only have FTP space (shared hosting, NAS appliances, legacy backup
boxes). The trigger has fired.

The engine strategy (ADR-002) and the storage rule (ADR-004: "execution
is delegated to restic's own backends wherever restic already covers the
target") still govern. restic has **no FTP backend**. It does have a
documented `rclone:` backend that spawns `rclone serve restic --stdio`,
and rclone has a maintained FTP/FTPS backend.

Every behavior below was probed empirically on 2026-12-17 against
restic 0.20.0 and rclone 1.76.1 (Windows, loopback `rclone serve
ftp`/`serve sftp` servers) before any code was written.

## Decision — FTP

**`storage.kind: ftp` is a restic repository on an FTP/FTPS server,
reached through restic's `rclone:` backend.** No Rust FTP client, no new
crate dependency. rclone becomes a runtime requirement **only** for
`kind: ftp` (an external binary like restic itself, located through
`VAULTLINE_RCLONE_BIN` or `PATH`).

The configuration:

```yaml
storage:
  kind: ftp
  host: ftp.example.com
  port: 21
  user: backup
  ftp_password_env: FTP_PASSWORD_MY_APP   # the FTP login password (env var name)
  path: backups                            # remote directory holding repositories
  tls: explicit                            # explicit | implicit | none — REQUIRED
  password_env: RESTIC_PASSWORD_MY_APP     # the restic repository password
```

1. **`tls` is required, with no default.** `explicit` (FTPS via
   `AUTH TLS`, usually port 21), `implicit` (FTPS on a TLS-only port,
   usually 990) or `none` (plaintext). Nothing is guessed. A plaintext
   choice is a deliberate act and stays visible: `tls: none` produces a
   validation warning (`vaultline validate`) and a `warn` log line on
   **every** command that touches the repository. Certificate
   verification is always on; there is **no** option to disable it.
   Self-signed servers need their CA in the system trust store
   (`SSL_CERT_FILE` on Linux).
2. **The remote is built on the fly, with every non-secret setting in
   the connection string.** The repository is
   `rclone::ftp,host="…",port=…,user="…",tls=…,explicit_tls=…,no_check_certificate=false:<path>/<repository>`.
   Evidence: rclone's *backend* environment variables override
   *remote-specific* ones. A stray `RCLONE_FTP_HOST=127.0.0.2` in the
   environment redirected a connection configured with
   `RCLONE_CONFIG_<REMOTE>_HOST=127.0.0.1` (the login and password would
   follow it), and a stray `RCLONE_FTP_NO_CHECK_CERTIFICATE=true`
   switched certificate checking off. Connection-string parameters beat
   both (probed: host, port, user, tls, no_check_certificate). The one
   global knob that still disabled verification through the connection
   string, `RCLONE_NO_CHECK_CERTIFICATE=true`, is forced to `false` in
   the child environment. `RCLONE_CONFIG=""` keeps the user's own
   `rclone.conf` out of the picture (probed: without it, a same-named
   section in the file merges into the remote).
3. **The FTP password travels only through the environment.** It is
   read from the variable `ftp_password_env` names, converted to
   rclone's required obscured form by `rclone obscure -` **on stdin**
   (never argv), and handed to rclone as `RCLONE_FTP_PASS` on the child
   process only — the same discipline as `RESTIC_PASSWORD` and the S3
   keys. The obscured form is reversible encoding, not protection, and
   is treated as a secret: never logged, never in an error. Host and
   user are not secret: they appear in the repository string, so
   in restic's own diagnostics.
4. **Passive mode only.** rclone's FTP backend exposes no active-mode
   option (`rclone help backend ftp`, 1.76.1); it uses EPSV with PASV
   fallback. Active-mode-only servers are unsupported, and that is
   documented.
5. **Partial uploads cannot become backups — but they do leave files.**
   Probe: a 300 MB backup over a throttled link, process tree killed
   mid-transfer. rclone writes FTP uploads **directly to the final
   name** (no temp-then-rename): a truncated pack (3 276 800 bytes) sat
   under its final hash name. It was harmless: restic writes a pack
   first, the index that references it afterwards, and the snapshot
   last. No index or snapshot referenced the truncated pack, the next
   backup succeeded, `check --read-data` passed, and `prune` deleted the
   orphan. Vaultline adds its own layer: a snapshot is recorded in
   `state.json` only after restic exits 0 **and** reports a summary
   with a snapshot id. Orphans are reclaimed by the next
   `vaultline backup prune --apply` that forgets a snapshot.
6. **Timeouts are rclone's, bounded and tunable.** A server that
   accepts TCP but never greets fails after rclone's I/O idle timeout
   (default 5 m; probed with `RCLONE_TIMEOUT=5s` → `i/o timeout` in 5 s);
   an unreachable host fails at the dial timeout (default 1 m); a closed
   port fails immediately. Vaultline leaves the environment's
   `RCLONE_TIMEOUT`, `RCLONE_CONTIMEOUT`, `RCLONE_LOW_LEVEL_RETRIES`,
   and `RCLONE_BWLIMIT` alone: they are the documented tuning knobs.

**FTPS is not SFTP.** FTPS is FTP wrapped in TLS (X.509 certificates,
two TCP connections). SFTP is a subsystem of SSH (host keys, one
connection). Vaultline keeps them as separate kinds: `kind: ftp` with
`tls: explicit|implicit` is FTPS; `kind: sftp` is SSH.

**What an attacker sees over plaintext FTP.** Repository contents
stay encrypted and authenticated by restic (AES-256 + Poly1305) before
they leave the host, whatever the transport. An on-path attacker can
still capture the FTP login and password, and with them **delete or
replace repository files**: restic detects tampering, but cannot undo
deletion. They also see file names (content hashes), sizes, and timing.
That is why `tls: none` is never the default and always warns.

## Decision — SFTP hardening

SFTP already shipped (ADR-004, through restic's own `sftp:` backend and
the native OpenSSH client). It is not reimplemented. The probes found
three gaps, closed here:

1. **Host values reach ssh's argv as an option.** restic 0.20.0 passes
   the host as ssh's first argument with no `--` separator (probed with
   an argv-capturing shim: `sftp://user@-oProxyCommand=whoami:22//x`
   → `ssh -oProxyCommand=whoami -p 22 -l user -s sftp`). A configuration
   could therefore hide a command in `host:`. The config author can
   already run commands (quiesce, app checks), so no privilege boundary
   is crossed — but a reviewer reading `host:` would not expect one.
   Validation now rejects hosts that start with `-` or contain
   whitespace, control characters, `@`, `/` or quotes, for `sftp`
   and `ftp`. No real hostname has these.
2. **A declared `known_hosts` is now authoritative.** Vaultline passes
   `-o StrictHostKeyChecking=yes` whenever `known_hosts` is declared, so
   an unknown or changed host key always fails, whatever the user's
   `~/.ssh/config` says (`accept-new` there would have silently trusted
   a first-seen key and *appended it to the declared file*). Without
   `known_hosts`, the user's ssh configuration governs, as before.
3. **Dead connections are detected.** OpenSSH's defaults have no
   keepalive and no connect timeout. Vaultline now passes
   `-o ConnectTimeout=30 -o ServerAliveInterval=15 -o ServerAliveCountMax=4`
   for every sftp storage (also the agent path). A silent peer fails
   in about a minute, instead of holding the state lock until TCP gives
   up.

**Not implemented, deliberately:**

- **SFTP password authentication.** restic's backend drives the
  native ssh client with BatchMode-style non-interactive execution;
  feeding it a password needs `sshpass` (password in argv or a
  file) or an `SSH_ASKPASS` helper — more moving parts and a weaker
  credential than a key. Key authentication (`key_file`, or the agent)
  is the supported path. Revisit if a deployment can only use
  passwords.
- **Passphrase-protected `key_file`.** With `BatchMode=yes` ssh cannot
  prompt. Load the key into `ssh-agent` (the agent path, or `key_file`
  plus a loaded agent identity) — OpenSSH's own mechanism; not
  exercised by Vaultline's tests.

## Consequences

- ADR-004's FTP/FTPS exclusion and ADR-009's BY-DESIGN classification
  are superseded by this record; ADR-010's template list gains `ftp`
  (last in the prompt order — the least-recommended backend).
- The storage adapter functions (`repo_url`, `storage_envs`, and
  `restic_storage_opts` — renamed from `restic_sftp_opts`, because it
  now also carries `rclone.program`) gain one arm each. No new layer,
  no plugin seam: the recovery definitions and the core backup logic
  do not change.
- `vaultline doctor` probes the rclone binary when the storage is ftp.
- Tests: FTP and SFTP security/failure suites run against loopback
  `rclone serve ftp` / `rclone serve sftp` — deterministic, no Docker,
  no public servers. They are gated on restic + rclone (+ the OpenSSH
  client for sftp) and run on the ubuntu CI job (rclone joins its
  apt list).

## Alternatives considered

- **A native Rust FTP client (`suppaftp`) implementing restic's REST
  protocol or a custom artifact upload** — rejected: a parallel storage
  architecture beside restic's repository format. It would have to
  re-solve atomic publication, retries and integrity, which restic
  plus rclone already do. It would also add a TLS stack and a crate
  tree to vet.
- **A named rclone remote via `RCLONE_CONFIG_<REMOTE>_*` variables** —
  the first design; rejected by the precedence probe above (stray
  backend variables redirect the host and disable certificate checks).
- **`tls` defaulting to `explicit`** — rejected: a plaintext-only
  server would fail with a TLS error the user did not ask about, and a
  default of `none` would be insecure. Requiring the choice costs one
  line and is self-documenting.
- **Forcing `StrictHostKeyChecking=yes` on the agent path too** —
  rejected for now: it would override existing users' ssh
  configurations without their declaring anything. Declaring
  `known_hosts` is the opt-in; docs recommend it.

## Revisit conditions

- restic gains a native FTP backend → drop the rclone dependency for
  `kind: ftp` (the configuration does not change).
- rclone changes its precedence rules or its connection-string syntax
  → the unit tests pinning the repository string, plus the stray-variable
  integration test, are the contract.
- A deployment that can only use SFTP passwords → revisit the askpass
  design.
