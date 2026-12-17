# Limitations

Each limitation in the four-part form: what is missing / why / what
happens instead / what would remove it.

The 0.9.0 fix round closed five recorded entries (SFTP
`key_file`/`known_hosts`, the agent-gated SFTP proof, the sidecar's
hardcoded alpine image, the lock's pid-reuse window, and the
named-volume proof's CI skip — see the ADR-002 part 3, ADR-007 and
ADR-008 amendments). What remains:

## Docker-volume direct capture is proven on Unix, not on Desktop VMs

- **What is missing**: the named docker-volume proof exists
  (`named_docker_volume_direct_capture` — a real volume, data written
  through a throwaway container, captured via the resolved mountpoint
  and verified in the repository). It is Unix-gated AND gated on the
  mountpoint being reachable from the test process: on Windows/macOS
  Desktop the mountpoint lives inside the Docker VM. On the hosted CI
  job the proof EXECUTES (the job grants docker-data traversal; the
  first hosted run had recorded the skip — fixed 2026-09-08).
- **Why**: the proof runs wherever the mountpoint is visible; the
  sidecar and pause-first semantics ARE proven everywhere else
  (host-path volumes through real containers — they are exactly the
  remedy for the mountpoint gap).
- **What happens instead**: on Desktop VMs the proof skips with the
  reason named; direct/pause-first captures whose docker-reported
  mountpoint the host cannot reach abort with an error naming the
  sidecar remedy (the pre-flight's Desktop signature); resolution
  failures are explicit operational errors naming the volume.
- **What would remove it**: nothing local — the Desktop-VM gate is
  environmental.

## Lock start-time verification degrades on non-Linux unix

- **What is missing**: the pid-reuse defense (ADR-007) records and
  compares the holder's process start time. Linux reads
  `/proc/<pid>/stat`; Windows asks PowerShell for `StartTime`. On
  other unix (macOS, BSD) there is no probe, so the lock degrades to
  the pre-0.9.0 liveness-only behavior: a reused pid there would read
  as a live holder until manual removal.
- **Why**: the product targets Linux VPSes; adding per-BSD OS APIs for
  a fail-safe degradation path is not worth the surface.
- **What happens instead**: liveness-only verification (the previous,
  accepted contract); the fail-safe discipline is unchanged (an
  unanswerable probe never reclaims).
- **What would remove it**: a probe for the target unix (e.g. `ps -o
  lstart=` with format normalization).

## Unmapped cross-platform targets follow the OS's interpretation

- **What is missing**: a restore target that matches no path-map entry
  resolves per the operating system's own path rules — a Unix target
  like `/srv/app` on Windows means the current drive's root
  (`C:\srv\app`).
- **Why**: the target set is per-host; the map is the operator's
  control, and the OS interpretation is the standard behavior of every
  path-based tool.
- **What happens instead**: the declared path map (configuration +
  `--path-map`) translates declared production prefixes into this
  host's layout — longest prefix wins, CLI entries break ties; the
  dry-run plan shows each mapping explicitly. Content location is
  platform-independent (backslash/drive normalization), so a snapshot
  made on either OS is found on either OS.
- **What would remove it**: nothing to remove — the map IS the
  cross-platform restore (ADR-008).

## Pre-Phase-8 snapshots have no recorded volume capture path

- **What is missing**: snapshots recorded before v0.8.0 carry no
  `path` on their volume manifest entries; their restores resolve the
  volume on the restore host (which may not be the capture host).
- **Why**: the recorded capture path (ADR-008) is a new additive state
  field; old state files are honored as-is, not rewritten.
- **What happens instead**: the restore falls back to the restore
  host's resolution of the volume name — correct whenever the hosts
  resolve it identically (the same-host case, and host-path volumes).
- **What would remove it**: a fresh backup records the path; the
  fallback stays for the old records.

## FTP: a permanent server-side refusal surfaces only after restic's retry window

- **What is missing**: a fast failure when an FTP server refuses writes
  for good (permissions, quota, a full disk).
- **Why**: restic reaches FTP through rclone's `serve restic` bridge,
  which reports the refusal as an HTTP 500 — a transient error to
  restic, which retries it for its whole retry window. Measured
  2026-12-17 (restic 0.20.0, rclone 1.76.1, a read-only server): the run
  failed after **~14 minutes** (864 s). restic exposes no flag to
  shorten that window. (sftp does not have this delay: restic's sftp
  backend reports permission errors as permanent, and fails at once.)
- **What happens instead**: the run fails after the window with
  restic's error; nothing is recorded, and no snapshot exists on the
  server (`ftp_write_refused_records_nothing` asserts that while the
  engine is still retrying). Unreachable servers, rejected logins, and
  untrusted certificates fail fast — those errors stop rclone itself.
- **What would remove it**: restic classifying the rclone bridge's
  errors as permanent, or a retry-window option in restic.

## FTP: interrupted uploads leave partial files until a prune

- **What is missing**: atomic publication of each uploaded file.
- **Why**: rclone writes FTP uploads directly under their final names
  (probed: a crash left a truncated pack under its content-hash name).
- **What happens instead**: the partial file is never part of a backup.
  restic references a pack only from an index written after the upload,
  and writes the snapshot file last; Vaultline records a snapshot only
  after restic exits 0 with a summary. The next run succeeds, and
  `check --read-data` passes (`ftp_interrupted_upload_never_becomes_a_backup`).
  The orphan occupies space until the next `vaultline backup prune --apply`
  that runs `restic prune`: one that forgets a snapshot, or one that
  retries an earlier unfinished reclamation (ADR-012). A prune with
  nothing to forget or retry does not run `restic prune`, because that is
  a full repository scan under an exclusive lock.
- **What would remove it**: an upload-to-temp-then-rename mode in
  rclone's restic bridge.

## A crashed run leaves restic's repository lock until `backup unlock` (every backend)

- **What is missing**: *automatic* removal of the engine's stale lock.
  Vaultline reclaims ITS state lock after a crash (ADR-007); restic's
  lock inside the repository stays until the operator removes it.
- **Why**: removing a lock is safe only when nothing uses the repository
  from any machine, and only the operator knows that. restic treats a
  lock from another host as stale after 30 minutes without a refresh,
  so an automatic unlock could remove the lock of an operation that is
  stalled, not dead (ADR-012).
- **What happens instead**: backups keep working (they take a shared
  lock). The inline L2 check fails and the snapshot is honestly recorded
  at L1, with a warning, and `backup prune --apply` fails. Both errors
  say "locked by another restic process (… locked by PID … on HOST …)"
  and point to `vaultline backup unlock`. That command runs restic's own
  `unlock`, removes stale locks only, and reports any lock that remains
  (see [cli.md](cli.md#recovering-from-an-interrupted-run)).
- **What would remove it**: nothing planned; the explicit command is the
  design.

## FTP: passive mode only; FTPS trust comes from the system store

- **What is missing**: active-mode FTP, and a per-configuration CA file
  for FTPS.
- **Why**: rclone's FTP backend has no active mode (it uses EPSV with
  PASV fallback). Certificates are verified by Go's TLS stack: on Linux
  `SSL_CERT_FILE` / the system store, on Windows the system store only.
- **What happens instead**: active-only servers cannot be used. A
  self-signed FTPS server must have its CA installed in the trust store.
  Verification is never skipped.
- **What would remove it**: upstream rclone support; a `ca_file` field
  would need rclone support too.

## SFTP: no password authentication; passphrase keys via ssh-agent

- **What is missing**: SFTP password logins, and a passphrase for
  `key_file`.
- **Why**: restic drives the native ssh client non-interactively
  (`BatchMode=yes` once `key_file`/`known_hosts` is declared); a
  password would need `sshpass` or an `SSH_ASKPASS` helper (ADR-011).
- **What happens instead**: key authentication — `key_file` with an
  unencrypted key, or a passphrase-protected key loaded into
  `ssh-agent` (omit `key_file`, or keep it and load the same identity).
  The agent path is OpenSSH's own mechanism and is not exercised by
  Vaultline's tests.
- **What would remove it**: an askpass design, if a deployment can only
  use passwords.

## restic's progress and retry messages are invisible until it exits

- **What is missing**: live visibility into a long or retrying engine
  run.
- **Why**: the engine adapter collects restic's output when the process
  exits (`Command::output`), then classifies it.
- **What happens instead**: the final error carries restic's last lines
  and a diagnosis; during the run nothing is logged. Combined with the
  FTP retry window above, a failing FTP run is silent for minutes.
- **What would remove it**: streaming restic's stderr into Vaultline's
  log as it arrives (a roadmap item).

## PostgreSQL: pg_dump/pg_restore must match the server's major version

- **What is missing**: tolerance for a client that is newer than the
  server. Since PostgreSQL 17, pg_dump writes `SET transaction_timeout = 0`
  into every archive. A server at version 16 or older rejects it, and
  pg_restore then exits non-zero even when the rest of the restore
  succeeded.
- **Why**: Vaultline cannot tell a harmless pg_restore error from a real
  one, so any non-zero exit fails the `restore_database` step. That is
  the conservative choice for a recovery tool.
- **What happens instead**: the restore reports `pg_restore failed for
  database "<name>"` with pg_restore's own message (here,
  `unrecognized configuration parameter "transaction_timeout"`). Content
  restored by earlier steps stays, and Vaultline never overwrites.
- **How to avoid it**: install the pg_dump/pg_restore matching the
  server's major version, and point `VAULTLINE_PGDUMP` /
  `VAULTLINE_PGRESTORE` at them. Observed on CI: client 18 against a
  version 11 server fails this way; client 18 against an 18 server
  passes (`postgresql_restore_round_trip`, run 50053037416).
