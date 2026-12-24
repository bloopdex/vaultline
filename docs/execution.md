# Execution: time limits, signals, retries and hooks

Every program Vaultline starts (restic, rclone, database dump and
restore tools, docker, quiesce commands, app checks, hooks, systemctl)
runs through one helper. The helper applies the rules on this page. A
test fails the build if any other code starts a process.

Execution settings need a version 2 configuration
([config.md](config.md#versions)). They are set per
[policy](policies.md), except the component limits.

```yaml
  policies:
    - name: nightly
      schedule: "30 2 * * *"
      retention: { keep_daily: 14 }
      verification: { level: 2 }
      timeout: 2h                     # limit for the restic backup step
      retry: { attempts: 3, backoff: 30s }
      hooks:
        pre:
          - command: ["/usr/local/bin/maintenance-mode", "on"]
            timeout: 1m               # default 10m
            on_failure: abort         # abort (default) | continue
        post:
          - command: ["/usr/local/bin/maintenance-mode", "off"]
```

Durations are a whole number followed by `s`, `m` or `h` (`30s`, `10m`,
`2h`). A bare number such as `30` is refused when the file is parsed.

## Time limits

| What | Default limit | Set with |
|---|---|---|
| restic backup | none | the policy's `timeout` |
| database dump (`pg_dump`, `mysqldump`, sqlite) | none | the database's `timeout` |
| quiesce command | 10 minutes | the source's `quiesce.timeout` |
| app check (verification) | 10 minutes | the check's `timeout` |
| hook | 10 minutes | the hook's `timeout` |
| rclone password obscuring, `docker unpause` | 1 minute | not settable |
| other restic calls (prune, check, restore, snapshots) | none | not settable |

When a limit is reached, Vaultline stops the program:

1. On Linux and macOS it sends SIGTERM, waits a grace period, then
   kills the program if it is still running. The grace period is 30
   seconds; the `VAULTLINE_STOP_GRACE_SECONDS` environment variable
   changes it.
2. On Windows the program is terminated at once (there is no SIGTERM).
   Only that program is terminated: programs it started itself keep
   running. A hook written as `["cmd", "/C", ...]` can leave its own
   children behind.

The command then fails with exit code 9 and category `timeout`. The
message names the program and the limit ("restic exceeded its time
limit of 2h and was stopped"). The history records the operation as
`failed`, category `timeout`.

A database's `timeout` is new in 3.0, and so are the 10-minute limits
on quiesce commands and app checks. In 2.x those ran without a limit
(see the [migration guide](migration-3.0.md)).

## Signals

SIGTERM and SIGINT (Ctrl-C) on Linux and macOS, and Ctrl-C, Ctrl-Break
or closing the console on Windows, interrupt the running command:

- the program running at that moment is stopped as above (SIGTERM,
  grace, kill);
- no new program is started after the signal;
- cleanup runs as it does after a failure: a pause-first container is
  unpaused and staged database dumps are deleted;
- the history records the operation as `interrupted`, the state lock
  is released, and Vaultline exits 130 with category `interrupted`.

Vaultline records `interrupted` whatever restic's own exit code is: a
restic that exits 0 or 1 after the signal still produced an interrupted
operation.

A **second** signal exits 130 at once, without waiting for the program
or running cleanup. SIGKILL cannot be handled. After either, a
pause-first container may stay paused (`docker unpause <container>`),
the history keeps an unclosed operation (shown as `interrupted
(unclosed)` until the next operation closes it), and restic may leave
its repository lock (`vaultline backup unlock`).

restic 0.17 and newer remove their own lock on SIGTERM. A restic killed
after the grace period may leave a stale lock.

## Retries

`retry` re-runs a policy's backup after a **transient** failure.

- **Default:** one attempt, no retry. Retries happen only when the
  policy sets `retry.attempts` (1 to 10).
- **Which failures:** `lock-busy` (exit 5), `storage-io` and `network`.
  Vaultline classifies restic failures by restic's exit code only, and
  restic has no exit code for storage or network errors, so today only
  `lock-busy` is retried. Credentials, configuration, a missing
  repository, a timeout and an interruption are never retried.
- **Never after a snapshot:** once a snapshot is recorded, the attempt
  is not repeated, even if a later step failed.
- **Backoff:** the wait doubles after each failed attempt: `backoff`,
  then twice that, then four times. The default `backoff` is 30
  seconds. A signal during the wait ends the run with exit 130.
- **History:** each attempt is its own operation, with `attempt` 1, 2,
  and so on (`vaultline history --json`). The command's exit code is
  the last attempt's.

## Hooks

A policy's `pre` hooks run before its backup, and `post` hooks after
it, in the order declared.

- **argv only.** `command` is a list: the program, then its arguments.
  No shell is involved. To use one, write it yourself, for example
  `["sh", "-c", "pg_isready && echo ok"]`.
- **Environment:** the scrubbed environment below, without any variable
  the configuration names as a secret (`password_env`,
  `ftp_password_env`, `access_key_env`, `secret_key_env`, `url_env`). A
  hook never sees the repository password.
  - Both phases get `VAULTLINE_OPERATION_ID`: the history operation id
    of this backup.
  - `post` hooks also get `VAULTLINE_OUTCOME`: `success`, `partial` or
    `failed`.
- **Output:** the last three lines of a hook's stderr (or stdout, when
  stderr is empty) are recorded in the history as a reason, with
  secrets redacted: `pre hook /usr/local/bin/maintenance-mode: ok: ...`,
  or `... failed (exit 4): ...`.
- **`on_failure: abort`** (default). A failed `pre` hook stops the
  backup: nothing is captured, the post hooks do not run, and the
  command exits 1 with category `hook-failed`. A failed `post` hook
  stops the post hooks after it.
- **`on_failure: continue`.** The failure is recorded as a reason and
  the next hook or the backup runs.
- **A `post` hook never changes the backup's result.** A backup that
  succeeded still exits 0 when a post hook fails.
- **After an interruption**, no hook runs. The history records "not
  run, interrupted".
- With `retry`, the hooks run again on every attempt.

The per-source `quiesce` command (a pre-step for one source) and the
verification app checks are not hooks. They keep their own behaviour
and get the scrubbed environment, but not the removal of secret
variables, because an app check may need a database's connection
string.

## The child environment

Every program Vaultline starts inherits Vaultline's environment
**minus**:

- every `RESTIC_*` variable except `RESTIC_CACHE_DIR`,
  `RESTIC_COMPRESSION`, `RESTIC_PACK_SIZE` and
  `RESTIC_READ_CONCURRENCY`;
- every `RCLONE_*` variable except `RCLONE_TIMEOUT`,
  `RCLONE_CONTIMEOUT`, `RCLONE_RETRIES`, `RCLONE_LOW_LEVEL_RETRIES`,
  `RCLONE_BWLIMIT`, `RCLONE_TRANSFERS`, `RCLONE_CACHE_DIR`,
  `RCLONE_TEMP_DIR` and `RCLONE_LOG_LEVEL`;
- `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and `AWS_SESSION_TOKEN`.

Vaultline then sets what each call needs itself, such as
`RESTIC_PASSWORD` and the storage credentials for restic. A stray
`RESTIC_REPOSITORY`, `RESTIC_PASSWORD_FILE` or `RCLONE_FTP_HOST` in the
caller's environment therefore never changes what a run does. In 2.x,
only `RESTIC_PASSWORD_FILE` and `RESTIC_PASSWORD_COMMAND` were removed.

A child's standard input is empty, unless Vaultline feeds it data (a
database restore reads its dump that way).
