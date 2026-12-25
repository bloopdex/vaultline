# Health: `vaultline status` and `vaultline doctor`

`status` answers three questions for one application: are its backups
on schedule, is the latest backup proven, and can it be recovered now.
`doctor` checks that the machine can run Vaultline at all. Neither
command changes anything.

The design is [DESIGN D-7](3.0/VAULTLINE-3.0-DESIGN.md) and
[DECISIONS §1](3.0/VAULTLINE-3.0-DECISIONS.md).

## The health states

```
vaultline status [--config <path>] [--json] [--offline]
```

Each policy, and the application as a whole, is in one of four states.
`status` exits with the application's state:

| State | Exit | Meaning |
|---|---|---|
| OK | 0 | nothing below applies |
| WARN | 10 | something needs attention; the data is not known to be at risk |
| FAIL | 11 | the latest backup or verification failed, or backups stopped |
| UNKNOWN | 12 | Vaultline cannot tell: no history, or a file it needs is unreadable |

The application's state is the worst of its reasons, in the order FAIL,
UNKNOWN, WARN, OK. A usage or configuration error still exits 2.

Each reason has a stable `code`:

| Code | State | When |
|---|---|---|
| `no-history` | UNKNOWN | no backup of the policy is recorded |
| `state-unreadable` | UNKNOWN | the state file cannot be read |
| `history-unreadable` | UNKNOWN | the history file cannot be read |
| `backup-failed` | FAIL | the latest backup attempt failed |
| `verification-failed` | FAIL | the latest `backup verify` failed |
| `missed-runs` | WARN, or FAIL for two or more | scheduled backups produced no backup |
| `backup-incomplete` | WARN | the latest backup finished with something missing (exit 3) |
| `backup-interrupted` | WARN | the latest backup was interrupted |
| `completeness-unknown` | WARN | the newest snapshot was rebuilt from the repository, so whether it is complete is not known |
| `verification-overdue` | WARN | a scheduled verification has not run |
| `reclaim-pending` | WARN | the last applied prune forgot snapshots but did not reclaim the space |
| `stale-lock` | WARN | a state lock left by a process that is no longer running |
| `history-damaged` | WARN | history lines were skipped (malformed, torn, or from a newer Vaultline) |

### Missed runs

For a policy with a `schedule`, Vaultline counts the scheduled times
between the end of the last backup that made a snapshot (complete or
incomplete) and 15 minutes ago.
- One such time is WARN; two or more is FAIL ("no successful backup
  since two expected runs").
- A scheduled run that ran and failed counts as missed, because it made
  no backup.
- A backup that is running now covers the scheduled time before it
  started.
- Before any backup succeeded, the count starts at the first recorded
  attempt.

A policy without a `schedule` is never late.

Schedules are evaluated in UTC, like the timers. A daylight-saving
change moves no scheduled time and never counts as a missed run.

A policy with a `verification.schedule` is checked the same way from
its last successful verification (or its first backup). Any overdue
verification is WARN.

## What status shows for each policy

- **last backed up**: the latest successful backup, with the level it
  proved.
- **last verified**: the latest successful `backup verify`, with its
  level.
- **last repository check**: the latest success that proved L2 (`restic
  check`), from a backup or a verification.
- **recoverable**: `yes`, `no` or `unknown`, with the reason.

Each level is shown with what it proves:

| Level | Proves |
|---|---|
| L1 | the backup command succeeded |
| L2 | repository integrity verified (restic check) |
| L3 | snapshot metadata verified |
| L4 | selected files restored and compared |
| L5 | databases restored into a scratch instance and checked |
| L6 | a full recovery rehearsal passed |

### Recoverable

`recoverable` is `yes` only when all of these hold:
- the latest successful backup's snapshot, or a later snapshot of the
  same policy, is in the repository now;
- that snapshot describes itself (it carries the `vaultline` tag and
  manifest);
- no verification of the snapshot failed after it was made.

`status` lists the repository once to check this, read-only and without
a lock.

It is `no` when:
- no backup succeeded;
- a verification of the snapshot failed;
- the snapshot and every later one are gone from the repository.

It is `unknown` when:
- `--offline` was given;
- the repository could not be listed (the reason says why);
- the snapshot is not in the state file;
- the snapshot is a 2.x snapshot without a manifest (the next backup
  fixes this).

`--offline` skips the repository listing. Everything else is computed
from the history and the state file.

### `status --json`

The 2.x fields stay as they were (`application`, `storage`, `snapshots`,
`schedules`, `retention`, `operations`). `health` is added:

```json
"health": {
  "state": "warn",
  "offline": false,
  "reasons": [ { "state": "warn", "code": "reclaim-pending", "message": "…" } ],
  "policies": [
    {
      "policy": "nightly",
      "state": "ok",
      "reasons": [],
      "last_backup": { "op": "…", "at": "…", "outcome": "success", "level": 2, "level_meaning": "…", "snapshot_ids": ["…"] },
      "last_successful_backup": { … },
      "last_verified": null,
      "last_check": { … },
      "missed_runs": 0,
      "recoverable": "yes",
      "recoverable_reason": "snapshot … is in the repository and describes itself"
    }
  ]
}
```

`health.reasons` holds the application-wide reasons; each policy has
its own. In the document, `outcome` is `success` (status ran) and
`exit_code` is the health code (0, 10, 11 or 12).

Messages come from the history, which is redacted when written, and
from the repository listing, which is redacted before it is shown. No
secret is ever printed; a test checks `status --json` and `doctor
--json` for a hostile password in every form after each failure.

## Doctor checks

```
vaultline doctor [--config <path>] [--json]
```

Each check is `ok`, `warning` or `error`. `doctor` exits 1 when a check
errors, and 0 otherwise.

| Check | Errors when | Warns when |
|---|---|---|
| `config` | the configuration does not load | — |
| `restic` | restic is missing or below 0.17.1 | — |
| `tool:<name>` | a dump tool or rclone the configuration needs is missing | — |
| `state` | the state file cannot be read | — |
| `storage` | the repository cannot be listed with the configured credentials | the password variable is unset, or the repository does not exist yet |
| `history` | the history file cannot be read, or its directory is not writable | lines were skipped |
| `clock` | the clock is more than 5 minutes behind the latest history entry | — |
| `systemd` (Linux) | — | — (reports the version, and whether encrypted unit credentials, systemd 250+, are available) |
| `units` (Linux, when installed) | — | an installed unit differs from what `timer install` would write now, or is missing |
| `timer environment` (Linux, when units are installed) | the env file is missing, unreadable, or lacks a secret | the env file is readable by group or others, or this user cannot read it |
| `snapshots` | — | — (counts recorded and pruned snapshots) |

Every detail is redacted before it is printed.

## Not done

- **Notifications.** There is no built-in alert. Run `status` from a
  timer or a monitoring agent and act on its exit code, or use a post
  hook ([execution.md](execution.md#hooks)) to ping a health-check URL.
- **A restic "recommended version" warning.** The design listed one.
  restic 0.17.1 is the only threshold Vaultline has, and below it every
  command refuses to run (exit 8), so there is nothing between the two
  to warn about.
- **The restic repository lock.** `stale-lock` covers Vaultline's own
  state lock. A stale restic lock shows up as `lock-busy` on the next
  operation; `vaultline backup unlock` removes it.
