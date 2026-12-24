# Vaultline 3.0 — Phase 0 decisions

*Status: accepted · 2026-12-24 · these decisions close the open points
of [the design](VAULTLINE-3.0-DESIGN.md) and are the reference for
implementation. Where this document and the design disagree, this
document wins.*

The product promise this design serves:

> Vaultline does not merely tell you that a backup command succeeded.
> It helps you understand whether your data is backed up, whether the
> repository is healthy, and whether recovery can be performed safely.

---

## 1. Domain model *(amended, §12.4, §12.7)*

Vaultline keeps these facts separate. Each one is a distinct record in
history (§3), and no record implies another.

| Fact | Recorded as | Meaning |
|---|---|---|
| attempted | a `started` history event | an operation began |
| completed | `finished` with `outcome: success` | it ended and did all of its work |
| incomplete | `finished` with `outcome: partial` | it ended, and some of its work is missing (an `incomplete` restic backup, a failed policy group, a manifest that could not be read back) |
| failed | `finished` with `outcome: failed` | it ended without doing its work |
| interrupted | `finished` with `outcome: interrupted` (a signal), or a `closed` event written by a later run | it did not end on its own |
| snapshot verified | `kind: verify`, `outcome: success`, with `level_reached` | one snapshot was checked at a level (L1–L6) |
| repository verified | `kind: check`, `outcome: success` | `restic check` passed (with `--read-data-subset` when configured) |
| recovery previewed | `kind: restore-preview`, `outcome: success` | a dry-run restore computed what would change |
| recovery performed | `kind: restore`, `outcome: success` | files were restored and promoted |

**Operation kinds:** `backup`, `verify`, `check`, `restore-preview`,
`restore`, `prune-preview`, `prune`, `unlock`, `rebuild`. The set may
grow. Names are never reused.

**Outcomes:** `success`, `partial`, `failed`, `interrupted`, `skipped`
(a scheduled run with nothing to do). A timeout is `failed` with the
category `timeout`.

**Operation state transitions:**

```
            ┌─────────► finished(success | partial | failed | skipped)
 started ───┼─────────► finished(interrupted)   signal received, child stopped, lock released
            └ (crash) ─► closed(interrupted)     written by the next lock holder
```

A `started` event without an end is shown by readers as `running` while
the state lock is held, and as `interrupted (unclosed)` when it is not.
Readers never write. Only the next lock holder writes the `closed`
event.

**Snapshot states** (derived from the repository and history, never
stored on their own): `self-describing` (tagged, manifest read back),
`legacy` (a 2.x snapshot known only through state), `orphaned` (tagged
`vaultline` but its manifest is missing), `corrupt` (the manifest does
not parse or does not match its tags), `unsupported` (manifest schema
newer than this binary) and `gone` (in state, but no longer in the
repository).

**Health** (per application, derived on demand): `OK`, `WARN`, `FAIL`
and `UNKNOWN`, each with reasons. The rules are DESIGN §D-7. In
addition, `recoverable` is `yes` only when the latest successful backup
has a snapshot whose manifest was read back, and that snapshot or a
later one is not `gone`. Otherwise it is `no` or `unknown`, with the
reason.

---

## 2. Manifest format, tagging and discovery (D-1, final) *(amended, §12.3, §12.6)*

Evidence: [probes §5](probes/RESTIC-PROBES.md).

- **Location.** The manifest is staged as `.vaultline/manifest.json`
  in a fresh staging directory that is added to the backup paths. Its
  snapshot path is the staging directory's absolute path. On Windows
  it is in restic's `/C/...` form.
- **Tags** on every 3.0 snapshot:
  - `vaultline`;
  - `vl-format=1`, the manifest schema number;
  - `vl-app=<application>`;
  - `vl-id=<vaultline snapshot id>`;
  - `vl-policy=<policy>`;
  - `vl-manifest=<snapshot path of the manifest>`.

  A tag value never contains a comma, because restic splits on commas
  (probe §5). Application and policy names are already restricted to
  `[A-Za-z0-9_.-]`. If the manifest path contains a comma, the
  `vl-manifest` tag is left out, and discovery uses the fallback below.
  The run is still a success.
