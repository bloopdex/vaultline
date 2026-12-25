# Quickstart

From nothing to a verified backup and a restore, with a repository in a
local directory. It takes about ten commands. You need the `vaultline`
binary and restic 0.17.1 or newer ([install.md](install.md)).

The example application is `shop`. Its files are in `/srv/shop/uploads`
and the repository goes to `/var/backups/shop`. Use your own paths, and
run as a user who can read the files and write the repository
directory.

## 1. Write a configuration

```sh
vaultline init --name shop --template local
# wrote vaultline.yml (… bytes); configuration valid
```

`init` writes a commented `vaultline.yml` and checks that it is valid.
It never overwrites an existing file. Without a terminal, `--template`
is required ([cli.md](cli.md#vaultline-init)).

## 2. Edit it

Open `vaultline.yml` and change the values marked `# CHANGE`. For this
template that is:

```yaml
  sources:
    files:
      - name: uploads
        paths:
          - /srv/shop/uploads            # the files to back up
  storage:
    kind: local
    path: /var/backups/shop              # the repository directory
    password_env: RESTIC_PASSWORD_SHOP   # the variable that holds the password
  restore:
    steps:
      - restore_files:
          source: uploads
          target: /srv/shop/uploads      # where a restore puts them
```

The template has one policy, `default`, with retention rules and
verification level 3. Every field is in [config.md](config.md).

## 3. Validate

```sh
vaultline validate
# configuration valid: shop (1 source(s), 0 database(s), 0 volume(s), verification L3, storage local, 1 restore step(s))
```

On failure every problem is listed, each with its field path, and the
exit code is 2.

## 4. Set the password

```sh
export RESTIC_PASSWORD_SHOP='a long random password'
```

The password encrypts the repository. Keep a copy somewhere safe:
without it the snapshots cannot be read. The configuration only names
the variable. A file, a systemd credential or a command can supply the
password instead ([credentials.md](credentials.md)).

## 5. Back up

```sh
vaultline backup run
vaultline backup list
```

The first run creates the repository. Because the policy's level is 3,
the run also checks the repository (`restic check`, L2) and records the
snapshot at L2. If that check fails, the snapshot is recorded at L1 and
the run warns.

## 6. Verify

```sh
vaultline backup verify latest
```

This proves the snapshot at the policy's level: L3 checks that the
repository still holds the recorded snapshot. A higher level restores
files to a scratch directory and compares them
([verification.md](verification.md)). The level reached is recorded,
and `backup list` shows it.

## 7. Check the health

```sh
vaultline status
```

`status` shows the last backup and verification with the level each
proved, and whether the application is recoverable now. Its exit code
is the health: 0 OK, 10 WARN, 11 FAIL, 12 UNKNOWN
([health.md](health.md)).

## 8. Preview a restore

The procedure restores to `/srv/shop/uploads`, where the files still
are. A restore never overwrites by default, so the preview would show a
conflict for each file. Map the target somewhere empty instead:

```sh
vaultline restore latest --preview --path-map /srv/shop/uploads=/tmp/shop-restore/uploads
```

The preview lists the steps, the files to create, and any conflict,
overwrite or skip. It writes nothing. It is recorded in the history as
`restore-preview` ([restore.md](restore.md#preview-output)).

## 9. Restore

```sh
vaultline restore latest --path-map /srv/shop/uploads=/tmp/shop-restore/uploads
```

restic restores the snapshot into a staging directory,
`./vaultline-restore/.vaultline/<id>/`, and Vaultline then copies
exactly the planned files to `/tmp/shop-restore/uploads`. Pass
`--target` to stage elsewhere. A staging directory inside a backed-up
source is refused. Overwriting existing files needs `--overwrite` and
`--yes` ([restore.md](restore.md)).

## 10. Schedule it

Add schedules to the policy. They are 5-field cron expressions, in UTC:

```yaml
  policies:
    - name: default
      schedule: "30 2 * * *"            # back up at 02:30 UTC
      verification:
        level: 3
        schedule: "0 4 * * 0"           # verify on Sundays at 04:00 UTC
```

On a Linux host with systemd, move the configuration to a fixed place,
put the secrets in the root-only file the units read, and install the
timers:

```sh
sudo install -d -m 700 /etc/vaultline
sudo cp vaultline.yml /etc/vaultline/vaultline.yml
sudo install -m 600 /dev/null /etc/vaultline/shop.env
sudoedit /etc/vaultline/shop.env      # RESTIC_PASSWORD_SHOP=...
VL="$(command -v vaultline)"
sudo "$VL" timer generate --config /etc/vaultline/vaultline.yml --out ./units   # review them
sudo "$VL" timer install --config /etc/vaultline/vaultline.yml --now
systemctl list-timers 'vaultline-*'
```

`timer install` enables the timers; `--now` also starts them. The units
run the binary that wrote them, with the configuration's absolute path.
They have no `User=` line, so they run as root, with root's state
directory unless the env file sets `VAULTLINE_STATE_DIR`. Without
systemd, run `vaultline schedule run` from cron. Both are explained in
[scheduling.md](scheduling.md).

## Next

- Retention: `vaultline backup prune`, then `--apply`
  ([retention.md](retention.md)).
- A remote repository over SFTP: [vps.md](vps.md).
- When the host is lost: [disaster-recovery.md](disaster-recovery.md).
