# CLI reference

## Commands

```
vaultline init          write a commented YAML configuration template for a
                        storage backend (local, s3, sftp, or ftp)
vaultline validate      check a vaultline.yml and report every problem
vaultline config validate the same as `vaultline validate`
vaultline config migrate convert a version 1 (2.x) configuration to version 2
vaultline backup run    execute the recovery definition (restic, local/s3/sftp/ftp)
vaultline backup list   list the snapshots recorded for this application
vaultline backup verify prove a snapshot against the policy (L3–L6, the
                        recovery rehearsal included) and record the level
                        actually reached
vaultline backup inspect show a snapshot's full record
vaultline backup prune  enforce retention: per-snapshot keep/forget decisions
                        with reasons; dry-run unless --apply
vaultline backup unlock remove stale restic repository locks left by an
                        interrupted run (live locks are never removed)
vaultline restore       execute the definition's restore procedure
                        (sandbox-then-promote, never overwrites)
vaultline schedule run  run whatever the definition's schedules make due
vaultline doctor        check the environment (tools, state, storage)
vaultline status        summarize one application's records and schedules
vaultline history       show the recorded operations, newest first
vaultline timer generate write the systemd service/timer unit files
vaultline timer install   install the units into /etc/systemd/system
                          (Linux only; enables without starting)
vaultline serve         serve the local JSON API for the dashboard
                        (127.0.0.1:8737, bearer token; docs/dashboard.md)
vaultline --version
```

### `vaultline init`

```
vaultline init [--name <name>] [--template <local|s3|sftp|ftp>] [--config <path>]
```

- `--name` — the application name for the template; must satisfy the
  application-name rule (docs/config.md). On a terminal, a missing name
  is prompted (empty input = `example-app`); without a terminal the
  default applies.
- `--template` — the storage backend template. Only the backends
  Vaultline implements are selectable: `local`, `s3`, `sftp`, `ftp`
  (ftp is listed last and generated with FTPS — ADR-011; GCS/Azure are unimplemented —
  ADR-009). On a terminal, a missing `--template` shows the numbered
  list and prompts (empty input = `local`); **without a terminal the
  flag is required** (exit 2 naming the kinds — scripts must be
  explicit).
- `--config` — where to write (default `./vaultline.yml`)

The generated file is a minimal working definition: sensible defaults,
comments for the advanced options, and `# CHANGE` markers on the values
a new user must replace. Credentials appear only as environment-variable
names. `init` is generative, not destructive: it **never overwrites** an
existing file. The written template is re-validated before the command
reports success — a template that does not validate is a bug. Writing to
a `.toml` path is refused with a named error (the v1 format was removed
in 2.0.0 — docs/config.md).

### `vaultline validate`

```
vaultline validate [--config <path>] [--json]
```

- `--config` — the file to validate (default `./vaultline.yml`)
- `--json` — machine-readable result on stdout, one document (exit code unchanged)

`validate` enforces the same hardening as every command that parses a
configuration: the removed-format refusal, existence, and the 10 MiB
size cap.

On success the summary line reports the application name and its counts.
On failure **every** validation error is printed, each with its field path
(e.g. `application.retention: at least one keep count must be non-zero
...`). Warnings (e.g. relative paths that resolve on the target host) do
not fail validation.

The `--json` payload:

```json
{ "valid": true,
  "config_version": 2,
  "application": "thornwa",
  "warnings": ["..."],
  "summary": { "sources": 2, "databases": 1, "volumes": 1,
               "verification_level": 3, "storage": "local",
               "restore_steps": 3, "policies": ["nightly", "hourly"] } }
```

Invalid configurations carry `"valid": false` and an `errors` array of
`{ "path", "message" }` objects; the exit code is still 2. A version 1
file validates and prints a warning on stderr naming
`vaultline config migrate` (the JSON `config_version` is 1).

### `vaultline config migrate`

```
vaultline config migrate [--config <path>] [--check | --write] [--json]
```

Converts a version 1 (2.x) configuration to version 2: the top-level
`schedule`, `retention` and `verification` become one policy named
`default`, and `version: 2` is added. The conversion is checked to load
to exactly the same application, or it is refused.

- Without a flag: prints the line diff and the version 2 document, and
  writes nothing. The document is generated, so comments are not
  carried over; stderr says so.
- `--check`: exit 0 when the migration is lossless, 2 when the file is
  invalid or the migration is not. Writes nothing.
