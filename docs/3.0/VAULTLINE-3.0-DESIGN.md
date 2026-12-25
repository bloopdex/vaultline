# Vaultline 3.0 — Design (Stage C)

*Status: accepted with [the Phase 0 decisions](VAULTLINE-3.0-DECISIONS.md),
which close every "to define" point below and win where they differ ·
written 2026-12-24*

Every change follows the same template. **Problem**, **Alternatives**,
**Decision and trade-offs**, **Failure modes**, **Security**,
**Performance**, **Testing**, **Migration**, **Definition of Done**.
The problems are the Stage A limitations (L-a … L-j) in
[the research](VAULTLINE-3.0-RESEARCH.md). The classification there
decides which capabilities appear here. Optional items get a short
design so that they fit later. Deferred and rejected items do not
appear.

Rules that apply to every change:

- restic is the engine. **The minimum is restic 0.17.1**, confirmed
  by the compatibility CI and the [probe results](probes/RESTIC-PROBES.md)
  (DECISIONS §9).
- No secret value is ever written to state, history, JSON output, logs
  or a generated unit. Every new output surface gets a leak test in the
  style of `no_failure_path_ever_prints_a_password`.
- No silent behavior change. A changed default is named in the
  CHANGELOG and the upgrade guide, and where possible warned at
  runtime.
- Existing components are extended where they work: retention
  (`vaultline-core::retention`), cron (`cron.rs`), the state lock, the
  restic wrapper and the restore promotion. They are not rewritten.

---

## D-1 Self-describing repository

**Problem (L-a).** The recovery manifest (source manifest, capture
paths, dump paths, restore metadata) lives only in host-local
`state.json`. Lose the host and its state, and a procedure restore is
impossible. Only raw `--from-engine` remains. The same split lets state
and repository drift apart, which produced H2 and leaves GONE detection
to prune.

**Alternatives.**
1. Keep host state as the truth and document offsite copies of the
   state dir. This is the 2.x status quo; it relies on the operator.
2. Store a manifest in a separate object next to the repository (an
   extra file in the bucket). Rejected: it is outside restic's
   encryption and integrity checks, and needs per-backend code.
3. **Tag every snapshot, and write the manifest as a file inside the
   snapshot itself.** It is encrypted, deduplicated, verified by
   `check` and forgotten with its snapshot.
4. Keep the manifest only in tags. Rejected: tags cannot hold a
   structured record (no commas) and are visible in `restic snapshots`
   output.

**Decision.** Option 3.
- Each backup adds the tags `vaultline`, `vl-app=<name>`,
  `vl-id=<vaultline snapshot id>` and `vl-format=3`, plus
  `vl-policy=<name>` from D-4.
- A redacted JSON manifest is staged at `.vaultline/manifest.json` in a
  staging directory that enters `backup_paths`. Staged dumps and git
  mirrors already enter the snapshot this way (`backup.rs` ~800–870).
  The manifest is the `BackupSnapshot` record without `integrity`:
  integrity is learned after the snapshot exists, and a snapshot is
  immutable.
- **`state.json` becomes a cache.** `vaultline state rebuild` lists
  `--tag vaultline` snapshots, reads each manifest with `restic dump`,
  and reconstructs the records. It marks verification `L1` (verification
  history is host-local, D-2) and reports snapshots without a manifest
  as `legacy`.
- Every operation that reads state reconciles it with the engine's
  snapshot list first. This generalizes the GONE detection from prune.

**Failure modes.**
- The manifest stage fails: the backup fails before restic runs, as a
  failed dump does today.
- An engine snapshot has tags but no manifest (a crash, a manual
  edit): rebuild lists it as `orphaned` and never deletes it.
- Manifest and state disagree: the repository wins for content
  metadata, and state wins only for verification results.
- A manifest is written by a newer format: rebuild refuses that entry,
  names the format, and continues with the others.

**Security.** The manifest lives inside the encrypted repository and
holds the same redacted metadata state already holds: names, kinds and
paths, never values. The paths are already recorded by restic itself.
Tags are visible to anyone holding the repository key, which can read
the data anyway. A test asserts that no configured secret appears in
the manifest bytes.

**Performance.** One small file per snapshot. Rebuild costs one
`restic dump` per snapshot and runs only on demand. Reconciliation is
one `restic snapshots --json --tag vaultline` per command, which 2.x
already pays inside prune.

**Testing.**
- A disaster-recovery test: back up, delete the state dir, run
  `state rebuild`, then a procedure restore with `--verify`; it must
  reach L6 in the rehearsal fixture.
- Legacy snapshots: a fixture repository written by 2.0.1 must still
  restore through its state and through `--from-engine`.
- Orphan and format-refusal unit tests.

