# VPS setup — SFTP (or FTP/FTPS) storage, scheduling, and recovery

The practical walkthrough for running Vaultline on a Linux VPS: storing
snapshots on a second server over **SFTP**, scheduling with systemd
timers, and recovering when the VPS itself disappears.

> **Prefer SFTP over FTP.** SFTP is authenticated and encrypted over SSH,
> with server-key verification. Use `vaultline init --template sftp`
> below. If the storage server offers **only** FTP, Vaultline supports
> it too (ADR-011) — use FTPS (`tls: explicit` or `implicit`), never
> plaintext if you can avoid it. See [FTP and FTPS](#ftp-and-ftps) at
> the end. **FTPS is not SFTP**: FTPS is FTP wrapped in TLS
> certificates; SFTP is a part of SSH.

## 1. Install

```sh
sh -c "$(curl -fsSL https://github.com/bloopdex/vaultline/releases/download/v3.0.0/install.sh)"
vaultline version
```

Requirements on the VPS: a `restic` binary, 0.17.1 or
newer (Ubuntu 24.04's package is older: install upstream restic, see
[restic-compatibility.md](restic-compatibility.md)), and the dump tools for
any databases your definition declares (`pg_dump`/`psql`, `mysqldump`
per `docs/cli.md`'s tool table).

## 2. Initialize — the sftp template

```sh
cd /etc/vaultline            # or wherever the definition should live
vaultline init --name my-app --template sftp
```

`vaultline init` alone prompts interactively for the name and the
backend; with `--template sftp` it is scriptable. It writes
`vaultline.yml` and refuses to overwrite an existing file.

## 3. Configure

Edit `vaultline.yml`. The sftp template comes with the minimal working
shape; the fields to set are marked `# CHANGE`:

```yaml
application:
  name: "my-app"
  sources:
    files:
      - name: uploads
        paths:
          - /srv/my-app/uploads       # CHANGE: your real paths
  storage:
    kind: sftp
    host: backup.example.com          # CHANGE: the SSH server
    port: 22
    user: vaultline                   # CHANGE: the SSH user
    path: /srv/backups                # CHANGE: the remote repository directory
    # key_file: /root/.ssh/id_backup        # recommended: the private key
    # known_hosts: /etc/ssh/ssh_known_hosts  # recommended: server-key verification
    password_env: RESTIC_PASSWORD_MY_APP
```

Credentials are **environment-variable names, never literals**:

```sh
# The repository password (write it down somewhere safe — it decrypts
# everything).
export RESTIC_PASSWORD_MY_APP='...'
```

For the SFTP connection itself: without `key_file`, the native ssh client
uses the agent or `~/.ssh/config` (the user Vaultline runs as must be
able to log in non-interactively — `ssh-copy-id` an identity, or declare
`key_file`). Declaring `known_hosts` verifies the server key against
that file **only**: an unknown or changed key fails, whatever
`~/.ssh/config` says, and Vaultline never adds a key to the file.

Set up the trust once, and check the fingerprint out of band (for
example, against the provider's console) before you trust it:

```sh
ssh-keygen -t ed25519 -N '' -f /root/.ssh/id_backup      # the backup key (no passphrase)
ssh-copy-id -i /root/.ssh/id_backup.pub vaultline@backup.example.com
ssh-keyscan -p 22 -t ed25519 backup.example.com > /etc/vaultline/known_hosts
ssh-keygen -lf /etc/vaultline/known_hosts                 # compare this fingerprint
```

Passwords are not supported for SFTP (use a key). For a
passphrase-protected key, load it into `ssh-agent` and omit `key_file`.
Every sftp connection gets a 30-second connect timeout and keepalives,
so a dead server fails in about a minute instead of hanging the run.

## 4. Validate

```sh
vaultline validate
# configuration valid: my-app (1 source(s), 0 database(s), 0 volume(s), verification L3, storage sftp, 1 restore step(s))
```

Exit 0 = valid; otherwise every problem is listed at once.

## 5. First backup

```sh
vaultline backup run        # captures sources, creates the snapshot, records it
vaultline backup list       # the recorded snapshots
```

The repository is initialized automatically on first use.

## 6. Verify

```sh
vaultline backup verify latest   # proves the policy level (L3+ cross-check by default)
```

The verification level actually reached is recorded in the state file;
`vaultline backup inspect <id>` shows a snapshot's full record.

## 7. Schedule — systemd timers

Vaultline does not ship a daemon: it generates systemd units from the
definition's schedules (ADR-005). Set `schedule` (backups) and
`verification.schedule` (5-field cron strings, **evaluated in UTC**;
day-of-week `0`/`7` = Sunday, `1-5` = Monday–Friday) in `vaultline.yml`,
then:

systemd services do **not** inherit your shell's environment, so a
variable you `export`ed before `timer install` never reaches a scheduled
run. Each generated service reads its secrets from
`/etc/vaultline/<app>.env` (`EnvironmentFile=`); the unit files never
contain a secret. `timer generate`/`install` print the variable names
that file must define:

```sh
sudo install -d -m 700 /etc/vaultline
sudo install -m 600 /dev/null /etc/vaultline/my-app.env
sudoedit /etc/vaultline/my-app.env   # one KEY=value per line, e.g.
                                     # RESTIC_PASSWORD_MY_APP=...
```

Keep it `root:root` and `0600`. If the file is missing the service
still starts, and `vaultline` fails with the name of the unset variable.

```sh
# Review the units first:
vaultline timer generate --out ./units
# Install + start (needs root; the ExecStart= config path is absolutized):
sudo vaultline timer install --config /etc/vaultline/vaultline.yml --now
systemctl list-timers vaultline-*
```

The generated pairs — `vaultline-my-app.service/.timer` (backup) and
`vaultline-my-app-verify.service/.timer` (verification) — run oneshot
`vaultline backup run` / `vaultline backup verify latest`, are
`Persistent=true` (a missed run fires at boot), and their logs:

```sh
journalctl -u vaultline-my-app.service -n 50
```

(The portable `vaultline schedule run` is the alternative for hosts
without systemd — run it from cron.)

## 8. Retention

```sh
vaultline backup prune      # dry-run: per-snapshot keep/forget with reasons
vaultline backup prune --apply
```

If a run was killed (OOM, reboot) and prune now reports "the repository
is locked by another restic process", make sure nothing else is using
the repository, then run `vaultline backup unlock` (it removes stale
locks only) and prune again. See
[recovering from an interrupted run](cli.md#recovering-from-an-interrupted-run).

## 9. Restore

```sh
vaultline restore latest    # executes the definition's restore procedure
```

Restores never overwrite existing files. Cross-host restores (a fresh
VPS with a different layout) use the configuration's `path_map` and the
`--path-map` flag.

## 10. When the VPS itself disappears

The full runbook is [docs/disaster-recovery.md](disaster-recovery.md) —
including **Step 0**: back up the state file (a copy of
`$VAULTLINE_STATE_DIR/state.json`) offsite along with `vaultline.yml`,
because the state file dies with the VPS. On a fresh VPS: install,
restore the state file and the definition, then `vaultline backup list`
(discovery) and `vaultline restore latest`. If the state file was lost,
`vaultline restore latest --from-engine` recovers straight from the
engine's snapshot list (raw recovery — the definition's restore procedure
is skipped, so the operator picks the pieces).

## FTP and FTPS

Use this only when the storage server offers nothing better (shared
hosting, a NAS, a legacy backup box). Vaultline reaches FTP through
restic's rclone backend (ADR-011), so the host also needs **rclone**:

```sh
apt install rclone          # or point VAULTLINE_RCLONE_BIN at the binary
vaultline init --name my-app --template ftp
```

The template is generated with FTPS. The storage block:

```yaml
  storage:
    kind: ftp
    host: ftp.example.com
    port: 21                      # 990 for implicit FTPS
    user: vaultline
    ftp_password_env: FTP_PASSWORD_MY_APP
    path: backups                 # relative to the login directory; /abs works too
    tls: explicit                 # explicit | implicit | none — required
    password_env: RESTIC_PASSWORD_MY_APP
```

```sh
export FTP_PASSWORD_MY_APP='...'      # the FTP login
export RESTIC_PASSWORD_MY_APP='...'   # the repository password (encryption)
vaultline validate                    # storage ftp (FTPS, explicit TLS)
vaultline doctor                      # probes rclone and the repository
vaultline backup run
```

**What `tls` means:**

| `tls` | Transport | Login and password | Repository contents |
|---|---|---|---|
| `explicit` | FTPS (`AUTH TLS`, usually port 21) | encrypted | encrypted (restic) |
| `implicit` | FTPS on a TLS-only port (usually 990) | encrypted | encrypted (restic) |
| `none` | **plaintext FTP** | **sent in clear text** | encrypted (restic) |

With `tls: none`, anyone who can watch the network can capture the FTP
login and then **delete or replace your backups**; they also see file
names, sizes and timing. restic's encryption keeps the backup *contents*
confidential and detects tampering, but it cannot undo deletion.
Vaultline therefore never defaults to plaintext. `validate` warns, every
command that connects to the repository logs the warning, and the label
reads `ftp (PLAINTEXT — unencrypted)`.

The FTPS certificate is always verified against the system trust store;
there is no option to skip that. For a self-signed server, install its
CA on the host (on Linux, `SSL_CERT_FILE` also works).

**Troubleshooting FTP:**

| Message | Meaning |
|---|---|
| `FTP login rejected` | wrong `user`, or the variable named by `ftp_password_env` |
| `FTPS certificate verification failed` | the server's certificate is not trusted by this host |
| `the FTP server did not answer in time` | wrong host/port, or `tls` does not match the server (an implicit/explicit mismatch stalls until rclone's timeout, 5 minutes by default) |
| `rclone not found` | install rclone or set `VAULTLINE_RCLONE_BIN` |

Timeouts and bandwidth come from rclone's own environment variables,
which Vaultline passes through: `RCLONE_CONTIMEOUT` (connect, default
1m), `RCLONE_TIMEOUT` (idle I/O, default 5m), `RCLONE_BWLIMIT`. A server
that refuses writes for good (permissions, quota) is retried by restic
for about 14 minutes before the run fails, and interrupted uploads leave
partial files that the next applied prune removes. Neither ever becomes
a recorded backup ([limitations](limitations.md)). Passive mode only.