- `--write`: refuses when `<file>.v1.bak` already exists (exit 2, the
  file untouched). Otherwise copies the original to `<file>.v1.bak`,
  writes the new document to a temporary file in the same directory,
  syncs it, renames it over the original (keeping its permissions), and
  loads the result. If that fails, the original is copied back.
- A version 2 file: "already version 2", exit 0, nothing written.

The `--json` document (`vaultline.config-migrate/1`): `from_version`,
`to_version`, `lossless`, `changed`, `document`, `diff` (the changed
lines, `- ` and `+ `), `written` and `backup` (the `.v1.bak` path when
written). See the [migration guide](migration-3.0.md).

### `vaultline backup run`

```
vaultline backup run [--config <path>] [--policy <name>] [--json]
```

Executes the definition: runs each file source's quiesce rule (if
declared), stages git mirror sources, records config references (never
copies them), initializes the repository on first use, runs the restic
backup, and — when the verification policy demands L2 or higher — runs the
repository integrity check inline. The resulting snapshot (engine
reference, verification level actually reached, what it can reconstruct)
is recorded in the state file and reported on stdout (`--json` for the
machine payload).

Every declared source, database, and volume executes — the snapshot's
manifest records each capture path, and the run aborts (never silently
skips) when a declared source has vanished (ADR-007). A SQLite `path`
that is missing or not a regular file fails the run before anything is
captured.

When restic could not read some source files (its exit 3), the
snapshot it made is still recorded — marked `incomplete` with the
unreadable items in the state file — but the run prints
`backup INCOMPLETE`, emits the `backup_unreadable_items` metric, and
exits 3 (`partial`) naming the first unreadable item. Fix the access
problem and back up again.

**Policies** ([policies.md](policies.md)). Each policy's components
are captured into their own snapshot, tagged `vl-policy=<name>`, in
policy order (the default first). `--policy <name>` backs up only that
policy (an unknown name exits 2). With one policy, or `--policy`, the
`--json` document is the snapshot record, as before. With several, it
is `{"snapshots": [<record>...], "failed": [{"policy", "category",
"message"}...]}`. A failing group does not stop the others: the run
exits 3 (`partial`) naming the failed groups when at least one
snapshot was recorded, and with the first failure's own code when none
was.

**Execution** ([execution.md](execution.md)). A policy's `pre` hooks
run before its backup and its `post` hooks after it; a failed `pre`
hook with `on_failure: abort` stops the backup (exit 1, `hook-failed`).
The policy's `timeout` limits the restic backup (exit 9, `timeout`).
With `retry`, a `lock-busy` failure is retried after a doubling wait,
and each attempt is its own history operation.

The state directory is `VAULTLINE_STATE_DIR`, else the platform data
directory (`~/.local/share/vaultline` on Linux). A lockfile refuses
concurrent runs — with stale-lock recovery: a lock whose recorded
holder is DEAD (a crashed run) or whose recorded pid was REUSED (the
same pid, a different process start time) is reclaimed with a warning,
while a live holder is refused as before (ADR-007).

### `vaultline backup list`

```
vaultline backup list [--config <path>] [--json]
```

Lists the snapshots recorded for the application: id, timestamp, highest
verification level reached, and what each snapshot can reconstruct.

### `vaultline backup verify`

```
vaultline backup verify <snapshot> [--config <path>] [--policy <name>] [--json]
```

Proves a snapshot against the definition's verification policy and
records the level actually reached in the state file (durable — `backup
list` shows it):

- **L3** — the engine still holds the recorded snapshot (cross-check).
- **L4** — the sources are restored to scratch and every file's content
  is compared against the live files; any mismatch fails verification.
- **L5** — SQLite databases are restored to scratch and pass
  `integrity_check`; server engines get an honest note (their rehearsal
  is `vaultline restore --verify` against a scratch instance).
- **L6** — the full recovery rehearsal (ADR-006): the snapshot is
  restored into `<rehearsal.target>/.vaultline-rehearsal/<snapshot-id>/`
  with the procedure's path targets mirrored under the rehearsal root
  (never the live paths), then the app checks run (CWD is the rehearsal
  root, `VAULTLINE_REHEARSAL_DIR` names it). L3–L5 are recorded before
  the rehearsal attempt — a failing rehearsal does not erase the level
  actually proven.

`<snapshot>` is the full id, a unique prefix, or `latest`. The
definition must declare `application.rehearsal.target` when the policy
level is L6. The level and app checks are those of the snapshot's
policy.