**Migration.** 2.0.x snapshots stay as they are. They cannot be
retagged safely, because `restic tag` rewrites the snapshot object
under a new id and would break every state reference. They stay
restorable through the migrated state. New snapshots are
self-describing from the first 3.0 backup. The upgrade guide tells
users to keep the 2.x state dir until the last legacy snapshot ages
out.

**Definition of Done.**
- The disaster-recovery test passes in CI on Linux and Windows.
- `state rebuild` is documented in `disaster-recovery.md`, replacing
  "only if you copied it offsite".
- The leak test covers the manifest.

**Probe result** ([probes §5](probes/RESTIC-PROBES.md)). `ls` finds the
manifest, but it walks the whole tree, even when filtered. The
manifest's path is therefore recorded in a `vl-manifest=` tag and read
with `restic dump`, with `ls` only as a fallback. The final format,
tags and discovery are in DECISIONS §2.

---

## D-2 Execution history

**Problem (L-b, L-i).** Only successes are recorded, and verification
results overwrite one another. "When did this last fail, and why?" has
no answer, so health status (D-7) and missed-run detection have
nothing to work from.

**Alternatives.**
1. Extend `state.json` with event lists. Rejected: a growing document
   that is rewritten whole on every run.
2. SQLite (as Backrest does). Rejected for now. It adds a C dependency
   to vet (`rusqlite` with bundled SQLite), and the volume is a few
   entries per application per day.
3. **Append-only JSON Lines, one file per application**:
   `<state_dir>/history/<app>.jsonl`.

**Decision.** Option 3, under the existing state lock.
- Each operation (backup, verify, restore, prune, unlock, drill and a
  schedule tick that ran nothing) appends a `started` line and a
  `finished` line, sharing an operation id.
- A `finished` line records: `kind`, `started_at`, `finished_at`,
  `outcome` (`success`, `partial`, `failed`, `interrupted`, `skipped`),
  `category` (D-9), the redacted `message`, `level_reached`, snapshot
  ids, counts, the restic and Vaultline versions, and the policy.
- A `started` line with no `finished` line while the lock is free is
  reported as `interrupted` by the next run, and a closing line is
  appended.
- Retention of history is bounded: by default 1000 entries per
  application, rewritten atomically (temp file, fsync, rename, as in
  the M4 fix) when exceeded. The latest result of each kind is always
  kept.
- `IntegrityInfo` in state stays as a derived cache of the latest
  verification. History is the record.

**Failure modes.**
- A torn last line after a power loss: the reader skips an unparseable
  final line with a warning and never fails the command.
- A history file that cannot be written: the operation still runs, and
  the failure is reported (stderr and exit code). The history is the
  record of the backup, never a precondition for it.
- Clock skew: entries are ordered by file position, not by timestamp.

**Security.** `message` passes through the same redaction as 2.0.1
diagnostics. Raw restic stderr is never stored. Hook output (D-5) is
stored truncated (4 KiB) after redaction. The directory is created
0700, the files 0600, on unix. A leak test runs every failure path and
greps history for each secret.

**Performance.** One append per operation edge. Reading for `status`
scans one file, which stays under 1000 lines.

**Testing.** Unit tests for the writer, the torn-line reader,
interrupted detection and the rotation boundary. Integration: a failed
backup, a failed verification and a restore each leave the expected
entries. The leak test.

**Migration.** No history exists in 2.x. On first run, 3.0 seeds one
`imported` entry per recorded snapshot and prune record, marked as
imported, so health has a baseline. State gets `STATE_VERSION = 2`.
Every 2.x binary already refuses a state file whose `version` is not 1
(`State::load`, test `unsupported_state_version_is_refused`), so 2.0.x
refuses a v2 state rather than rewriting it. No 2.0.x change is needed.

**Format decision (owner, 2026-12-24): JSON Lines is accepted.** It is
a decision, not permission to implement. **Before any history code is
written**, the points below must be specified, reviewed and agreed.
Each has a proposed starting point.

1. **Schema and evolution.**
   - Every line is one JSON object with `"schema":
     "vaultline.history/<n>"`, an operation id, an `event`
     (`started`, `finished`, `closed` for an interrupted run that a later
     run closes, or `imported`) and a per-file sequence number.
   - Within a schema version, fields are only added. Readers ignore
     unknown fields.
   - Removing a field or changing its meaning bumps `<n>`. A reader
     supports `<n>` and `<n-1>`, and a file can mix the two after an
     upgrade.
   - Old lines are never rewritten to a new schema, except by rotation.
     Rotation copies lines verbatim.
   - To define: the full field list per event, the id format, and
     which fields are required.
2. **Append and flush semantics.**
   - One event is one complete line ending in `\n`, written with a
     single write call on a file opened for append.
   - A `finished` or `closed` line is followed by fsync. That line is
     the durability point. `started` lines are not synced.
   - To define:
     - the maximum line size, with longer fields truncated before
       serialization;
     - whether the directory is synced on file creation;
     - Windows append semantics.
