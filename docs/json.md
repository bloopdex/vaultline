# JSON output

Every command that takes `--json` prints **exactly one JSON object on
stdout**, also when it fails. Logs and diagnostics go to stderr only.
This page is the contract for scripts. The exit codes and categories
are in [exit-codes.md](exit-codes.md).

## The document

```json
{
  "schema": "vaultline.backup-verify/1",
  "outcome": "success",
  "exit_code": 0,
  "snapshot": "shop-1798166521-19c49a14",
  "verification_level_reached": 3,
  "checks": ["L3: engine still holds snapshot …"]
}
```

| Field | Present | Meaning |
|---|---|---|
| `schema` | always | `vaultline.<command>/1` |
| `outcome` | always | `success`, `partial` (exit 3), `interrupted` (exit 130) or `failed` |
| `exit_code` | always | the process exit status |
| `category` | on failure | the error category, such as `lock-busy` or `verification-failed` |
| `message` | on failure | the error, redacted: never a secret value |
| the command's data | when it exists | the command's own fields, at the top level |

A failed command:

```json
{
  "schema": "vaultline.backup-run/1",
  "outcome": "failed",
  "exit_code": 5,
  "category": "lock-busy",
  "message": "another vaultline process is running (lock held: …); if no process is running, remove the stale lock file"
}
```

## How the data is merged

- The command hands Vaultline its data, an object. When the command
  ends, Vaultline adds `schema`, `outcome`, `exit_code`, and on failure
  `category` and `message`, at the top level, and prints the result
  once.
- A command that fails before it has any data still prints the
  document, with only the contract fields.
- A command that fails after building its data keeps it. For example,
  a refused restore's document holds the whole plan, so a script can
  read every conflict ([restore.md](restore.md#preview-output)).
- `status` exits 10, 11 or 12 for WARN, FAIL or UNKNOWN health. Its
  document then says `outcome: success`, because `status` itself ran,
  and `exit_code` is the health code ([health.md](health.md#status---json)).
- `schedule run` holds the data of the jobs it ran under `jobs`
  (`backup`, `verification`). Those nested documents have no contract
  fields of their own.

## Schema names

| `schema` | Command | Its data |
|---|---|---|
| `vaultline.validate/1` | `validate`, `config validate` | [cli.md](cli.md#vaultline-validate) |
| `vaultline.config-migrate/1` | `config migrate` | [cli.md](cli.md#vaultline-config-migrate) |
| `vaultline.backup-run/1` | `backup run` | [cli.md](cli.md#vaultline-backup-run): the snapshot record, or `snapshots` and `failed` with several policies |
| `vaultline.backup-list/1` | `backup list` | `snapshots`: the recorded snapshot records ([cli.md](cli.md#vaultline-backup-list)) |
| `vaultline.backup-verify/1` | `backup verify` | `snapshot`, `verification_level_reached`, `checks` ([verification.md](verification.md#vaultline-backup-verify)) |
| `vaultline.backup-inspect/1` | `backup inspect` | the snapshot record ([cli.md](cli.md#vaultline-backup-inspect)) |
| `vaultline.backup-prune/1` | `backup prune` | `plan`, `kept`, `to_forget`, `missing`, `policies`, `applied` ([retention.md](retention.md#which-snapshots-count)) |
| `vaultline.restore/1` | `restore` | the plan and the result ([restore.md](restore.md#preview-output)) |
| `vaultline.schedule-run/1` | `schedule run` | `ran`, `explanation`, `jobs`, or `policies` with several ([cli.md](cli.md#vaultline-schedule-run)) |
| `vaultline.doctor/1` | `doctor` | `healthy`, `checks` (each `name`, `status`, `detail`) ([health.md](health.md#doctor-checks)) |
| `vaultline.status/1` | `status` | the 2.x summary and `health` ([health.md](health.md#status---json)) |
| `vaultline.history/1` | `history` | `application`, `exists`, `operations`, `problems`, `skipped` ([cli.md](cli.md#vaultline-history)) |
| `vaultline.state-rebuild/1` | `state rebuild` | `application`, `restored`, `already_known`, `problems`, `gone`, `legacy` ([cli.md](cli.md#vaultline-state-rebuild)) |
| `vaultline.version/1` | `version` | `name`, `version`, `state_schema`, `engine` ([cli.md](cli.md#vaultline-version)) |

`init`, `timer generate`, `timer install`, `backup unlock` and `serve`
have no `--json`. `vaultline.history/1` is also the schema of each line
in the history files ([history-format.md](history-format.md#lines)).

## What is stable

Across 3.x:

- JSON fields are only added. Ignore fields you do not know.
- Exit codes and category names do not change. New categories may be
  added.
- `exit_code` always equals the process exit status.
- stdout holds the one document and nothing else. Progress and notes go
  to stderr, also from commands such as `backup prune` and `schedule
  run`.

A test parses stdout as exactly one JSON value and checks `schema` and
`exit_code` against the process (`json_stdout_is_one_document` in
`crates/vaultline-cli/tests/cli.rs`).

One case prints no document: a command line that cannot be parsed (an
unknown flag, a missing argument). It exits 2 with the usage error on
stderr, before any command runs.

## Changed from 2.x

- The contract fields are new.
- `backup list --json` printed a bare array; it now prints
  `{"snapshots": [...]}`.
- `schedule run --json` mixed progress text and several documents on
  stdout; it now prints one document.

Otherwise the 2.x field names are unchanged ([exit-codes.md](exit-codes.md#the-json-document)).