`--policy <name>` chooses the policy whose newest snapshot `latest`
means. With several [policies](policies.md), `latest` without
`--policy` is a usage error (exit 2) naming the policies. A snapshot
named by id is handled with its own policy's components and settings;
`--policy` with an id from another policy is refused.

### `vaultline backup inspect`

```
vaultline backup inspect <snapshot> [--config <path>] [--policy <name>] [--json]
```

Prints the snapshot's full record (manifest, database metadata, engine
reference, integrity, reconstructs, policy).

`--policy <name>` chooses the policy whose newest snapshot `latest`
means. With several [policies](policies.md), `latest` without
`--policy` is a usage error (exit 2) naming the policies. A snapshot
named by id is handled with its own policy's components and settings;
`--policy` with an id from another policy is refused.

### `vaultline restore`

```
vaultline restore <snapshot> [--config <path>] [--policy <name>] [--target DIR] [--preview]
                  [--overwrite never|if-newer|always] [--yes] [--source NAME [--include PATH]...]
                  [--verify] [--json] [--path-map from=to]...
vaultline restore latest --from-engine [--target DIR] [--preview]
```

Executes the definition's ordered restore procedure for the snapshot.
How it decides what to write is in [restore.md](restore.md):

1. it plans every destination (create, overwrite, skip or conflict)
   from the snapshot listing, and refuses a plan with a conflict, or
   with overwrites and no `--yes`, before writing anything;
2. the snapshot is restored by restic into a staging area under the
   target (`.vaultline/<id>/`);
3. each procedure step promotes content into its declared destination:
   `restore_files` promotes exactly the plan's entries,
   `restore_database` runs the engine's restore tool (pg_restore /
   mysql / a SQLite file placement), `restore_volume` copies the
   volume's bytes, `wait_healthy` polls the health endpoint;
4. `--verify` then runs the restore-side checks (SQLite
   integrity_check against the RESTORED copy placed at the step's
   target — never the live definition path; server engines get an
   honest success note, their semantic rehearsal is L5/L6).

| Flag | Meaning |
|---|---|
| `--preview` (or `--dry-run`) | print the plan and write nothing; recorded as `restore-preview` |
| `--overwrite never` | the default: an existing file at a destination refuses the restore |
| `--overwrite if-newer` | replace an existing file when the snapshot's copy is newer, keep it otherwise |
| `--overwrite always` | replace existing files |
| `--yes` | confirm the overwrites the plan shows (required when there are any; exit 2 otherwise) |
| `--source NAME` | run only the steps restoring that source, volume or database (no `wait_healthy`) |
| `--include PATH` | with `--source`: only this path inside the source, relative to it (repeatable) |

The default target is `./vaultline-restore` — never the live paths
unless the procedure declares them. The preview prints the steps (with
each mapped target shown explicitly), the counts, and each conflict,
overwrite and skip. It needs restic and the repository, and takes the
state lock. `--verify` also runs the definition's app checks against the
target (same environment contract as L6).

Refused before anything runs (exit 2): a target or destination that is
the filesystem root, inside the state directory or inside a local
repository; a target inside a backed-up file source; an absolute or
`..` `--include`; `--include` without `--source`.

A restore that stops part-way explains itself (ADR-007): the error
carries the retry guidance — earlier steps may have promoted content,
so retry into a fresh target or remove the promoted content first.

Cross-platform restore (ADR-008): `--path-map from=to` (repeatable)
merges after the configuration's own `path_map` entries; the longest
matching prefix wins and later entries break ties, so the CLI
overrides the configuration. The map translates declared production
targets into this host's layout; unmapped targets follow the OS's own
interpretation.

`--from-engine` is the raw-recovery path (docs/disaster-recovery.md):
the WHOLE engine snapshot lands in the target without the state record
or the procedure — the selector is `latest`, a full engine id, or a
unique short prefix. It stages under `<target>/.vaultline/` and promotes
create-new: an existing file is never overwritten (the run fails naming
it, part-way). It makes no plan, and `--source`, `--include` and
`--overwrite` are refused with it (exit 2).

Any restore fails, and promotes nothing, when restic reports a data
error (an unreadable blob, a corrupt pack). Metadata-only errors —
timestamps, ownership, attributes the host cannot set, common on
Windows — are reported as a warning and the restore proceeds. The procedure-driven restore needs the state
record (back up the state directory).