3. **Concurrent writers.**
   - Only a holder of the per-application state lock writes, and
     every writing command takes that lock.
   - Readers (`status`, `doctor`) read without the lock and must
     tolerate a partial last line.
   - A test asserts that no write path runs without the lock.
   - To define: what a reader shows while a run is in progress.
4. **Interrupted writes and malformed records.**
   - A last line without `\n`, or one that does not parse, is a torn
     write. Readers skip it with a warning.
   - The next writer, holding the lock, first truncates the file back
     to the last `\n`. It records the number of truncated bytes in its
     own `started` line.
   - A malformed line in the middle is skipped and counted, and
     `doctor` reports the count. It is never fatal.
   - A `started` line with no `finished` line while the lock is free
     is closed as `interrupted` (above).
5. **Rotation and retention.**
   - The cap is per application (1000 lines proposed).
   - Rotation runs under the lock: write a temp file, fsync it, rename
     it over the original, fsync the directory.
   - The newest entry of each kind is always kept.
   - To define:
     - whether rotated-out lines are kept in one archive file or
       dropped;
     - whether there is also a byte cap;
     - that rotation never splits a `started`/`finished` pair.
6. **Corruption handling.**
   - An unreadable or non-UTF-8 file makes the command warn and run
     anyway. History is never a precondition for a backup.
   - A missing file is "no history". `status` then reports health as
     unknown, never OK.
   - To define:
     - whether `doctor` offers a repair (rename the bad file aside, then
       start a new one);
     - the exit code when history cannot be written. D-9 lists none
       today.
7. **Redaction invariants.**
   - No secret value appears in history, ever. `message` passes the
     2.0.1 redaction, and URLs are credential-redacted.
   - No environment, no raw restic stderr, and hook output only after
     redaction and truncation.
   - The leak test runs every failure path and greps history for each
     secret.
   - A schema test rejects field names that suggest secrets.

**Resolved:** the seven are decisions, with their tests named, in
[DECISIONS §3](VAULTLINE-3.0-DECISIONS.md). They supersede the
proposals above, including the 1000-line cap (now 2000 lines or 4 MiB,
with one archive generation).

**Definition of Done.** Every command that changes or verifies
anything writes history. `status` reads it. Leak test green. The
format is documented in `observability.md` with a schema line
(`"schema": "vaultline.history/1"`).

---

## D-3 Versioned configuration and migration

**Problem (L-f).** A config has no version. ADR-010 changed the format
with no migration. Every change in D-4 to D-6 needs a schema change.

**Alternatives.**
1. Keep the schema unversioned and add only optional fields. That
   cannot express named policies without ambiguity.
2. **A `version:` field, a typed v2 schema, and an explicit migrator.**
3. Auto-rewrite configs on load. Rejected: it changes the user's files
   silently.

**Decision.** Option 2.
- A config with no `version` is v1, the 2.0.x format.
- 3.0 **reads v1 unchanged** by converting it in memory to v2, which
  is lossless because v1 maps to a single `default` policy. It prints
  one warning per run naming `vaultline config migrate`. Scheduled jobs
  keep working the day the binary is upgraded.
- `vaultline config migrate` prints the v2 document and a diff.
  `--write` saves it and keeps `<file>.v1.bak`. `--check` exits
  non-zero if migration would lose or change anything.
- A v1 field with no lossless v2 mapping makes migration refuse and
  name the field. It never guesses.

**Failure modes.** A config newer than the binary: refused, naming the
version. A hand-edited, invalid v2: the strict parsing errors of
ADR-010, with line numbers, as today.

**Security.** Configs hold env-var and credential names, never values.
That stays true in v2. The migrator copies names; it never resolves
them.

**Performance.** Negligible.

**Testing.**
- Golden tests: every template `init` generates, and the configs in
  the test suites, migrated and compared field by field with their v1
  meaning.
- Retention golden test: the 2.0.1 retention fixtures planned through
  v1-in-memory and through migrated v2 must produce identical keep and
  forget sets.
- Round trip: v1 → v2 → load → the same `Application`.

**Migration.** This is the migration mechanism. The upgrade guide
walks through `migrate --check`, then `migrate --write`.

**Definition of Done.** All templates migrate losslessly. `validate`
accepts both versions. `config.md` documents v2 and the v1
compatibility window: v1 is read throughout 3.x, and its removal is a
4.0 decision.

---

## D-4 Named policies and per-source behavior

**Problem (L-c).** One schedule, one retention and one verification
policy per application. A database dumped hourly and an uploads tree
backed up nightly cannot be expressed.

**Alternatives.**
1. Several applications per concern, each with its own config. This
   works today, but it splits one application's restore procedure
   across configs.
