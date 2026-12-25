# Limitations

Each limitation in the four-part form: what is missing / why / what
happens instead / what would remove it.

The 0.9.0 fix round closed five recorded entries (SFTP
`key_file`/`known_hosts`, the agent-gated SFTP proof, the sidecar's
hardcoded alpine image, the lock's pid-reuse window, and the
named-volume proof's CI skip — see the ADR-002 part 3, ADR-007 and
ADR-008 amendments). What remains:

## The dashboard needs a TLS proxy

`vaultline serve` and Vaultline Dashboard speak plain HTTP. The
dashboard has accounts, roles and sessions, but refuses requests that
did not come over HTTPS through a trusted reverse proxy (loopback
excepted), so remote use needs that proxy
([dashboard.md](dashboard.md#running-it-behind-a-reverse-proxy)).
`serve` itself still knows one token. Operations show their elapsed
time and their result, not per-file progress. Notifications are shown
in the page only; nothing is sent by email or webhook. On Windows a cancelled operation is ended with its
process tree and cannot record its own interruption; the next command
records it.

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

## A second signal or SIGKILL skips cleanup

- **What is missing**: cleanup after a forced stop. The first SIGTERM
  or Ctrl-C stops the running program and runs the normal cleanup
  ([execution.md](execution.md#signals)). A second signal exits at
  once, and SIGKILL cannot be handled.
- **Why**: a second signal is the way to stop a cleanup that hangs.
- **What happens instead**: a pause-first writer container can stay
  paused, staged database dumps stay in the temporary directory
  (created owner-only, 0700, on unix), the history keeps an unclosed
  operation, and restic may keep its repository lock.
- **How to recover**: `docker unpause <container>`; remove the
  leftover `.tmp*` staging directories from the temporary directory;
  `vaultline backup unlock`. The next operation closes the history
  entry as interrupted.

## On Windows a time limit stops only the direct child

- **What is missing**: process-tree termination on Windows. When a
  limit is reached or Ctrl-C arrives, Vaultline terminates the program
  it started, but not the programs that program started.
- **Why**: Windows has no SIGTERM, and terminating a whole tree needs
  job objects, which Vaultline does not use.
- **What happens instead**: restic and the dump tools are stopped. With
  ftp storage, the rclone that restic started can keep running until
  its connection ends. A hook or app check written as
  `["cmd", "/C", ...]` or a script can leave its children running.
- **How to avoid it**: point hooks and app checks at the program
  itself, not at a shell wrapper.

## The restore plan is checked twice, not locked

The restore plans every destination, then restores the snapshot into
staging (which can take hours), then checks each entry again just
before writing it. A file that appears in between stops the restore
with an error, and that file is untouched. What is not prevented is a
change in the instant between that last check and the write: a local
user who can write into the destination tree can race it. Restore into
a directory only trusted users can write to.

Other limits of the plan:
- it is computed from a full `restic ls` listing held in memory, so a
  snapshot with millions of entries costs memory in proportion;
- paths are compared lexically (`..` resolved, symlinks not followed;
  case-insensitive on Windows). A destination reached through a
  symlink above the step's target is not recognized as the state
  directory or the repository;
- only a local repository is known by path. An SFTP repository on the
  same host is not refused as a destination;
- a selective restore of anything but a file source stages the whole
  snapshot, and so does a selected path containing `*`, `?`, `[` or
  `\` (restic would read it as a pattern). The plan still promotes only
  the selected paths;
- promoted files get the restore time as their modification time;
- docker volumes and server databases are not in the plan
  ([restore.md](restore.md#not-in-30)).

## `backup list` shows snapshots a prune forgot

- **What is missing**: a forgotten marker. `backup list` (text and
  `--json`) and `restore <id> --dry-run` include snapshots that an
  applied `backup prune` forgot. `status` counts them as pruned.
- **Why**: snapshot records are immutable and a prune is recorded
  separately; the listing does not consult the prune records. Found in
  the 2.0.2 release smoke; present since prune was added.
- **What happens instead**: a restore of such a snapshot fails when
  restic does not find it. Nothing is deleted or overwritten.
- **How to check**: `vaultline status` gives the pruned count; the
  `prunes` records in the state file name the forgotten snapshots.

## Health checks are plain HTTP only

- **What is missing**: HTTPS for `wait_healthy`.
- **Why**: Vaultline has no TLS client, and adding one is a new
  dependency, not a patch-release change.
- **What happens instead**: since 2.0.2 an `https://` URL is a
  validation warning and the restore refuses it before probing. Before,
  it was probed as plain HTTP on port 80, which checks a different
  endpoint than the one declared.
- **How to avoid it**: point the check at the application's local plain
  HTTP port (e.g. `http://127.0.0.1:3000/health`).

## Downgrading below 2.0.1 erases newer state fields

- **What is missing**: preservation of unknown state fields (audit M4).
  A binary rewrites `state.json` with only the fields it knows.
- **Why**: 2.0.0 and earlier are released and cannot be changed.
- **What happens instead**: running 2.0.0 after 2.0.1 or 2.0.2 drops
  fields such as a pending reclamation (`reclaimed: false`) or a
  partial backup's `incomplete` list. 2.0.2 adds no state fields, so
  moving between 2.0.1 and 2.0.2 loses nothing. Every 2.x binary
  refuses a state file whose `version` is not 1, so a future state
  version is refused rather than erased.
- **Rule for the 2.0.x line**: a maintenance release that must add a
  state field bumps the state version instead, so older binaries refuse
  the file. Do not downgrade below 2.0.1; it also reintroduces the
  password disclosure (GHSA-qhhv-hjvj-4pwq).

## Database dumps are held in memory; mysqldump output is not validated

- **What is missing**: streaming the dump to disk, and a format check
  of `mysqldump` output like the `PGDMP` header check for pg_dump.
- **Why**: the dump is captured from the tool's stdout in one piece,
  then written to the staging file. Streaming changes the capture path
  (3.0 design D-5, `backup --stdin-from-command`).
- **What happens instead**: a dump needs as much free memory as its
  size. A mysqldump that exits 0 is trusted.

## A declared `known_hosts` does not exclude the system-wide file

- **What is missing**: making the declared file the only source of
  trusted host keys.
- **Why**: ssh consults `GlobalKnownHostsFile` and `KnownHostsCommand`
  as well. Disabling them portably is not possible:
  `KnownHostsCommand=none` is unknown to OpenSSH before 8.5, which
  would break SFTP there.
- **What happens instead**: a key listed in `/etc/ssh/ssh_known_hosts`
  (or returned by a configured command) is also accepted. Both are
  controlled by the host's administrator.

## Git, database and sidecar sources re-read every file on each run

- **What is missing**: restic's parent-snapshot shortcut for
  applications with a git mirror, a database or a sidecar-captured
  volume.
- **Why**: those sources are staged in a new temporary directory on
  each run, so the snapshot's path set differs every time and restic
  finds no parent. It then reads and hashes every file again, including
  the file sources. Deduplication still applies: nothing is stored
  twice, but backup time grows with the total size, not the change.
  This has been so since 2.x. The manifest staging path, which 3.0 adds
  to every snapshot, is fixed per application and policy.
- **What happens instead**: each backup takes as long as a first
  backup's read pass.
- **How to avoid it**: put large file trees in an application of their
  own, without git, database or sidecar sources.

## Git mirrors carry the remote URL into the snapshot

- **What is missing**: stripping credentials from a mirrored remote.
- **Why**: a mirror clone records its remote in its own `config`, and
  that file is part of the captured repository.
- **What happens instead**: a token written inline in `remote:`
  (`https://user:token@host/…`) is stored, restic-encrypted, in every
  snapshot, and is visible in process listings while git runs. Error
  messages redact it (since 2.0.2), and so does the local API's
  `GET …/config`, which then refuses to write that file (3.0).
- **How to avoid it**: keep tokens out of the URL; use a git credential
  helper or an SSH deploy key.