### App checks (ADR-006)

Declared per policy (in a version 1 file, under
`application.verification`):

```yaml
application:
  policies:
    - name: default
      verification:
        level: 6
        app_checks:
          - name: pg-integrity
            command: psql
            args: ["-c", "SELECT 1"]
```

Shell-free argv: `command` is a path or tool name, `args` are argv —
never a shell string. The environment contract: CWD is the rehearsal
root (L6) or the restore target (`restore --verify`), and
`VAULTLINE_REHEARSAL_DIR` names it. Exit 0 passes; anything else fails
the verification with the stderr tail as the diagnosis.

### `vaultline history`

```
vaultline history --config vaultline.yml [--kind <kind>] [--limit <n>] [--json]
```

The operations recorded for the application, newest first (default
20). `--kind` keeps one kind: `backup`, `verify`, `prune`,
`prune-preview`, `restore`, `restore-preview`, `unlock` or `rebuild`. The format and what
each command records are in [history-format.md](history-format.md).

Each operation has a status:

| Status | Meaning |
|---|---|
| `success` / `partial` / `failed` / `interrupted` | its recorded result |
| `running` | it started, and the live holder of the state lock names it |
| `interrupted (unclosed)` | it started, and no result was recorded: the process ended without one. The next operation closes it as `interrupted`. |

Records imported from a 2.x state are marked `(imported from 2.x
state)`.

A damaged file never stops the command. Lines that do not parse, are
not UTF-8, are torn (an interrupted write) or come from a newer
Vaultline are skipped, and each kind is reported as a `warning:` on
stderr. Exit 0.

`--json` (`vaultline.history/1`): `application`, `exists` (false
before anything was recorded), `operations` (each with `op`, `kind`,
`policy`, `status`, `started_at`, `ended_at`, `imported`, `attempt`,
`exit_code`, `category`, `message`, `duration_ms`, `level_reached`,
`snapshot_ids`, `reasons`), `problems` (the warnings) and `skipped`
(`malformed`, `torn_tail`, `newer_schema`).

A command whose operation succeeded but whose history could not be
written exits 3 with the category `history-io`.

### `vaultline version`

```
vaultline version [--json]
```

The versioned surfaces: the binary version (single-sourced from the
workspace), the state-file schema version, and the orchestrated engine
(restic). `--json` is machine-readable; the human form is plain.

### `vaultline backup prune`

```
vaultline backup prune [--config <path>] [--apply] [--json]
```