- **Schema.** One JSON object:
  `{"schema": "vaultline.manifest/1", "vaultline_version", "app",
  "policy", "created_at", "snapshot": <BackupSnapshot without integrity>}`.
  Fields are only added within `/1`. A reader refuses any other schema
  number with `unsupported` and continues with the remaining
  snapshots.
- **Read-back.** After restic reports the snapshot, Vaultline runs
  `restic dump <id> <manifest path>` and compares the bytes. A mismatch
  or a failed dump makes the backup `partial` (exit 3), with the
  reason `manifest-unverified`. The snapshot is kept, because it holds
  the data.
- **Discovery** (`vaultline state rebuild`, and the reconciliation
  before state reads):
  1. `restic snapshots --json --tag vaultline,vl-app=<app>`;
  2. for each snapshot, `dump` the `vl-manifest` path;
  3. without that tag, or when the dump fails, fall back to
     `restic ls --json <id>` and look for the one path ending in
     `/.vaultline/manifest.json`. This costs about 0.5–0.8 s per 2000
     files (probe §5) and runs only during rebuild;
  4. verify that the manifest's `app` and `snapshot.id` match the
     `vl-app` and `vl-id` tags. A mismatch is `corrupt`.
- **Diagnostics.** `state rebuild` reports each snapshot as `restored`,
  `orphaned`, `corrupt` or `unsupported`, with the restic snapshot id.
  It never deletes or forgets anything. Exit 0 when every tagged
  snapshot was restored, exit 3 when any was not.
- **Crash safety.**
  - The manifest is written into the staging directory before restic
    runs. A crash before the snapshot exists leaves nothing behind.
  - A crash after the snapshot exists but before state is saved is
    repaired by the next reconciliation, which adopts the tagged
    snapshot from the repository.
  - `state rebuild` writes state through the existing atomic save
    (temp file, fsync, rename).
- **Secrets.** The manifest holds exactly what state holds: names,
  kinds, paths, ids and timestamps. It never holds env-var values, URI
  userinfo or command output. A test serializes a manifest for a
  config whose every secret variable is set, and greps the bytes for
  each value.

---

## 3. History (D-2, the seven decisions)

File: `<state_dir>/history/<app>.jsonl`. The directory is 0700 and the
files 0600 on unix.

### 3.1 Schema and evolution

Every line is one JSON object. These fields are required on every
event: `schema` (`"vaultline.history/1"`), `seq` (per-file, strictly
increasing), `event`, `op`, `kind`, `app` and `at` (RFC 3339 UTC,
millisecond precision).

| Event | Additional fields |
|---|---|
| `started` | `policy`?, `vaultline_version`, `restic_version`?, `attempt` (1 + retries), `repaired_bytes`? (a torn tail removed before this write) |
| `finished` | `outcome`, `exit_code`, `category`?, `message`?, `duration_ms`, `level_reached`?, `snapshot_ids` (array, maybe empty), `counts`? (an object of numbers), `reasons`? (an array of short strings) |
| `closed` | `outcome: "interrupted"`, `message` ("closed by a later run: the process ended without recording a result"), `closed_by` (the op id of the later run) |
| `imported` | `kind`, `outcome: "success"`, `snapshot_ids`, `source: "state-v1"` — seeded once from a 2.x state |

- **Operation id:** `<UTC yyyymmddThhmmss.mmmZ>-<pid>-<4 hex>`. It is
  unique per host because the writer holds the state lock.
- **Evolution:** within `/1`, fields are only added, and readers ignore
  unknown fields. Removing or redefining a field makes it `/2`. A
  reader supports `/n` and `/n-1`, and a file may mix them.
- **Tests:** `history_schema_round_trip`,
  `history_reader_ignores_unknown_fields`,
  `history_reader_refuses_newer_schema_line` (skipped and counted,
  never fatal).

### 3.2 Append and flush

- The file is opened with append mode. Each event is serialized to one
  complete line ending in `\n`, then written with a single
  `write_all`.
- **Maximum line size: 16 KiB.** `message` is truncated to 2 KiB, and
  each `reasons` entry to 256 bytes, before serialization. A line that
  would still be too large has its optional fields dropped, and gets
  `"truncated": true`.
- A `finished` or `closed` line is followed by `sync_data`. That line
  is the durability point. `started` lines are not synced.
- When the history directory or a file is created, the parent
  directory is synced (unix; Windows has no directory fsync).