2. **Named policies within an application, referenced by sources.**
3. A policy language with inheritance. Rejected: no evidence of need,
   and it makes retention harder to explain.

**Decision.** Option 2.
- `policies:` maps a name to `{ schedule, retention, verification,
  maintenance }`. Each source names a `policy:`. The application has a
  `default_policy`.
- **One restic snapshot per policy group per run.** Sources sharing a
  policy are captured together into one snapshot, tagged
  `vl-policy=<name>`. Retention is planned per policy over that
  policy's snapshots, with the existing explainable planner unchanged.
- A restore picks, for each policy group, the latest snapshot at or
  before the requested time. Consistency across groups is **not**
  guaranteed: two groups captured at different times are restored from
  different times. The documentation says so plainly. Sources that must
  be consistent (a database and its uploads) belong in the same policy.
- Maintenance (prune, the L2+ check) is scheduled per repository, not
  per policy. One prune per repository avoids lock fights.
- `retention.append_only: true` on a repository makes `prune --apply`
  refuse from this host. The advice is restic's: forget from a trusted
  client (research B.4).

**Failure modes.**
- A source with an unknown policy: a validation error.
- Two policies due at the same moment: they run sequentially under the
  state lock, in declared order.
- One group fails: the others still run, and the run reports `partial`
  (D-9) with the failed group named.

**Security.** No change.

**Performance.** More snapshots for the same data. restic deduplicates
across snapshots, so storage is unchanged. Snapshot-list operations
grow linearly, which is negligible at these counts.

**Testing.**
- **Dry-run equals apply**: a test computes the plan, applies it, and
  asserts that the forgotten set is exactly the previewed set. This
  makes the ADR-005 invariant executable.
- Per-policy retention golden tests.
- A partial-run test where one group's source is unreadable.
- The cross-group restore-time selection test.

**Migration.** v1 maps to one `default` policy holding today's
schedule, retention and verification. All sources map to it, which
means one snapshot per run, exactly as today.

**Definition of Done.** Policies documented in `config.md`, with
worked examples. Retention explanations name the policy. The
dry-run-equals-apply test is in CI.

**Optional extension (not 3.0 core): multi-destination.** `storage`
becomes a named list, and a policy names its destinations. Each
destination is its own restic run, its own history entry and its own
retention. `restic copy` is the alternative for "the same snapshot,
twice". It is designed here only so that D-4's schema leaves room for
it: `destinations: [name]` defaults to the single storage.

*Owner decision 2026-12-24: it stays optional.* It is promoted to core
only when all of the following hold:
- **A concrete requirement.** There is a user need for 3-2-1 inside one
  Vaultline run that a second config or `restic copy` on a timer
  cannot meet, stated as a scenario.
- **The base model is done.** Single-destination policies (D-4) are
  implemented, and their dry-run-equals-apply test is green.
- **History and health can represent it.** History (D-2) and health
  (D-7) represent a per-destination outcome, where one destination
  failing is `partial` (exit 3). The schema reserves the destination
  field from the start.
- **Credentials.** The credential design (D-6) handles one secret per
  destination, with the exactly-one-source rule.
- **Retention.** Retention per destination is defined and has golden
  tests.
- **A CI proof.** A test with two real repositories (local plus the
  SFTP loopback) shows that a failure in one destination leaves the
  other's snapshot and retention intact.

---

## D-5 Bounded execution: timeouts, cancellation, retries, hooks

**Problem (L-d).** `quiesce`, database dumps, app checks and restic
have no timeouts. A hung `pg_dump` blocks every later run. Transient
storage errors fail a run outright. Generated units have no
`TimeoutStartSec`.

**Alternatives.**
1. Rely on systemd's `TimeoutStartSec` alone. That kills the whole
   process tree without a history record, and cron has no equivalent.
2. **Per-step timeouts in Vaultline, with a unit-level backstop.**

**Decision.** Option 2.
- **Timeouts.**
  - Every subprocess runs through one helper: spawn, wait with a
    deadline, SIGTERM (or terminate on Windows), a 30 s grace, then
    kill.
  - Defaults: hooks, `quiesce` and app checks 10 min. Database dumps
    and restic have no default timeout, because a large backup can run
    for hours. A default that kills it would be a silent behavior
    change.
  - Per-step `timeout:` in policies and sources.
  - Generated units get `TimeoutStartSec=` from the largest configured
    timeout plus a margin, or no limit when a step is unbounded.
- **Cancellation.** SIGTERM and SIGINT are forwarded to the running
  child. restic ≥ 0.17 shuts down cleanly on SIGTERM. Vaultline waits,
  records `interrupted` in history, releases its lock, and exits 130.
