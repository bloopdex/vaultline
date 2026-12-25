# Verification

A backup that **completed** made a snapshot. A backup that is
**verified** has been checked to a stated level: the repository is
intact, the files restore and match, the databases restore, or the whole
application can be rebuilt. Vaultline keeps the two apart. Every
snapshot records the highest level it reached, and `status` reports
both.

## The levels

| Level | Proves | Where it runs |
|---|---|---|
| L1 | the backup command succeeded | `backup run` |
| L2 | repository integrity (`restic check`) | `backup run`, when the policy's level is 2 or higher |
| L3 | the repository still holds the recorded snapshot | `backup verify` |
| L4 | the file sources restore, and their content matches the live files | `backup verify`, level 4 or higher |
| L5 | SQLite databases restore and pass `PRAGMA integrity_check` | `backup verify`, level 5 or higher |
| L6 | a full recovery rehearsal, with the app checks | `backup verify`, level 6 |

The policy's `verification.level` (1 to 6) says how far to go.
`backup verify` does not repeat L2: that check belongs to the backup.

### What each level does

- **L1.** `backup run` exited without error. If restic could not read
  some files, the snapshot is recorded as incomplete and the run exits 3
  ([cli.md](cli.md#vaultline-backup-run)). An incomplete backup is
  completed in neither sense.
- **L2.** Right after the backup, `backup run` runs `restic check`
  (without reading the pack data). If the check fails, the run still
  succeeds, warns, and records the snapshot at L1.
- **L3.** `backup verify` lists the repository's snapshots and fails
  when the recorded one is gone. It always does this, whatever the
  policy's level.
- **L4.** The snapshot is restored into a scratch directory, and every
  file under each file source's paths is compared with the live file.
  Any difference fails. The comparison is against the files as they are
  now, so a file changed or added since the backup counts as a mismatch.
  A source path that no longer exists locally is reported and skipped.
- **L5.** Each SQLite database is restored to scratch and checked with
  `sqlite3 … "PRAGMA integrity_check;"`. PostgreSQL, MySQL and MariaDB
  databases get a note instead and are not checked.
- **L6.** The snapshot is restored into
  `<rehearsal.target>/.vaultline-rehearsal/<snapshot-id>/`, with the
  restore procedure's targets mirrored under it, never the live paths.
  Then the app checks run. L6 needs `application.rehearsal.target`.

## `vaultline backup verify`

```sh
vaultline backup verify latest
vaultline backup verify latest --policy hourly
vaultline backup verify shop-1798166521-19c49a14 --json
```

`<snapshot>` is a full id, a unique prefix, or `latest`. A snapshot is
verified with its own policy's level and app checks. With several
policies, `latest` needs `--policy`. The flags are in
[cli.md](cli.md#vaultline-backup-verify).

The output names the level reached and each check:

```
verification reached L3 for snapshot <id>:
  L3: engine still holds snapshot <engine id>
```

`--json` gives `snapshot`, `verification_level_reached` and `checks`
([json.md](json.md)).

A failed level exits 4 (category `verification-failed`). The message
says which level failed, for example `verification FAILED at L4: 2
mismatch(es)`.

## The policy's level and schedule

```yaml
  policies:
    - name: nightly
      schedule: "30 2 * * *"
      retention: { keep_daily: 14 }
      verification:
        level: 4
        schedule: "0 4 * * 0"     # Sundays 04:00 UTC: backup verify latest
```

The schedule runs `backup verify latest` for that policy, from a
systemd timer or `schedule run` ([scheduling.md](scheduling.md)).
Without a verification schedule, only L1 and L2 happen on their own,
during the backup.

## App checks and the L6 rehearsal

```yaml
      verification:
        level: 6
        app_checks:
          - name: shop-check
            command: /usr/local/bin/shop-check   # your own program
            args: ["--quick"]
            timeout: 2m
  rehearsal:
    target: /srv/rehearsal/shop
```

- `command` is a program and `args` its arguments. No shell is used.
- The check runs with the rehearsal root as its working directory, and
  `VAULTLINE_REHEARSAL_DIR` names it.
- Exit 0 passes. Any other exit fails the verification (exit 4), with
  the last lines of the check's stderr as the reason.
- A check has 10 minutes unless `timeout` says otherwise; then it is
  stopped and the command exits 9 ([execution.md](execution.md#time-limits)).

`vaultline restore --verify` runs the same app checks against the
restore target ([cli.md](cli.md#app-checks-adr-006)).

`backup prune --apply` removes the rehearsal directory of each snapshot
it forgets.

## How the level is recorded

- **The state file.** Each snapshot record holds
  `highest_verified_level` and `verified_at`. The level only goes up:
  a later, lower verification does not lower it. `backup list` shows it.
- **Before L6.** The level reached up to L5 is saved before the
  rehearsal starts, so a failed rehearsal does not erase what was
  proven.
- **The history.** Each `backup verify` is a `verify` operation with
  `level_reached`: the highest level that passed, also when a higher
  one then failed. A `backup run` records `level_reached` 1 or 2. A
  `restore --verify` that checked a restored SQLite copy records 5
  ([history-format.md](history-format.md#what-is-recorded)).

```sh
vaultline history --kind verify
```

A snapshot recorded by `state rebuild` starts at L1, because the levels
already reached live only in the old state file
([disaster-recovery.md](disaster-recovery.md)).

## How health uses it

`vaultline status` shows, per policy, the last backup, the last
verification and the last repository check (L2), each with the level it
proved ([health.md](health.md#what-status-shows-for-each-policy)).

| Situation | Health |
|---|---|
| the latest `backup verify` failed | FAIL (`verification-failed`) |
| a scheduled verification has not run | WARN (`verification-overdue`) |
| a verification of the latest snapshot failed after it was made | `recoverable: no` |

A backup that only completed is not reported as verified: `last
verified` stays empty until a `backup verify` succeeds.