- **Windows:** append mode maps to `FILE_APPEND_DATA`. With one writer
  under the lock, appends cannot interleave.
- **Tests:** `history_line_is_newline_terminated_and_bounded`,
  `history_long_message_is_truncated`.

### 3.3 Concurrent writers *(amended, §12.7, §12.8)*

- Only a holder of the state lock (`StateLock`, one per state
  directory) appends, rotates or repairs. Every command that writes
  history takes that lock first. That is also what serializes
  operations started by the dashboard API (§7).
- Readers (`status`, `history`, `doctor`, the API) never take the lock.
  They tolerate a torn last line. A `started` event without an end is
  shown as `running` while the lock is held.
- **Tests:** `history_writer_requires_the_state_lock` (the writer
  type can only be built from a `StateLock`, enforced by the
  constructor's signature), and `reader_shows_running_while_locked`.

### 3.4 Interrupted writes and malformed records

- A last line without `\n`, or one that does not parse, is a torn
  write. Readers skip it and count it.
- The next writer, under the lock, first truncates the file to the
  byte after the last `\n`. It records the number of removed bytes as
  `repaired_bytes` in its `started` line.
- A malformed line in the middle is skipped and counted. `doctor` and
  `status` report the count as a WARN reason. It is never fatal.
- After any repair, a `started` event whose op has no `finished` or
  `closed` event is closed with a `closed` event.
- **Tests:** `torn_tail_is_skipped_by_readers`,
  `torn_tail_is_truncated_by_the_next_writer`,
  `malformed_middle_line_is_counted_not_fatal`,
  `unclosed_start_is_closed_as_interrupted`.

### 3.5 Rotation and retention *(amended, §12.11)*

- **The cap:** 2000 lines or 4 MiB, whichever is first. It is checked
  before each `started` append.
- **Rotation** runs under the lock:
  1. the newest 1000 lines are kept;
  2. the cut moves earlier so that it never separates a `started`
     from its `finished`;
  3. the newest `finished` line of every `kind` older than the cut is
     carried forward, so "last verified" survives;
  4. the lines before the cut are written to `<app>.1.jsonl`, which
     replaces the previous archive (one generation is kept);
  5. each file is written as a temp file, fsynced and renamed, and then
     the directory is synced.

  Lines are copied byte for byte. `seq` continues from the old file.
- **Tests:** `rotation_keeps_pairs_together`,
  `rotation_carries_latest_of_each_kind`, `rotation_archives_one_generation`.

### 3.6 Corruption handling

- **An unreadable or non-UTF-8 history file:** the command warns on
  stderr and runs anyway. History is never a precondition for a
  backup, a verification or a restore.
- **A missing file** is "no history". Health is then `UNKNOWN`, never
  `OK`.
- **A failed write.** A command whose own work succeeded, but whose
  `finished` line could not be written, exits **3** (partial). The
  category is `history-io`, and stderr names the file. Monitoring then
  sees that the record is missing. A command that failed anyway keeps
  its own exit code.
- **Repair.** `vaultline doctor` reports unreadable files and malformed
  line counts. There is no automatic repair beyond the torn-tail
  truncation. The documented manual repair is to move the file aside.
  The next run starts a new file, and the repository still holds the
  snapshots (`state rebuild`).
- **Tests:** `unwritable_history_exits_partial_after_successful_backup`,
  `missing_history_is_unknown_health`, `non_utf8_history_warns_and_runs`.

### 3.7 Redaction invariants

- No secret value ever appears in history.
- `message` and `reasons` pass the 2.0.1 redaction
  (`redact_secrets` / URI userinfo stripping) before truncation.
- No environment variables, no raw restic stderr, and no command
  output except a hook's, which is redacted and truncated to 4 KiB.
- History field names are fixed by a Rust type, never by free-form
  maps. A test rejects any field name matching
  `password|secret|token|key` (except the names in an allow-list such
  as `kind`).
- **Tests:** `history_leak_test` (every failure fixture, with every
  secret variable set, then grep all history bytes for each value),
  `history_field_names_are_not_secret_like`.

---

## 4. Exit codes and the JSON contract (D-9, final) *(amended, §12.9)*

| Code | Meaning | Categories |
|---|---|---|
| 0 | Success | — |
| 1 | Operational failure not covered below | `io`, `operational`, `storage-io`, `network`, `source-unreadable`, `dump-failed`, `hook-failed`, `restore-conflict`, `internal` |
| 2 | Usage, configuration or validation error (clap usage errors included) | `config`, `usage` |
| 3 | Partial: the operation finished, and something is missing | `partial`, `history-io`, `manifest-unverified` |
| 4 | Verification failed: data or repository is suspect | `verification-failed` |
| 5 | Busy: a lock is held by a live process | `lock-busy` |
| 6 | Credentials: missing, unreadable, or rejected by the repository | `credentials` |
| 7 | Repository missing or unreachable | `repository-missing` |
| 8 | Dependency missing or below the supported version | `dependency` |
| 9 | Timeout: a step exceeded its configured limit | `timeout` |
| 10 | `status` only: health is WARN | — |
| 11 | `status` only: health is FAIL | — |
| 12 | `status` only: health is UNKNOWN | — |
| 130 | Interrupted by a signal (SIGINT, SIGTERM, Ctrl-C) | `interrupted` |

- With several applications, `status` exits with the worst state, in
  the order FAIL > UNKNOWN > WARN > OK.
- **JSON.** With `--json`, a command prints exactly one JSON document
  on stdout. Its fields:
  - `"schema": "vaultline.<command>/1"`;
  - `"outcome"` and `"exit_code"`;
  - `"category"` and the redacted `"message"`, on failure;
  - the command's own data.

  Diagnostics and logs go to stderr only. A failure before the
  command's data exists still prints the document, with its data
  fields absent.
- The categories are stable: they may be added to, never renamed.
  `exit_code` always matches the process exit status.
- One documented exception to "messages never decide": `restic init` on
  an existing repository exits 1 with "already exists", and restic has
  no code for it. Probing first would hang on a missing s3 bucket, so
  `init` treats that message as success.
- **Tests:** `exit_code_table` (one fixture per category, asserting the
  code and the JSON `category`), JSON snapshot tests per command, and
  `json_stdout_is_one_document` (stdout parses as exactly one value).

The restic floor is **0.17.1**. See ADR-013, *accepted*, and §9.

---

## 5. Configuration migration and downgrade (D-3, final)

- `version: 2` is required in a v2 config. A config with no `version`
  is v1, the 2.0.x format.
- 3.0 reads v1 in memory, unchanged on disk, and prints one warning
  per run.
- **`vaultline config migrate --config <file>`:**
  - prints the v2 document and a line diff, and writes nothing;
  - `--check` exits 0 when migration is lossless and 2 otherwise;
  - `--write`:
    - refuses when `<file>.v1.bak` exists;
    - otherwise copies the original to `<file>.v1.bak`;
    - writes the v2 document to a temp file in the same directory,
      fsyncs it and renames it over the original;
    - re-parses the result, and restores the backup if that fails.
- **The v2 document is generated**, so comments in a v1 file are lost.
  The preview says so before `--write`.
- **Validation** is strict in both versions (`deny_unknown_fields`,
  line numbers). `version: 3` or higher is refused, naming the
  version.
- **State v2.** On first write, 3.0 copies `state.json` to
  `state.json.v1.bak` once, then writes `"version": 2`. The history
  directory is seeded with `imported` events.
- **Downgrade to 2.0.x** is refused rather than silently wrong:
  - 2.0.x refuses a state with `version: 2` (it refuses any version
    but 1);
  - 2.0.x refuses a v2 config (`version` is an unknown field there);
  - the documented rollback restores `state.json.v1.bak` and
    `<file>.v1.bak`. Snapshots written by 3.0 remain plain restic
    snapshots, and 2.0.x can restore them with `--from-engine`.
  - **Test:** `v2_config_is_refused_by_the_2x_parser`, which runs the
    pinned 2.0.3 binary in CI.

---

## 6. Security invariants

These hold for every surface: CLI output, `--json`, logs, history,
manifests, state, diagnostics, generated units and the dashboard API.
Each has a test.

1. **No secret value is ever written or printed.** Secrets are the
   repository password, storage keys, FTP/SFTP passwords, database
   passwords, URI userinfo, credential-file and credential-command
   contents, and the API token. Test: the leak test family, extended
   to history, manifests, `state rebuild`, `status --json`,
   `doctor --json` and every API response.
2. **No secret on a command line.** Secrets reach restic and dump tools
   only through the child's environment or stdin. Test: the argv of
   every spawned process is captured in the fake-restic harness and
   grepped.
3. **Exactly one source per secret.** Two configured sources are a
   validation error (D-6).
4. **The child environment is scrubbed.** Every `RESTIC_*` and every
   storage credential variable not set by Vaultline for that call is
   removed (the M7 rule, extended to hooks and credential commands).
5. **Restore safety** (the 2.0.x guarantees, D-8 table): no symlink
   escape, no overwrite by default, setuid/setgid/sticky masked,
   symlinked roots refused, a partial restore promotes nothing, and
   `..` or absolute include paths refused.
6. **The API never executes an arbitrary command.** Every operation is
   an enum variant mapped to a fixed argv of the Vaultline binary
   itself. Application names are checked against the served configs.
   Paths are validated by the same code as the CLI.
7. **The API is authenticated, and local by default** (§7).
8. **File modes.** On unix, the state directory, history, the token file
   and secret files are owner-only. A secret file readable by group or
   world is refused.

---

## 7. Dashboard and local API (D-10) *(amended, §12.1, §12.2, §12.5, §12.8, §12.10)*

The full decision is [ADR-014](../adr/014-dashboard-and-local-api.md).
In brief:

- `vaultline serve` is an optional subcommand of the same binary. It is
  started by the user and is not a permanent daemon: there is no
  scheduler in it, and removing it changes nothing for the CLI.
- It serves a small, versioned JSON API (`/api/v1/…`) on
  `127.0.0.1:8737` by default. A non-loopback address needs
  `--allow-remote`. TLS is the reverse proxy's job, and the docs say so.
- **Authentication:** a bearer token, 32 random bytes from the OS,
  stored in an owner-only token file and compared in constant time.
  No cookies are used, so there is no CSRF surface. The `Host` header
  must match the listen address or `--public-host`, which blocks DNS
  rebinding. No CORS headers are sent.
- **Operations:** the server starts its own binary with a fixed argv
  and `--json`. The CLI's locks, validation, history and exit codes
  therefore apply unchanged. A second operation on a busy application
  is refused with HTTP 409, which mirrors exit 5. Cancellation sends
  the child the same signal as Ctrl-C (Windows: terminate, recorded by
  Vaultline as interrupted).
- **Reads** use the same core functions as `status` and `history`.
- **Config edits** go through the same strict parser and the same
  atomic write with backup as `config migrate --write`. An invalid
  document is never written.
- **The image** `ghcr.io/bloopdex/vaultline-dashboard`: static
  HTML/JS/CSS on a pinned, unprivileged nginx. The image holds no
  Vaultline binary, no restic and no secret. nginx proxies `/api/` to
  `VAULTLINE_API_URL`. The browser holds the token.
- **Compatibility:** the image tag `3.0.x` works with any `vaultline
  serve` that offers API `v1`. The dashboard reads `/api/v1/version`
  and shows a blocking banner when the major version differs.

---

## 8. Component boundaries

| Component | Crate or directory | Responsibility |
|---|---|---|
| Model, config v1/v2, validation | `vaultline-core::{model, config}` | Parse, validate, migrate. No I/O beyond reading the file. |
| Retention planner | `vaultline-core::retention` | Pure plan and explanation (unchanged). |
| Schedule | `vaultline-core::cron` | Next-fire and missed-run computation. |
| State and lock | `vaultline-core::state` | The cache and its atomic save, `StateLock`. |
| History | `vaultline-core::history` (new) | Writer (lock-bound), reader, rotation and repair. |
| Health | `vaultline-core::health` (new) | Pure: history + policy + now → state and reasons. |
| Manifest | `vaultline-core::manifest` (new) | Schema, serialization and validation against tags. |
| Contract | `vaultline-core::error` | Categories, exit codes. |
| restic adapter | `vaultline-cli::engine` | The only place that runs restic. Version check, classification by exit code, normalization of restic JSON. |
| Process helper | `vaultline-cli::process` (new) | Spawn, deadline, signal, grace, kill, environment scrub. |
| Commands | `vaultline-cli::{backup, restore, prune, ops, …}` | Orchestration. |
| Local API | `vaultline-cli::serve` (new) | HTTP framing, auth, routing to the read functions and to argv-built child runs. |
| Dashboard | `dashboard/` (new, not a crate) | Static frontend, nginx config, Containerfile. |

---

## 9. restic compatibility (final)

- **Floor: 0.17.1.** The probes confirmed every reason:
  - `restore --dry-run` exists from 0.17 (probe §4);
  - SIGTERM cleans up its lock from 0.17 (probe §1; 0.16.4 leaves a
    stale lock);
  - stdin-blocked runs need the kill path on ≥ 0.17 (probe §2).

  The 0.16.4 manifest probe passed, so the floor is not raised for D-1
  either. Nothing found requires 0.18.
- **Tested in CI:** 0.17.1 (the floor), 0.18.1 (Ubuntu apt) and 0.20.0
  (pinned, Windows and Linux). 0.16.4 is tested only to prove that 3.0
  refuses it with exit 8.
- **Ubuntu 24.04 ships 0.16.4.** Users there install restic from
  upstream (the official static binary) or run `restic self-update`.
  `doctor` names this path.
- **macOS:** builds from source. There is no release binary and no CI
  job, and the docs say so.

---

## 10. Test strategy

- **Every bug** gets a failing regression test first. Tests are never
  deleted, weakened or ignored to get green. A skipped test is
  reported as skipped, never as passed.
- **Unit (core):** history, health rules (table-driven, synthetic
  history), manifest validation, config migration goldens, retention
  goldens (2.0.1 fixtures, identical keep/forget sets).
- **Integration (CLI, real restic):** every command, against local
  repositories and the existing SFTP/FTP/S3 container fixtures where
  Docker exists. Linux CI enforces Docker coverage with
  `VAULTLINE_REQUIRE_*`. Windows CI reports those tests as skipped.
- **Interruption:** a fake child that sleeps forever (timeout and kill),
  SIGTERM to a real `vaultline backup` during restic (unix),
  interruption of prune, check and restore. Each asserts history,
  lock release and the exit code.
- **Security:** the leak family (§6.1), argv capture (§6.2), env scrub,
  the restore-safety table, API auth (no token, wrong token, wrong
  Host, non-loopback without the flag), and an API test that a crafted
  application name or path cannot reach a shell or escape validation.
- **Compatibility:** CI jobs per restic version (§9), plus the 2.x
  refusal tests (§5).
- **Dashboard:** API contract tests in Rust. Frontend smoke tests in
  CI against a running `vaultline serve`: the image is built, started
  with Docker and with Podman, and checked with `curl` for the static
  page, the proxied API and the security headers. A Trivy scan fails
  on fixable critical or high findings.
- **Release:** the published assets and the published image are pulled
  into an empty environment and smoke-tested, as for 2.0.x.

## 11. Acceptance criteria for 3.0.0

1. Every capability A–L of the 3.0 brief, and the dashboard criteria
   1–10, is implemented, documented and tested, or recorded as not
   done in the release notes with the reason. Nothing is silently
   dropped.
2. CI is green on Linux (0.17.1, 0.18.1, 0.20.0) and Windows (0.20.0),
   with skipped and ignored tests counted and explained.
3. The security review (§6) finds no open critical or high issue.
4. The disaster-recovery test passes: back up, delete the state, run
   `state rebuild`, then restore.
5. The upgrade test passes: a 2.0.3 config and state, upgraded to 3.0,
   then rolled back with the documented steps.
6. The published binaries, checksums, installers and image are
   verified from a clean download.

---

## 12. Review amendments (2026-12-24)

A fresh-context review of §1–§11 and ADR-014 found the defects below.
Each amendment supersedes the text it names. The affected sections are
marked *(amended)*.

1. **The API cannot be a back door to command execution** (§6.6, §7,
   ADR-014 §7).
   - Configs already contain commands (`quiesce.command`, app checks),
     and later hooks and credential commands. An unrestricted config
     `PUT` would let a token holder run anything.
   - So config writes are **off by default**. `serve
     --allow-config-write` enables them.
   - Even then, a write may change only `retention`, `schedule` and
     `verification` (`level`, `schedule`). The server compares the
     candidate with the current file after setting those fields back to
     their current values. Any other difference is refused with HTTP
     403, naming the first differing path.
   - Storage, sources, commands, credentials and restore steps are
     edited on the host, in the file.
   - The documentation says plainly: the token allows running backups,
     verifications and restores as the user who runs `serve`.
2. **nginx must not widen exposure** (ADR-014 §8).
   - The image listens on `127.0.0.1:8080` by default
     (`VAULTLINE_DASHBOARD_LISTEN`).
   - nginx answers only for the host names in `VAULTLINE_DASHBOARD_HOSTS`
     (default `localhost 127.0.0.1`). Any other `Host` gets 421, which
     blocks DNS rebinding through the proxy.
   - Exposing the dashboard beyond loopback is an explicit setting, with
     a reverse proxy for TLS, as for `serve`.
3. **The manifest is its own type** (§2 Schema).
   - It holds only what is known before restic runs: the Vaultline id,
     `app`, `policy`, `started_at`, the source manifest, capture and dump
     paths, the database metadata, the restore metadata and the config
     metadata.
   - It does not hold the engine id, the completion time, `incomplete`
     or `integrity`.
   - `state rebuild` takes the engine id and time from the snapshot
     listing. Completeness is **unknown** unless history records it.
     Health treats an unknown completeness as a WARN reason, never as
     complete.
4. **`recoverable: yes` needs more** (§1).
   - Also required: no failed `check` and no failed `verify` of that
     snapshot since it was made, and an online reconciliation in this
     run.
   - With `--offline`, or when reconciliation fails, it is `unknown`.
   - A failed `check` is a FAIL reason in health (added to D-7's list).
5. **Cancellation never orphans restic, and the server writes no
   history** (ADR-014 §5).
   - On unix, cancel sends SIGTERM to the child. The child forwards it
     to restic (D-5) and writes its own `finished` line.
   - On Windows, cancel runs `taskkill /T /F /PID <child>`, which ends
     the whole process tree, restic included. The child cannot record a
     result, so the next lock holder closes the operation as
     `interrupted` (§3.4). The dead holder's lock is then reclaimed by
     the existing rule.
   - The server never appends to history.
6. **Readers reconcile in memory only** (§2 Crash safety). `status`,
   `doctor` and the API reconcile without saving. Adopting snapshots
   into state happens only in commands that hold the state lock.
7. **"running" comes from the lock record** (§1, §3.3). The state lock
   file also records the `op` id and the application. A reader shows an
   unclosed `started` as `running` only when the lock names that op id
   and its holder is alive. Otherwise it is `interrupted (unclosed)`.
8. **Lock contention is not in history** (§3.3, D-5).
   - A run that cannot take the state lock cannot append. It reports
     `lock-busy` on stderr and with exit 5 only, and the docs say so.
   - The state lock is not retried. `--retry-lock` applies only to
     restic's repository lock.
   - The API starts operations asynchronously: `POST` returns 202 with
     an operation id. `lock-busy` appears in that operation's result.
     The API returns 409 only when the server itself already runs an
     operation for that application.
9. **`status` exit rule** (§4).
   - A usage error, or any invalid config, exits 2.
   - Otherwise, an application whose state, history or repository
     cannot be read is UNKNOWN for that application, with the error as
     the reason, and does not abort the others.
   - The exit code is then the worst health state, FAIL (11) > UNKNOWN
     (12) > WARN (10) > OK (0).
10. **API config writes are conditional** (§7, ADR-014 §7).
    - A write keeps a rolling `<file>.bak`, which is overwritten on each
      write. It is separate from migration's `.v1.bak`.
    - The request must carry the exact text it edited as `base`. When
      the file on disk differs from `base`, the write is refused with
      409, so a concurrent hand edit is never overwritten.
11. **Rotation keeps successes and is crash-ordered** (§3.5).
    - Carried forward: the newest `finished` of every kind, plus the
      newest `success` of every kind, and of `verify` per level.
    - Order: write and rename the archive first, then the main file.
    - A crash in between duplicates lines across the two files. Readers
      de-duplicate by `seq`.
12. **Leak tests use hostile secrets** (§2, §3.7, §6.1). Test secrets
    contain `"`, `\`, `@`, `%`, `:` and a space. The test greps for the
    raw value, its JSON-escaped form and its percent-encoded form.