- **Retries.**
  - Only for transient categories (D-9): `lock-busy`, `storage-io`
    and `network`. Never for `auth`, `config` or `repository-missing`.
  - Never for a run that already produced a snapshot.
  - Exponential backoff from 30 s, capped at 3 attempts by default.
  - Lock waits use restic's `--retry-lock` (0.16+) rather than a
    Vaultline loop.
  - Each attempt is a history line.
- **Hooks.**
  - `pre` and `post` hooks per policy or source.
  - Each hook is an argv array, never a shell string.
  - It runs with the scrubbed environment of the M7 fix and its own
    timeout.
  - `on_failure: abort | continue` decides what a hook failure does.
  - Post hooks receive `VAULTLINE_OUTCOME` and `VAULTLINE_OPERATION_ID`,
    and never a secret.
  - Output is captured, redacted and truncated into history.

**Failure modes.**
- A child that ignores SIGTERM is killed after the grace period and
  recorded as such. Probed: restic ≥ 0.17 blocked on stdin acknowledges
  SIGTERM ("cleaning up") but never exits, so the kill after the grace
  period is required ([probes §2](probes/RESTIC-PROBES.md)).
- Cancellation order for a piped dump: close or kill the producer of
  restic's stdin first, then signal restic, then wait the grace period,
  then kill. Whether closing stdin alone lets restic exit cleanly is
  unprobed. It is a Phase 3 test.
- A timeout during the restic backup:
  - restic ≥ 0.17 cancels, removes its lock and writes no snapshot.
    The repository passes `check`, which was probed on 0.17.1, 0.18.1
    and 0.20.0.
  - After a kill, the next run's stale-lock handling (ADR-012) applies.
    A kill during the probed stdin wait left no lock, because restic
    had already removed it.
- A post hook that fails does not change a successful backup's
  outcome. It is recorded as a separate failure.

**Security.**
- argv-only hooks remove shell injection from config values.
- Hooks are code that the config owner already controls, so a hook is
  as trusted as the config file. 3.0's `validate` refuses a
  world-writable config (on unix).
- The environment scrub keeps `RESTIC_PASSWORD*` away from hooks.

**Performance.** The polling wait costs nothing measurable. Retries
add wall time only on failure.

**Testing.**
- A child that sleeps forever is killed at its timeout, recorded, and
  the lock is released.
- A SIGTERM during a fake restic leaves an `interrupted` entry and
  exits 130 (unix CI).
- Retry tests per category: retried, and never retried.
- Hook tests: argv quoting, environment scrub, output redaction,
  abort and continue.

**Migration.** v1 has no timeouts, retries or hooks. The defaults
leave dumps and restic unbounded, so nothing that works today is
killed after the upgrade. The 10 min default for `quiesce` and app
checks is a behavior change, named in the upgrade guide; v1 configs
migrate with it explicit.

**Definition of Done.**
- Every subprocess goes through the helper (enforced by a grep test in
  CI over `Command::new`).
- The tests above pass.
- `config.md` documents every default.

---

## D-6 Credential sources

**Problem (L-h).** Secrets are only environment variables. The timer
path writes them to a plaintext 0600 env file. There is no systemd
credential support and no password command.

**Alternatives.**
1. Keep env vars only. That is the status quo.
2. **Add sources: a systemd credential, a file and a command. Exactly
   one source per secret.**
3. A precedence chain across several sources for one secret (as
   borgmatic does). Rejected: two configured sources make it ambiguous
   which secret is in use, and precedence bugs are security bugs.

