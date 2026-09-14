# VPS setup — SFTP storage, scheduling, and recovery

The practical walkthrough for running Vaultline on a Linux VPS: storing
snapshots on a second server over **SFTP**, scheduling with systemd
timers, and recovering when the VPS itself disappears.

> **Why SFTP, not FTP.** Vaultline deliberately does **not** support FTP
> or FTPS (ADR-004: plaintext credentials and data by default, no
> resumability guarantees, weak metadata). If you were looking for "FTP",
> SFTP is the drop-in encrypted alternative: same single-port,
> server-based transfer model, but authenticated and encrypted over SSH,
> with server-key verification. Use `vaultline init --template sftp`
> below — the workflow is otherwise identical to what an FTP setup would
> be.

## 1. Install

```sh
sh -c "$(curl -fsSL https://github.com/bloopdex/vaultline/releases/download/v2.0.0/install.sh)"
vaultline version
```

Requirements on the VPS: a `restic` binary (any reasonably recent
version; `apt install restic` on Debian/Ubuntu), and the dump tools for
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
`key_file`). Declaring `known_hosts` verifies the server key instead of
trusting the user's `~/.ssh/known_hosts`.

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
`verification.schedule` (5-field cron strings) in `vaultline.yml`, then:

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
