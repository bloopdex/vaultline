# History format

Vaultline records every operation it runs in a JSON Lines file per
application. `vaultline history` reads it
([cli.md](cli.md#vaultline-history)). The design and its reasons are in
[DECISIONS §3](3.0/VAULTLINE-3.0-DECISIONS.md#3-history-d-2-the-seven-decisions).

## Files

```
<state_dir>/history/<app>.jsonl      the current file
<state_dir>/history/<app>.1.jsonl    the previous generation (after rotation)
```

`<state_dir>` is `VAULTLINE_STATE_DIR`, or the platform data directory
(`~/.local/share/vaultline` on Linux, `%LOCALAPPDATA%\vaultline` on
Windows). On unix the directory is created 0700 and the files 0600.

## Lines

Every line is one JSON object ending in `\n`. These fields are on every
line:

| Field | Meaning |
|---|---|
| `schema` | `"vaultline.history/1"` |
| `seq` | per application, strictly increasing |
| `event` | `started`, `finished`, `closed` or `imported` |
| `op` | the operation id: `<UTC yyyymmddThhmmss.mmmZ>-<pid>-<4 hex>` |
| `kind` | what ran (below) |
| `app` | the application name |
| `at` | RFC 3339 UTC, millisecond precision |

| Event | Other fields |
|---|---|
| `started` | `policy`?, `vaultline_version`, `attempt` (1, or the retry attempt), `repaired_bytes`? |
| `finished` | `outcome`, `exit_code`, `category`?, `message`?, `duration_ms`, `level_reached`?, `snapshot_ids`, `counts`?, `reasons`? |
| `closed` | `outcome: "interrupted"`, `message`, `closed_by` (the op id of the run that closed it) |
| `imported` | `outcome: "success"`, `snapshot_ids`, `source: "state-v1"` |

`?` marks a field that is absent when it has no value. Readers ignore
fields they do not know. A line whose schema is newer than the binary
(`vaultline.history/2`) is skipped and counted, never fatal.

`outcome` is `success` (exit 0), `partial` (exit 3), `interrupted`
(exit 130, or `closed`) or `failed` (any other exit code).
`level_reached` is the verification level proven, as a number: for
`verify`, the highest level that passed, even when a higher one then
failed.

## What is recorded

| Command | `kind` | Notes |
|---|---|---|
| `backup run` | `backup` | one operation per policy group and attempt, with `policy`; `snapshot_ids` holds the snapshot, `level_reached` 1 or 2; `reasons` holds each hook's result ([execution.md](execution.md#hooks)) |
| `backup verify` | `verify` | with `policy`; the snapshot verified and the level reached |
| `backup prune` | `prune-preview` / `prune` | `snapshot_ids` holds the snapshots the plan forgets (and those the engine no longer holds); `counts` holds `kept`, `forget` and `gone` |
| `restore --preview` | `restore-preview` | with `policy`; the snapshot; the plan's `counts` and `reasons` (below) |
| `restore` | `restore` | with `policy`; the snapshot restored; `counts` holds `create`, `overwrite`, `skip`, `conflict` and `bytes`; `reasons` holds `overwrite: <policy>`, the `source:`/`include:` of a selective restore and the first five conflicts; `level_reached` 5 when `--verify` checked a restored SQLite copy ([restore.md](restore.md#history)) |
| `backup unlock` | `unlock` | |
| `state rebuild` | `rebuild` | `snapshot_ids` holds the snapshots it recorded |

`schedule run` runs `backup run` and `backup verify`, which record
themselves.

Not recorded: commands that only read (`status`, `doctor`, `backup
list`, `backup inspect`, `history`), and `restore --from-engine`. None
of them takes the state lock. A run that cannot
take the state lock is not recorded either. It exits 5 (`lock-busy`)
and says so on stderr.

## Secrets

The `message` of a failure is redacted before it is written:
- URL userinfo (`sftp://user:pass@host` becomes `sftp://***@host`);
- the value of every secret environment variable the configuration
  names (`password_env`, the S3 key variables, `ftp_password_env`,
  database `url_env`), in its raw, JSON-escaped and percent-encoded
  forms.

No field holds a credential. A test runs real backups with a password
containing `"`, `\`, `@`, `%`, `:` and a space, and searches every file
in the state directory and every output for each form of it.

## Writing

Only a holder of the state lock writes. Every command in the table
above takes that lock first.

- `started` is written before the operation runs. `finished` is written
  when it ends, then synced to disk: that line is the durability point.
- A line is at most 16 KiB. `message` is cut to 2 KiB and each reason
  to 256 bytes. A line still too long loses `message`, `snapshot_ids`,
  `counts` and `reasons`, and gets `"truncated": true`.
- The lock file names the operation being recorded (`op <id>`, `app
  <name>`).

## Interruptions and damage

| Situation | What happens |
|---|---|
| The process dies mid-write | The last line has no `\n`. Readers skip it. The next writer cuts the file back to the last complete line and records the bytes removed as `repaired_bytes`. |
| The process dies mid-operation | `started` has no end. While the live lock holder names that op, readers show it as `running`; otherwise as `interrupted (unclosed)`. The next writer appends a `closed` line for it. |
| A line in the middle does not parse (or is not UTF-8) | It is skipped and counted. `vaultline history` warns on stderr and still exits 0. |
| The history cannot be written | The operation still runs. A successful operation then exits 3 with the category `history-io`; a failed one keeps its own exit code. |

## Rotation

Before each `started` line, a file of 2000 lines or 4 MiB is rotated:
- the newest 1000 lines stay, and the cut moves earlier so that no
  operation is split;
- the newest `finished` of each kind, the newest success of each kind,
  the newest successful `verify` of each level and the newest
  `imported` of each kind are carried into the new file;
- the rest becomes `<app>.1.jsonl`, replacing the previous archive.

The archive is written first. A crash between the two writes leaves
some lines in both files; readers drop the duplicates by `seq`.

## From a 2.x state

When 3.0 first writes a state that 2.x wrote (`"version": 1`), it
seeds each application's history once, for applications that have no
history yet:
- the newest snapshot of each policy, as an `imported` `backup`;
- the last scheduled verification, as an `imported` `verify`;
- the last applied prune, as an `imported` `prune`.

See [migration-3.0.md](migration-3.0.md#4-the-state-file) for the state
file itself.