**Decision.** Option 2.
- Each secret field takes exactly one of:
  - `*_env` (today's form);
  - `*_credential: <name>`, read from `$CREDENTIALS_DIRECTORY/<name>`
    (systemd `LoadCredential`, systemd ≥ 247);
  - `*_file: <path>`. On unix it is refused unless the file is owned by
    the running user and not group- or world-readable.
  - `*_command: [argv]`. stdout is the secret, with a timeout of 30 s.
- `validate` rejects a secret field with two sources.
- The value is passed to restic exactly as today (`RESTIC_PASSWORD` in
  the child environment, after the M7 scrub).
- `timer generate` emits `LoadCredential=` for `*_credential` fields.
  When systemd ≥ 250, `doctor` suggests `LoadCredentialEncrypted=`.
- **Optional:** `vaultline key rotate`, which wraps `restic key add`,
  verifies the new key, then runs `key remove` on the old one, and
  records the rotation in history without either value.

**Failure modes.**
- The credential is missing at run time: a `credentials` category error
  naming the source (the env-var *name*, the credential name or the
  file path), never the value.
- The command hangs: timeout.
- The command fails: its stderr is redacted, and the value is never
  printed.

**Security.**
- The file-permission check stops world-readable secret files.
- The command output is held in memory only, and never logged or
  stored.
- A leak test covers each source, success and failure.
- Least-privilege docs: a dedicated `vaultline` system user, a
  per-backend credential scope (an S3 key limited to the bucket; an
  SFTP account limited to the repository path), and an append-only
  rest-server for untrusted hosts.

**Performance.** One read or command per run.

**Testing.** Per-source unit tests. The two-sources validation error.
Permission refusal (unix). Generated-unit tests with
`systemd-analyze verify` on ubuntu CI. The leak tests.

**Migration.** v1 `*_env` fields map to themselves. The existing
`EnvironmentFile=` units keep working. `timer generate` prints the
`LoadCredential` alternative; it does not switch unasked.

**Definition of Done.** All four sources documented in `security.md`
with the precedence rule: exactly one source; restic's own
`RESTIC_PASSWORD_*` variables are always scrubbed. Tests green on both
CI platforms (the file-permission check on unix only).

---

## D-7 Health status, missed runs and `doctor`

**Problem (L-b, L-i, the product goal).** `status` shows the last
snapshot. It cannot say whether the application is *recoverable now*:
whether backups are on schedule, whether verification is current, or
whether the last attempt failed.

**Alternatives.**
1. Leave interpretation to external monitoring of logs. That is the
   status quo.
2. **A derived health status with stated reasons, computed on demand
   from history and policy.**
3. A daemon that watches and alerts. Rejected (research Area 6):
   systemd and cron already trigger runs, and health can be computed
   whenever anyone asks. The optional dashboard (ADR-014) reads the
   same computation through `vaultline serve`; it does not watch.

**Decision.** Option 2.
- `vaultline status [--json]` reports, per application and policy:
  `OK`, `WARN`, `FAIL` or `UNKNOWN`, with each reason.
- **Rules:**
  - **FAIL**:
    - the latest backup attempt failed;
    - the latest verification at any level failed;
    - no successful backup since two expected schedule fires ago.
  - **WARN**:
    - a single missed fire;
    - the latest backup is `incomplete`;
    - verification older than the policy's verification interval;
    - a reclamation is pending (ADR-012);
    - a stale lock is held;
    - the restic version is below the recommended version.
  - **UNKNOWN**: no history.
- **Missed-run detection** uses the existing `cron.rs` `next_after`.
  Fire times expected between the last success and now, minus a grace
  (default 15 min), are compared with history.
- The status shows **"last verified recoverable"** separately from
  **"last backed up"**. The level and the date are each stated with the
  B.2 meaning of that level.
- `doctor` gains these checks:
  - the restic version is at least the floor;
  - the systemd version and its credential capability;
  - every secret source resolves for the timer's user (the A.2 timer-env
    gap);
  - history is writable;
  - the repository is reachable with the configured credentials;
  - clock sanity: now is not before the latest history entry;
  - the generated unit matches the current config.
- **Optional notifications:**
  - `timer generate` emits `OnFailure=vaultline-notify@%n.service`;
  - a `notify:` hook (an argv array, D-5) runs on a state change;
  - no built-in HTTP client, because M8 shows TLS is not free. A
    health-check ping uses a hook (`curl …`).

**Failure modes.** A corrupt history line is skipped and reported as a
WARN reason. The schedule cannot be parsed: a validation error, as
today.

**Security.** The JSON shows names, timestamps, categories and
redacted messages. Repository URLs are shown with userinfo stripped,
and secrets never appear. A leak test runs on `status --json` and on
`doctor --json` after each failure fixture.

**Performance.** One history file read per application, plus at most
one `restic snapshots` for reconciliation. `status --offline` skips the
engine call.

**Testing.** A table-driven test of the health rules against
synthetic history. Missed-run tests across DST, using UTC per M2. An
integration test with a failed verification that turns status to FAIL.
A test per new `doctor` check.

**Migration.** New output. The 2.x `status` fields stay in the JSON as
a subset (D-9 compatibility).

**Definition of Done.** Rules documented in `observability.md` with the
exact meaning of each state. `status` exit codes per D-9. Tests green.

---

## D-8 Recovery: preview, overwrite policy, selective restore, reports, drills

**Problem.** Restore works, and 2.0.1 made its outcome honest (B2). But
it gives no preview of what it would change at the destination, no
choice of overwrite behavior, no path-level selection, and no record
of what was restored and how long it took.