Enforces the retention policy with per-snapshot explanations
(ADR-005). It first prints each policy's rules (`policy nightly:
keep_daily 14, keep_weekly 8`), then every recorded snapshot as KEEP or
FORGET, its time, the policy that decided, and its reasons ("among the
N most recent snapshots (keep_last)", "newest snapshot of YYYY-MM-DD
(keep_daily)", …, or "matched no retention rule"). `--json` gives each
decision a `policy` field and adds `policies` (`[{policy, rules}]`).
**Dry-run by default** — without `--apply` nothing changes. The
snapshots the preview would forget are exactly the ones `--apply`
forgets; both are recorded in the history (`snapshot_ids`, and the
counts `kept`, `forget`, `gone`).

`--apply` cross-checks the engine first (only ids the engine still
holds are forgotten — never blind), runs `restic forget` for them,
removes the forgotten snapshots' rehearsal directories (when a
rehearsal target is declared), records the forget in the state file,
and then runs `restic prune` to reclaim the space (the engine's own
defaults govern repack). Re-running after an applied prune forgets
nothing more (idempotent). Snapshot records are never rewritten —
pruning appends to the operations record.

`restic prune` runs only when there is something to reclaim (ADR-012):

- this run forgot snapshots, or
- an earlier applied prune forgot snapshots but its `restic prune` did
  not finish. The record says `"reclaimed": false`, and this run retries
  it even when nothing new is forgotten.

Otherwise the output ends "nothing to reclaim (restic prune not run)".
That is deliberate. `restic prune` lists every pack and reads every
snapshot's trees even when nothing is deleted, which on remote storage
means many LIST requests plus downloads of whatever the local restic
cache lacks. It also holds an exclusive lock that makes a concurrent
backup fail.

A snapshot the plan forgets, that the engine no longer holds, and that
was never recorded as forgotten (a run killed between `forget` and its
record, or a manual `restic forget`) is recorded now and its space
reclaimed.

**Diagnosing a failed cleanup.** When `restic prune` fails, the error
states what already happened and what did not:

```
error: 1 snapshot(s) forgotten, 2 kept; 0 rehearsal director(y/ies) removed and recorded,
but reclaiming repository space failed: <restic's reason>. Kept snapshots are untouched;
the next `vaultline backup prune --apply` retries the reclamation
```

Exit code 1. The forgotten snapshots are gone from the engine and
recorded. Their data is still in the repository: nothing is lost, the
space is simply not freed yet. Fix the cause (network, credentials, or
a lock: see below), then run `vaultline backup prune --apply` again. A
dry run mentions the pending reclamation and changes nothing:

```
dry run — nothing changed. Re-run with --apply to forget 1 snapshot(s) and reclaim
repository space. An earlier applied prune did not finish reclaiming space; --apply retries it.
```

Note: the plan covers only snapshots no applied prune has forgotten, so
a snapshot an earlier apply forgot is not listed again.

### `vaultline backup unlock`

```
vaultline backup unlock [--config <path>]
```

Removes the **stale** restic locks in the application's repository. It
runs restic's own `restic unlock`, never `--remove-all`, and Vaultline
never deletes lock files itself. restic treats a lock as stale when it:

- has not been refreshed for 30 minutes (a running operation refreshes
  its lock about every 5 minutes), or
- was created on this host by a process that no longer exists.

The command:

1. Takes Vaultline's state lock. While another Vaultline operation runs
   on this host, it refuses with "another vaultline process is running"
   and does not contact the repository.
2. Uses the same storage wiring as `backup run` (local, S3, SFTP, FTP);
   the repository password comes from `storage.password_env`. It never
   initializes a repository: a missing one fails with "repository does
   not exist".
3. Prints `removed N stale lock(s)`, then lists the locks that remain.
   With none left it prints `the repository is not locked` and exits 0.
   Otherwise it names each remaining holder ("shared lock by PID 1888 on
   web-1 since …") and **exits 1**, because the repository is still
   locked.

Running it twice is safe: the second run removes nothing. If an unlock
is interrupted, run it again.

**Never run it while an operation may be using the repository from any
machine.** On this host, restic sees a live process and keeps its lock.
For another machine, restic can only go by the 30-minute rule. An
operation that is stalled but not dead (a suspended VM, a network
partition) could lose its lock, and a prune could then delete data that
operation still expects.

Exit codes: 0 when the repository is unlocked; 1 when locks remain or
the repository is unreachable; 5 when another Vaultline process runs;
7 when the repository is missing; 6 for a missing or rejected password;
2 for other configuration errors.
Diagnostics never contain the password.

#### Recovering from an interrupted run

A backup, prune, or verification killed mid-run (OOM, reboot, `kill
-9`) leaves restic's lock in the repository. Vaultline's own state lock
is reclaimed automatically. Symptoms:

- `backup run` still succeeds, but warns `repository integrity check
  FAILED … locked by another restic process` and records the snapshot
  at L1.
- `backup prune --apply` fails with `the repository is locked by another
  restic process (repository is already locked by PID … on HOST …)`.

Recovery, with no manual repository edits:

```sh
# 1. Make sure nothing else is running against this repository,
#    on this host (systemctl status vaultline-*.service) and on any other.
# 2. Remove the stale lock(s):
vaultline backup unlock --config /etc/vaultline/vaultline.yml
#    removed 1 stale lock(s)
#    the repository is not locked
# 3. Let the next scheduled run do its L2 check, or prove it now:
vaultline backup run --config /etc/vaultline/vaultline.yml
# 4. Reclaim space (also finishes a prune that was interrupted):
vaultline backup prune --config /etc/vaultline/vaultline.yml          # review
vaultline backup prune --config /etc/vaultline/vaultline.yml --apply
```

Because `unlock` exits 1 while a live lock remains, `vaultline backup
unlock && vaultline backup prune --apply` never prunes under someone
else's lock.

Partial uploads from an interrupted backup are never part of a snapshot.
They are deleted by the next `restic prune` that `--apply` runs (see
above): not immediately when nothing is forgotten or pending.

### `vaultline schedule run`

```
vaultline schedule run [--config <path>] [--json]
```

The portable due-ness executor (ADR-005) — for hosts without systemd,
or for exercising the same logic the timers express. A job is due when
its cron (evaluated in UTC) has an occurrence strictly after the job's
last run that has already arrived ("never ran" is due immediately); the anchors are the
newest snapshot timestamp (backups) and `operations.last_verify_at`
(verification). Runs the due jobs and explains what ran and why. The
verification attempt time is recorded before the run — a failing
verification does not hot-loop on every invocation.

With several [policies](policies.md), each policy is due on its own
schedules and anchors (its newest snapshot; its own last verification
run), and the policies run one after another in policy order. Each due
job runs with `--policy <name>`. The `--json` document is then
`{"policies": [{"policy", "ran", "explanation", "jobs"}...]}`; with one
policy it is `{"ran", "explanation", "jobs"}`, as before. A failing
policy does not stop the others: the run exits 3 when some policies
failed and others did not.

### `vaultline doctor` / `vaultline status`

```
vaultline doctor [--config <path>] [--json]
vaultline status [--config <path>] [--json] [--offline]
```

`doctor` checks the environment, each check reported as
ok/warning/error with details:
- the configuration, restic, rclone for ftp storage, and the dump tools
  the definition needs (one check per engine kind);
- the state file, and storage connectivity (a warning when the password
  cannot be read);
- the credentials: a warning names each secret source that is not
  available (an unset variable, a missing credential or file, a file
  open to group or others). Commands are not run;
- the history: readable, undamaged and writable;
- on unix, the state directory: a warning when it is open to group or
  others;
- the clock;
- on Linux, the systemd version and whether installed units match the
  configuration.

It exits 0 only when nothing errored.

`status` gives the application's **health**: OK, WARN, FAIL or UNKNOWN,
with reasons. It exits 0, 10, 11 or 12 to match. Per policy it shows:
- the last backup, last verification and last repository check, each
  with the level it proved;
- missed scheduled runs;
- whether the application is **recoverable** now. This lists the
  repository once, read-only; `--offline` skips that, and recoverable
  is then `unknown`.

It also keeps the 2.x summary: recorded/pruned snapshots, next schedule
occurrences, the retention projection and the prune history. The
rules, the reason codes and the JSON are in [health.md](health.md).
Neither command mutates anything.

### `vaultline timer generate` / `vaultline timer install`

```
vaultline timer generate [--config <path>] [--out DIR]
vaultline timer install [--config <path>] [--now]
```

`generate` writes the unit files (any platform; default output
directory `./vaultline-systemd`, regeneration overwrites — they are
derived artifacts): one service+timer pair per declared schedule —
`vaultline-<app>.timer` runs `backup run` from the policy's `schedule`,
`vaultline-<app>-verify.timer` runs `backup verify latest` from its
`verification.schedule` — each with the cron translated to
`OnCalendar` (with an explicit `UTC` zone — the same instant
`schedule run` uses) and `Persistent=true` (a run missed while the host
was down is caught up). Each service reads its secrets from
`/etc/vaultline/<app>.env` (`EnvironmentFile=`, root-only `0600`,
`KEY=value` lines) — a systemd service never sees your shell's
exports, and the units never contain a secret; the command prints the
variable names that file must define (docs/vps.md §7). A secret read
from a systemd credential (`*_credential`) adds a
`LoadCredential=<name>` line to each service
([credentials.md](credentials.md#systemd)). A definition with no schedules generates nothing
and errors. A schedule the cron engine accepts but OnCalendar cannot
express is refused with a clear error (validation warns about it up
front).

With several [policies](policies.md), each policy gets its own pair,
`vaultline-<app>-<policy>.timer` and `vaultline-<app>-<policy>-verify.timer`,
running the job with `--policy <policy>`. Two policies whose unit names
would collide (a policy named `x-verify` next to one named `x`) are
refused; rename one.

`install` writes the units into `/etc/systemd/system`, daemon-reloads,
and enables the timers — Linux only, and it never starts them; start
is an explicit `--now`.

### `vaultline serve`

```
vaultline serve [--config <path>]... [--listen ADDR] [--allow-remote]
                [--public-host HOST:PORT]... [--show-token] [--allow-config-write]
