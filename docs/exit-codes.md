# Exit codes and the JSON contract

This is the automation contract of Vaultline 3. It is stable across 3.x:
exit codes and category names are fixed, and categories and JSON fields
are only ever added. The design record is
[DECISIONS §4](3.0/VAULTLINE-3.0-DECISIONS.md).

## Exit codes

| Code | Meaning | Categories |
|---|---|---|
| 0 | Success | — |
| 1 | Operational failure not covered below | `io`, `operational`, `storage-io`, `network`, `source-unreadable`, `dump-failed`, `hook-failed`, `restore-conflict`, `internal` |
| 2 | Usage, configuration or validation error (clap usage errors included) | `config`, `usage` |
| 3 | Partial: the operation finished and something is missing (for example an `INCOMPLETE` backup: the snapshot exists, some source items could not be read) | `partial`, `history-io`, `manifest-unverified` |
| 4 | Verification failed: the data or the repository is suspect | `verification-failed` |
| 5 | Busy: a lock is held by a live process (another Vaultline run on this host, or a restic lock on the repository) | `lock-busy` |
| 6 | Credentials: a secret is missing, or the repository rejected it | `credentials` |
| 7 | The repository does not exist | `repository-missing` |
| 8 | A dependency is missing or too old (restic below 0.17.1, a missing restic binary) | `dependency` |
| 9 | Timeout: a step exceeded its configured limit | `timeout` |
| 10 | `status` only: health is WARN | — |
| 11 | `status` only: health is FAIL | — |
| 12 | `status` only: health is UNKNOWN | — |
| 130 | Interrupted by a signal | `interrupted` |

**Changed from 2.x.** 2.x used three codes: 0, 1 and 2.
- A script that tests for a non-zero exit is unaffected.
- A script that tests `== 1` or `== 2` must be updated:
  - lock contention is now 5;
  - a missing or rejected password is 6;
  - a missing repository is 7;
  - a missing or old restic is 8;
  - an incomplete backup is 3.

Two categories are reserved and not produced yet: `storage-io` and
`network`. Vaultline classifies restic failures by restic's exit code,
and restic has no code for either. The table above is complete. The
[CHANGELOG](../CHANGELOG.md) records when each code starts to be
produced.

`status` exits 10, 11 or 12 when the application's health is WARN, FAIL
or UNKNOWN ([health.md](health.md)). Its document then has `outcome:
success` (status itself ran) and that `exit_code`.

## The JSON document

Every command with `--json` prints **exactly one JSON object on
stdout**, also when it fails. Logs and diagnostics go to stderr only.

| Field | Present | Meaning |
|---|---|---|
| `schema` | always | `vaultline.<command>/1`, for example `vaultline.backup-run/1` or `vaultline.status/1` |
| `outcome` | always | `success`, `partial` (exit 3), `interrupted` (exit 130) or `failed` |
| `exit_code` | always | equal to the process exit status |
| `category` | on failure | one of the categories above |
| `message` | on failure | the error, redacted like every diagnostic (no secret value, ever) |
| *command data* | when it exists | the command's own fields |

Command names in `schema`: `validate`, `version`, `backup-run`,
`backup-list`, `backup-verify`, `backup-inspect`, `backup-prune`,
`restore`, `schedule-run`, `doctor`, `status`, `state-rebuild`,
`config-migrate`, `history` (`config validate` uses `validate`).

**Changed from 2.x:**
- The contract fields are new.
- `backup list --json` used to print a bare array. It now prints
  `{"snapshots": [...]}`.
- `schedule run --json` used to mix progress text and several documents
  on stdout. It now prints one document, `{"ran": [...], "explanation",
  "jobs": {"backup": …, "verification": …}}`, and the progress lines go
  to stderr.
- In every other case the 2.x field names are unchanged.

## restic

Vaultline 3 needs **restic 0.17.1 or newer**. The version is checked
once per run. An older or unreadable restic is refused with exit 8,
before anything touches the repository. Failures are classified by
restic's own exit codes (10 missing repository, 11 locked, 12 wrong
password). restic's message text is shown to you, but it never decides
the outcome. Vaultline 2.0.x still supports restic 0.16.4.