**Alternatives.** Build the preview in Vaultline by walking `restic ls`
and stat-ing the destination, or **use `restic restore --dry-run`
(0.17+), which already applies restic's own overwrite logic.** The
second is chosen: the preview and the execution then come from the
same code (restic's), so they cannot disagree.

**Decision.**
- **`restore --preview`** (it replaces `--dry-run`, which stays as an
  alias):
  - per source, runs `restic restore --dry-run --json` with the same
    `--overwrite`, `--include` and target arguments that the real run
    will use;
  - reports files to create, overwrite, skip and delete, and the bytes;
  - prints the conflicts.
- **The 2.0.1 behavior stays the default:**
  - restore to staging;
  - promote with create-new, so no existing file is overwritten;
  - mask setuid, setgid and sticky bits;
  - refuse symlinked roots.
- **`--overwrite if-newer|always`:**
  - opt-in;
  - printed in the preview;
  - recorded in history;
  - requires `--yes` when the preview shows overwrites.
- **Selective restore** (new; today a restore runs the whole
  procedure): `--source <name>` plus `--include <path>` within it,
  passed to restic's `--include`. Paths are validated as relative and
  free of `..`.
- **Destination validation:** refuse `/`, the state dir, the
  repository path (local and SFTP-local) and a target inside a source
  being backed up. A non-empty target is allowed only with a preview
  that shows no overwrites, or with an explicit `--overwrite`.
- **Post-restore verification** (exists as `--verify`) records its
  level in history.
- **Restore report:** the history entry carries the counts, bytes,
  duration, conflicts, level reached and snapshot ids.
  `restore --json` prints it.
- **Optional, recovery drills:** a policy `drill:` schedule runs the
  L6 rehearsal (exists) and records duration as the **observed RTO for
  this fixture on this host**. The report says what that number does
  not cover: production data volume, a different host, network
  restore.

**Failure modes.**
- Preview and execution diverge because the destination changed in
  between: execution with the default policy still refuses overwrites,
  so it cannot do more than the preview showed. With
  `--overwrite always` the report lists the actual changes.
- A partial restore (restic exit 1 with item errors) fails the
  operation (B2), and the report lists the items.

**Security — the guarantees, each with a named regression test that
must exist before any recovery code changes:**

| Guarantee | Existing test (2.0.1) or new |
|---|---|
| A snapshot symlink cannot escape the target | `malicious_symlink_does_not_escape` (exists) |
| Promotion never overwrites (default) | `from_engine_never_overwrites_existing_files` (exists) + a procedure-restore variant (new) |
| setuid/setgid/sticky are masked | exists (unix unit) |
| A symlinked target root is refused | exists |
| `..` and absolute `--include` paths are refused | new |
| The destination may not be `/`, the state dir or the repository | new |
| `--overwrite always` without `--yes` refuses when the preview shows overwrites | new |
| A partial restore promotes nothing | `a_corrupted_repository_fails_the_restore_and_promotes_nothing` (exists) |
| The preview's file set equals the executed file set (default policy) | new |

**Performance.** The preview is a dry-run restore: it reads metadata
only, not pack data.

**Testing.** The table above, plus preview tests against the
recorded 0.17.1 and 0.20.0 output, and a drill-record test.

**Probe findings that constrain the preview**
([probes §4](probes/RESTIC-PROBES.md)):
- `--dry-run` exists from 0.17 and needs `-vv` for per-item lines.
- It does not create the target.
- Its actions (`restored`, `updated`, `unchanged`, `deleted`) match the
  real run.
- Count from the `verbose_status` lines. The `deleted` item path
  changed form between 0.18.1 and 0.20.0, and only 0.20.0 has
  `files_deleted` in its summary.
- "Overwrite" means `action: updated`. Directories are always reported
  as `restored`, even when they exist.

**Migration.** `--dry-run` keeps working as an alias. The default is
unchanged.

**Implementation note (Phase 6).** The preview is not built on `restic
restore --dry-run`. Vaultline restores into an empty staging directory
and then promotes into the procedure's targets (through the path map),
so restic's overwrite logic never sees the destinations, and a dry run
into staging reports every item as `restored`. The preview instead
lists the snapshot (`restic ls --json`, which every supported version
prints alike) and classifies each destination in Vaultline. The restore
computes the same plan and promotes exactly its entries, checking each
again before writing it, so the preview-equals-execution guarantee
holds by construction and is tested. `--overwrite` and the conflict
rules are Vaultline's, not restic's. Selective restore still passes
`--include` to restic, in `\C\...` form on Windows (the `/C/...` form
matches nothing on 0.20.0). Drills are not implemented.

**Definition of Done.** Every guarantee in the table has its test in
CI on both platforms (symlink tests: unix and elevated Windows). The
preview output is documented in `cli.md`.

---

## D-9 The automation contract: exit codes, JSON, error categories, restic floor

**Problem (L-e, L-g).** Exit codes are 0, 1 and 2, so a partial backup
looks like a failure. JSON output exists for some commands, without a
documented schema. Failure classification parses restic's messages,
because restic 0.16.4 has no exit codes for them.

**Alternatives.**
- Keep 0, 1 and 2 and put detail only in JSON. That is safe for
  scripts, but `systemd` `OnFailure=` and cron mail see only the exit
  code.
- **Keep 0 and 2 exactly, and split today's 1 into sub-codes.** A
  script that tests for non-zero is unaffected. A script that tests
  `== 1` breaks, which is why this is a major-version change.

**Decision.**
- **Exit codes** (superseded by the final table in DECISIONS §4,
  which adds 9 timeout and 12 status UNKNOWN):

  | Code | Meaning |
  |---|---|
  | 0 | Success |
  | 1 | Failure not covered below |
  | 2 | Usage, configuration or validation error (unchanged) |
  | 3 | Partial: the operation finished but is incomplete (an `incomplete` backup, a policy group failed) |
  | 4 | Verification failed: the data is suspect |
  | 5 | Busy: lock contention after the retries |
  | 6 | Credentials: missing, or rejected by the repository |
  | 7 | Repository missing or unreachable |
  | 8 | Dependency missing or too old (restic, sqlite3, a dump tool) |
  | 10 | `status` only: health WARN |
  | 11 | `status` only: health FAIL |
  | 130 | Interrupted |

- **Error categories:** `config`, `credentials`, `repository-missing`,
  `network`, `storage-io`, `lock-busy`, `source-unreadable`,
  `dump-failed`, `hook-failed`, `timeout`, `verification-failed`,
  `restore-conflict`, `dependency`, `interrupted`, `internal`. Each
  maps to one exit code. The names are stable: they may be added to,
  never renamed.
- **JSON:**
  - every command takes `--json` and prints exactly one document on
    stdout, with `"schema": "vaultline.<command>/1"`, `"outcome"`,
    `"category"` (on failure), the redacted `"message"` and the command
    data;
  - diagnostics go to stderr only;
  - this fixes the A.2 `prune --json` stdout mixing.
- **The restic floor is 0.17.1:**
  - checked once per run via `restic version`, and in `doctor`;
  - below it, the run fails with exit 8, naming the upgrade path (the
    official static binary or `restic self-update`);
  - classification uses restic's exit codes 3, 10, 11 and 12. The
    `exit_error` JSON (0.18+) adds detail when it is present;
  - **interruption is Vaultline's own knowledge, not restic's exit
    code.** Probed: a SIGTERM'd restic exits 1 ("context canceled") on
    0.17.1 and 0.18.1, and 130 only on 0.20.0
    ([probes §1](probes/RESTIC-PROBES.md)). Exit 130 from restic is
    supporting evidence, never the only evidence;
  - `forget <ids>` prints nothing on stdout, even with `--json`, on
    every probed version. Unknown ids are ignored with exit 0 up to
    0.18.1, and on 0.20.0 the whole command fails with exit 1 and
    forgets nothing ([probes §3](probes/RESTIC-PROBES.md)). The result
    is therefore taken from a fresh `snapshots --json`, never from
    `forget`'s exit code or output;
  - message text is only displayed, never parsed for control flow;
  - the 0.16.4 classifier stays on `release/2.0.x`.
- **Compatibility policy (3.x):**
  - exit codes and category names fixed;
  - JSON fields additive only;
  - a schema version bump for any removal;
  - flags deprecated with a runtime warning for at least one minor
    release before removal in the next major.

**Failure modes.** An unknown restic exit code is `internal` (1),
never success. A restic version that cannot be parsed is refused with
exit 8 and the raw version line.

**Security.** JSON carries the same redacted fields as text. Leak
tests cover every `--json` command's failure output.

**Performance.** One `restic version` per run, a few milliseconds.

**Testing.**
- An exit-code table test: each category fixture produces its code.
- The `classify_failure` unit tests in `engine.rs`, extended with a
  fixture for each restic exit code.
- A JSON schema snapshot test per command, which catches accidental
  field removal.
- A CI job pinned to **restic 0.17.1** (the floor) in addition to the
  current 0.18.1 and 0.20.0 jobs.

**Migration.** The upgrade guide gives the old-to-new exit-code table
and calls out `== 1` checks. JSON field names that exist in 2.0.1 keep
their names.

**Definition of Done.**
- `cli.md` documents the contract.
- The table test, the schema snapshots and the 0.17.1 CI job are green.
- No `contains(` on restic stderr remains in control flow (a grep test).

---

## Dependencies between designs

- D-9 (the contract and the restic floor) and D-3 (config versioning)
  come first. Every other design uses them.
- D-2 (history) depends on D-9 for its categories.
- D-1 (the self-describing repository) depends on D-2. Rebuild records
  verification as unknown, and history keeps verification results.
- D-4 (policies) depends on D-3, and on D-1 for its tags.
- D-5 (bounded execution) depends on D-9 and D-2.
- D-6 (credentials) depends on D-3.
- D-7 (health) depends on D-2, D-4 and D-9.
- D-8 (recovery) depends on D-2 and D-9, and on the floor (0.17
  `--dry-run`).

The order is fixed in [the roadmap](VAULTLINE-3.0-ROADMAP.md).