```

Serves the JSON API the [dashboard](dashboard.md) uses, until Ctrl-C or
SIGTERM (exit 130). Every configuration given is validated at start; an
invalid one, or two naming the same application, exit 2.

- `--listen` (default `127.0.0.1:8737`): an address that is not
  loopback needs `--allow-remote`, or `serve` exits 2.
- `--public-host`: another Host header value to accept, with its port.
- `--show-token`: print the token kept in `<state_dir>/api-token`
  (created on first start, `0600` on unix).
- `--allow-config-write`: allow `PUT` of retention, schedule and
  verification changes only.

The API, its limits and what the token allows are in
[dashboard.md](dashboard.md#the-serve-api).

## Global flags

- `--log-format json|pretty` (default `json`, also `VAULTLINE_LOG_FORMAT`)
- `-h/--help`, `-V/--version`

## Signals and time limits

Every command handles SIGTERM and SIGINT (Ctrl-C; on Windows also
Ctrl-Break and closing the console). The program running at that moment
is stopped, cleanup runs, the history records `interrupted`, and the
command exits 130. A second signal exits 130 at once, without cleanup.

A program that reaches its time limit is stopped the same way, and the
command exits 9 (`timeout`). Stopping sends SIGTERM, waits 30 seconds
(`VAULTLINE_STOP_GRACE_SECONDS` changes it), then kills; on Windows the
program is terminated at once. Limits, defaults and the environment a
child gets are in [execution.md](execution.md).

## Engine and tool requirements

`backup run` invokes external tools, each located via an environment
override or PATH:

| Tool | Override | Used for |
|---|---|---|
| restic | `VAULTLINE_RESTIC_BIN` | the backup engine (ADR-002) |
| pg_dump | `VAULTLINE_PGDUMP` | PostgreSQL custom-format dumps |
| pg_restore | `VAULTLINE_PGRESTORE` | PostgreSQL restores |
| mysqldump | `VAULTLINE_MYSQLDUMP` | MySQL/MariaDB dumps |
| mysql | `VAULTLINE_MYSQL` | MySQL/MariaDB restores |
| sqlite3 | `VAULTLINE_SQLITE3` | SQLite backups (the Online Backup API) |
| rclone | `VAULTLINE_RCLONE_BIN` | `kind: ftp` storage only — restic's rclone backend + `rclone obscure` (ADR-011) |
| git | — | git mirror sources |
| docker | — | docker-volume mountpoint resolution |
| ssh | — | the sftp backend's transport (restic execs the native client) |

The repository password is read from the environment variable named in
the configuration (`application.storage.password_env`), the database
password from the database's connection environment variable — never
from the file, and never on a command line (PostgreSQL authentication
travels through a temporary PGPASSFILE; MySQL through `MYSQL_PWD`).

## `vaultline state rebuild`

```sh
vaultline state rebuild --config vaultline.yml [--json]
```

Rebuilds this host's state from the repository. It is for a new host,
or after the state directory is lost.
- It lists the application's tagged snapshots and reads each one's
  manifest back with `restic dump`.
- When the `vl-manifest` tag is missing or stale, it walks the snapshot
  tree instead.
- It validates each manifest against the snapshot's tags.
- It records every snapshot the state does not hold yet.

It never deletes or changes anything, either in the repository or in
the existing state.

Report lines (`--json`: `restored`, `already_known`, `problems`, `gone`,
`legacy`):

| Line | Meaning |
|---|---|
| `RESTORED` | recorded from its manifest (verification L1, completeness unknown) |
| `ORPHANED` | tagged by Vaultline, but no manifest can be read |
| `CORRUPT` | the manifest does not parse, or contradicts the tags |
| `UNSUPPORTED` | the manifest schema is newer than this binary |
| `GONE` | in state, but the repository no longer holds it |
| `LEGACY` | a 2.x snapshot, known only to this state |

Exit 0, or 3 when any tagged snapshot could not be rebuilt.

`backup run` performs the same discovery cheaply before each backup
(tag and dump only, no tree walk). A snapshot that an interrupted run
left in the repository, but not in state, is therefore recorded by the
next backup.

## Exit codes

The full table, the categories and the `--json` document are in
[exit-codes.md](exit-codes.md). In short: 0 success, 1 operational
failure, 2 usage or configuration, 3 partial, 4 verification failed,
5 busy (a lock is held), 6 credentials, 7 repository missing,
8 dependency (restic missing or below 0.17.1), 9 timeout, 10–12 `status`
health, 130 interrupted.

## Output contract

- **stdout** — machine-readable command output (the validate summary, the
  `--json` payload: exactly one JSON document, see
  [exit-codes.md](exit-codes.md)).
- **stderr** — logs (JSON lines by default) and human diagnostics
  (errors, warnings).
- Log level via `RUST_LOG` (default `vaultline=info`).
