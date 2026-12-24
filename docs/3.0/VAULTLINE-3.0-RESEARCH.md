# Vaultline 3.0 — Research (Stages A and B)

*Status: research — no 3.0 code exists · written 2026-12-24 against
master `83ab33c` (the v2.0.1 release `2b5c0ea` plus its publication
record)*

The question 3.0 answers is the one in the scope brief: Vaultline
should not merely create backups, it should give **confidence that
backups are valid, recoverable, monitored and operationally
manageable**. restic stays the engine (ADR-002, re-checked in §B.5).
Vaultline owns orchestration, policy, state, verification, recovery
workflows and operational visibility.

This document re-establishes the problem from the 2.0.1 code (Stage A)
and the evidence for each direction (Stage B). It ends by classifying
every capability in the ten scope areas. The designs are in
[VAULTLINE-3.0-DESIGN.md](VAULTLINE-3.0-DESIGN.md), the phases in
[VAULTLINE-3.0-ROADMAP.md](VAULTLINE-3.0-ROADMAP.md), and the direction
decision in [ADR-013](../adr/013-3.0-direction.md) (proposed).

---

## Stage A — the problem, re-established

The 2.x stability audit ([VAULTLINE-2X-STABILITY-AUDIT.md](../VAULTLINE-2X-STABILITY-AUDIT.md))
found the defects. 2.0.1 fixed most of them. Its list is not carried
forward wholesale. Each item below is in exactly one class.

### A.1 Fixed in 2.0.1 — not 3.0 work

The fixes, their regression tests and the CI evidence are in the
[CHANGELOG](../../CHANGELOG.md) and [docs/release/2.0.1.md](../release/2.0.1.md).

| Audit id | Defect | Regression evidence (audit §9) |
|---|---|---|
| B1 = C1 | Repository password printed on a wrong password or lock contention (GHSA-qhhv-hjvj-4pwq) | `no_failure_path_ever_prints_a_password` |
| B2 = H1 | A non-zero `restic restore` reported as success | `a_corrupted_repository_fails_the_restore_and_promotes_nothing` |
| B3 = H2 | Retention counting forgotten snapshots, so kept snapshots were deleted | `an_out_of_band_forget_never_costs_a_kept_snapshot` and two more |
| B4 = H3 | restic exit 3 (partial snapshot) misreported | `exit_3_is_a_partial_backup_never_a_missing_repository` |
| B5 = H4 | A missing SQLite path created an empty database and "succeeded" | `a_missing_or_non_file_sqlite_path_fails_and_creates_nothing` |
| B6 = H5 | Generated timers could not authenticate | `EnvironmentFile=` units, `systemd-analyze verify` in CI |
| B7 = H6 | A files exclude dropped a database dump | `a_files_exclude_never_drops_a_database_dump` |
| B8 = H7 | Restore promotion followed symlinks and kept setuid bits | create-new promotion, unix unit tests |
| M1, M2 | Quartz weekday numbering; timers in local time | behavior change, documented |
| M3 | Stale state-lock reclaim race | guarded reclaim |
| M4 (write path) | `state.json` not fsynced | fsync of file and directory |
| M5, M6, M7 | env-name validation; conninfo sanitizing; inherited `RESTIC_PASSWORD_*` | fixed |
| M11 | `--from-engine` overwrote existing files | `from_engine_never_overwrites_existing_files` |

### A.2 Remaining defects — 2.0.x maintenance, not 3.0 features

These are bugs in today's behavior. They belong on `release/2.0.x`
(2.0.2 or later), each with a regression test, whatever 3.0 does. 3.0
must not "fix" them by redesign alone and leave 2.0.x users exposed.

| Id | Defect | Severity (audit) |
|---|---|---|
| M4 | A binary older than the state file drops fields it does not know when it rewrites the file. | Medium |
| M8 | `wait_healthy` sends `https://` URLs as plain HTTP and has no connect timeout. | Medium |
| M9 | A volume restore on a fresh host fails (the volume does not exist yet); the helper image is hardcoded to `alpine`. | Medium |
| M10 | `path_map` matches raw string prefixes (`/srv/app` also maps `/srv/application`). | Medium |
| — | Percent-encoded userinfo in database URIs is not decoded (a `shortcut:` in `database.rs`). | Low |
| — | `doctor` does not check the variables a generated timer needs. | Low |
| — | No-op prunes append a `PruneRecord` each run (unbounded growth). | Low |
| — | `backup unlock` counts a failed `restic cat lock` as a vanished lock. | Low |
| — | `prune --json` prints `"applied": true` before the apply finishes, and the plain-text "no snapshots recorded" line on stdout when there is nothing to plan. | Low |

Kept by decision (user choice, session 3): the scoped cargo-deny ignore
for chrono RUSTSEC-2026-0543 and the cargo-vet exemptions. Environment
limits, not defects: no WSL2/Podman on the dev host, and the Windows
symlink-privilege test failure that passes on both CI runners.

### A.3 Architectural limitations — what 2.0.x cannot fix in place

Each was read from the 2.0.1 code. Each is the reason a major version
is justified: fixing it changes a file format, a CLI contract or a
default.

| # | Limitation | Where it shows | Why 2.0.x cannot fix it |
|---|---|---|---|
| L-a | **The recovery manifest lives only on the backup host.** restic snapshots carry no tags and no Vaultline metadata. The `BackupSnapshot` record (source manifest, capture paths, dump paths, restore metadata) is only in host-local `state.json`. | `disaster-recovery.md`: with the host lost, a procedure restore needs the state dir "only if you copied it offsite"; otherwise raw `--from-engine`. | Making the repository self-describing changes what a backup writes and makes state a cache. It is a format change. |
| L-b | **History records only successes.** State holds successful snapshots, one overwritten `IntegrityInfo` per snapshot, `last_verify_at`, `last_prune_at` and the prune records. Failed backups, failed verifications and restores leave no record. | `state.rs` `Operations`, `model.rs` `IntegrityInfo`. | Answering "when did this last fail, and why" needs a new store with its own retention. |
| L-c | **One of everything per config.** One application, one storage, one backup schedule, one verification schedule, one retention policy. | `config.rs` `WireApplication`. | Named policies, per-source schedules and multi-destination change the config schema. |
| L-d | **No subprocess timeouts.** `quiesce`, `pg_dump`/`mysqldump`, app checks and restic itself can hang indefinitely. Generated oneshot units have no `TimeoutStartSec`. | `backup.rs`, `database.rs`, `timer.rs`. Only `wait_healthy` and the SSH `ConnectTimeout` are bounded. | Adding a default timeout changes behavior for running deployments. It needs a config surface and a documented default. |
| L-e | **Coarse exit codes.** 0, 1, 2 only. A partial backup (restic exit 3) and a hard failure both exit 1. | `main.rs`, `cli.md`. | Scripts depend on today's codes. A richer contract is a breaking CLI change. |
| L-f | **No config schema version.** ADR-010 changed the format with no migration path. | `config.rs`. | A version field and a migrator are the precondition for every config change above. |
| L-g | **Failure classification parses messages.** restic diagnostics are matched as text (needed for 0.16.4). Progress is invisible until exit. | `engine.rs` `classify` (lines ~363–460). | Using restic's JSON `exit_error` (≥ 0.18) and exit codes 10–12 (≥ 0.17) means raising the minimum restic version. |
| L-h | **Secrets only as environment variables.** The timer path writes them to a plaintext 0600 env file. No systemd credentials, no password command, no rotation workflow. | `timer.rs`, `security.md`. | A new credential source changes precedence rules and the generated units. |
| L-i | **No notification path.** Monitoring is log lines and metric lines. No `OnFailure=`, no health-check ping, no exportable status. | `observability.md`. | Additive. It needs L-b (history) to say anything useful, so it lands with it. |
| L-j | **Limited lifecycle visibility.** No capacity or growth reporting. A snapshot that vanished from the engine (GONE) is detected only during prune. | `prune.rs`. | Additive, but it depends on a reconciliation step (L-a). |

What is **not** a limitation, despite appearances:

- The **restic engine**. ADR-002's revisit conditions (rustic maturing
  as a library; a verification capability restic lacks) are not met.
  See §B.5.
- The **module structure**. It is large (restore.rs 2433 lines,
  config.rs 2317, 13,245 lines in total) but tested and working. 3.0
  does not rewrite it for shape. New capability may split a module when
  it adds to it.
- **L4 comparing against the live tree** (audit M12). It is a
  documented design choice. The fix is a definition, not code: §B.2
  defines what L4 proves.

### A.4 Real major-version opportunities

1. **A self-describing repository** (D-1; fixes L-a, and the drift class
   behind H2 and the GONE detection in L-j). It is the single change
   that most raises "can I recover after losing the host".
2. **Recoverability as a recorded, explained status**, separate from
   "the backup ran" (L-b, L-i): an execution history, a health status
   per application, and precise verification semantics.
3. **A config model that can grow** (L-c, L-f): a schema version,
   named policies, per-source schedules, and a migrator from 2.0.x.
4. **Bounded execution** (L-d): timeouts, cancellation and bounded
   retries everywhere a subprocess runs.
5. **A stable automation contract** (L-e, L-g): exit codes, JSON
   output and machine-readable errors, documented and tested.

---

## Stage B — research and direction

The evidence comes from restic's changelogs and documentation, the
comparable tools, and the backup-practice literature. It was gathered
2026-12-24. Every restic claim is tied to a version, because the
distribution gap (B.4) makes versions matter.

### B.1 What restic gives an orchestrator (by version)

| Capability | Since | Use in 3.0 |
|---|---|---|
| `--retry-lock` | 0.16 | Bounded waits on lock contention instead of failing at once |
| Exit codes 10 (no repository), 11 (lock failed) | 0.17.0 | Classification without parsing messages |
| Exit code 12 (wrong password) | 0.17.1 | Ditto |
| `restore --dry-run`, `--overwrite {always,if-changed,if-newer,never}`, `--delete` | 0.17 | Restore preview and safe-overwrite policies |
| `key add/list/remove/passwd` subcommands | 0.17 | A rotation workflow |
| `backup --stdin-from-command` | 0.17 | Dumps that fail the backup when the dump fails |
| `backup --skip-if-unchanged` | 0.17 | Fewer snapshots for static sources |
| resumable `prune`; clean shutdown on SIGTERM | 0.17 | Safe cancellation. Probed: the lock is removed, but the exit code is 1 on 0.17.1/0.18.1 and 130 on 0.20.0, and a restic blocked on stdin does not exit ([probes](probes/RESTIC-PROBES.md)) |
| `exit_error` JSON on stderr; `check --json` (`num_errors`, `broken_packs`, `suggest_repair_index`, `suggest_prune`) | 0.18 | Structured health results |
| Snapshot filters on `check` | 0.19 | Scoped verification |
| `prune --json`; `restore` rejects out-of-order trees (symlink-escape fix); `--delete` no longer deletes a directory whose tree failed to load; `repair packs` handles missing packs | 0.20 | Safer restore, structured prune |

Behavior that affects correctness:

- `forget --keep-within` is measured from the **latest snapshot**, not
  from now. Group-by defaults to `host,paths`. `forget` refuses to
  remove a whole group without `--unsafe-allow-remove-all`.
- A missing backup source exits 3 (0.19). A partial restore exits 1
  with `ignoring error for <item>` lines (probed on Windows with 0.20.0
  during 2.0.1).
- Unknown exit codes must be treated as failure.
- A lock is stale after 30 minutes, or when its holder on the same host
  is dead.

Unconfirmed, to probe before relying on it: whether SIGTERM yields 130
as SIGINT does, and whether `forget <ids> --json` output changed after
0.17 (today it prints nothing for explicit ids).

### B.2 Verification: what each level proves and does not prove

"Do not claim that a backup is recoverable merely because Restic
returned a successful backup exit code." 2.0.1 already separates
L1–L6. 3.0 makes each level's guarantee explicit, user-visible and
recorded. The definitions below match the 2.0.1 implementation
(`engine.rs` `check`, `restore.rs` ~1807–1952 and the L6 executor).

| Level | What runs | What it proves | What it does **not** prove |
|---|---|---|---|
| L1 | `restic backup` exit 0 or 3 | A snapshot exists and the engine accepted the data. Exit 3 is recorded as `incomplete`. | That the data can be read back; that the repository is consistent; that the captured files were the right ones. |
| L2 | `restic check` (no `--read-data`) | Repository structure and index are consistent: every referenced pack exists. | That pack *contents* are intact. Bit rot or a corrupted pack passes L2. |
| L2+ (new, 3.0) | `restic check --read-data-subset=N%` or a full `--read-data` | The sampled (or all) pack contents hash correctly. | Data outside the sample, for a sampled run. Application-level meaning. |
| L3 | the engine still lists the recorded snapshot | The recorded snapshot was not forgotten or lost. | Anything about content. |
| L4 | restore file sources to scratch, compare hashes with the **live** tree | Files restore, and match the live files that have not changed since. | Files changed since the backup (reported as mismatches, expected); files deleted locally (not comparable); databases. |
| L5 | SQLite: scratch restore + `integrity_check` + row counts. Server engines: `restore --verify` against a scratch instance | The dump restores into a working database of the same engine. | That the application can use it; the schema version the app expects. |
| L6 | full rehearsal into the declared scratch root, app checks | The procedure reconstructs the application and its checks pass. | Production capacity, a different OS or host layout, the real RTO under load. |

No comparable tool has an L5 or L6 equivalent (B.3). Kopia's
`snapshot verify --verify-files-percent` and borgmatic's `spot` check
correspond to L2+ and to a sampled L4. The 3.0 gap is not new levels:
it is that nothing records **which level a snapshot last reached, when,
and whether it later failed**, and nothing turns that into a health
status (L-b).

### B.3 Comparable tools

| Tool | Relevant to 3.0 | Taken / not taken |
|---|---|---|
| resticprofile | Profiles, group runs, schedule generation (systemd, cron, launchd, Windows), hooks, retries | Named policies and groups: taken. Its launchd and Task Scheduler support: deferred (B.6). |
| autorestic | Locations × backends fan-out (multi-destination) | Multi-destination: optional (§C) |
| Backrest | Web UI, daemon, SQLite operation log | An operation log: taken, file-based. A daemon and a web UI: rejected (§C). |
| borgmatic | `spot` check (a sample compared against the live tree); credentials from systemd, files or keepassxc; native database dumps; hooks | Credential sources: taken. Sampled comparison is L4 already. |
| Kopia | Manifests stored in the repository; `--verify-files-percent` | A repository-resident manifest: taken (L-a). |
| Velero | Object storage is the truth; hooks with timeouts | "The repository is the truth" and hook timeouts: taken. |

All of resticprofile, autorestic and Backrest delegate retention to
`restic forget`. Vaultline 2.x computes retention itself
(`vaultline-core::retention`, explainable, ADR-005) and forgets by id.
That is a strength: it is what makes a preview and an explanation
possible. 3.0 keeps it.

### B.4 Practice and platform evidence

- **NIST SP 800-34r1** defines RTO and RPO and requires recovery
  exercises. **NIST CSF 2.0 PR.DS-11** says backups are "created,
  protected, maintained, and tested". **CISA's ransomware guide** says
  to keep offline backups and test restores. The **Google SRE book**:
  "nobody wants backups, people really want restores". These are the
  basis for the recovery drill and RTO observation (Area 3), and for
  health status (Area 2).
- **Append-only repositories.** rest-server `--append-only`. restic's
  documentation advises `--keep-within` on append-only repositories,
  and running forget and prune from a trusted client. S3 Object Lock
  exists, but restic has no native support for it. → document it, and
  let a policy mark a repository append-only so prune refuses to run
  from the backup host.
- **systemd versions.** LoadCredential 247; LoadCredentialEncrypted and
  systemd-creds 250; ImportCredential 254; OnSuccess 249;
  RandomizedDelaySec 229; Persistent 212; the `UTC` calendar suffix
  228; IANA time zones 235. Ubuntu 22.04 ships 249 (no encrypted
  credentials), 24.04 ships 255, Debian 12 ships 252. → LoadCredential
  is safe on every supported distribution. Encrypted credentials need
  a capability check.
- **The restic distribution gap.** Ubuntu 22.04's apt has 0.12.1 and
  24.04's has 0.16.4, which has neither exit codes 10–12 nor any JSON
  errors. CI runs 0.18.1 (ubuntu-26.04 apt) and 0.20.0 (Windows,
  pinned). 0.16.4 is supported today only through message parsing.
  Since 2026-12-24 the 2.0.x CI also runs pinned 0.16.4 and 0.17.1 jobs
  (PR #9). Their first run, against 2.0.1 code (PR #7), found one
  0.16.4 message the classifier missed. PR #9 fixed it.

### B.5 Engine decision re-checked

ADR-002 keeps restic as long as rustic is not mature as a library and
no needed verification capability is missing. Every 3.0 capability in
§C maps onto restic ≥ 0.17 features (B.1) or onto Vaultline's own
logic. Nothing needs an engine change. **Decision: keep restic.**

The version policy follows from B.4. The proposal (ADR-013) is that
**3.0 requires restic ≥ 0.17.1**, detected at startup and in `doctor`.
It names the upgrade path for 24.04 users (the official static binary
or `restic self-update`). The 0.16.4 message-parsing classifier stays
on `release/2.0.x`. The alternative of feature-detecting each capability
keeps two code paths for every classification, in CI only one of which
would be tested. It is rejected.

### B.6 Backward compatibility and migration risks

- **Config.** 2.0.x configs have no version field. 3.0 reads them as
  schema v1 and migrates explicitly (`vaultline config migrate`, a
  dry-run diff by default). It never rewrites a config silently. Every
  2.0.x field must map with the same meaning, or the migrator refuses
  and names the field.
- **State.** `state.json` v1 is read and migrated forward. A 2.0.x
  binary must not run against a 3.0 state directory (M4 shows what
  happens). 3.0 bumps `STATE_VERSION`, and 2.0.2 learns to refuse a
  newer version instead of rewriting it (a 2.0.x fix, A.2 M4).
- **Snapshots.** 2.0.x snapshots have no tags and no in-repository
  manifest. 3.0 must restore them from the host state as 2.0.1 does,
  and `--from-engine` keeps working. A backfill command can write
  manifests for existing snapshots from the state record.
- **Retention.** The same plan must keep the same snapshots. A golden
  test runs the 2.0.1 retention fixtures through 3.0 and requires
  identical keep and forget sets.
- **Scheduling.** Generated systemd units and cron lines from 2.0.1
  keep working. `timer generate` in 3.0 prints the diff. Existing
  units are not rewritten unasked.
- **Exit codes.** Changing them breaks scripts. The new contract
  (DESIGN §D-9) keeps 0 = success and 2 = usage/config error with their
  current meanings, and splits today's 1 into sub-codes ≥ 3. A script
  that tests `!= 0` is unaffected.
- **Credentials.** An env var, the current mechanism, stays the first
  source. A new source is added below it, never silently above it.

Rollback: 3.0 writes a pre-migration copy of the config and state
(`*.v2.bak`). The roadmap's upgrade guide documents rolling back to
2.0.x from those copies. Snapshots written by 3.0 stay readable by
2.0.x restic commands, because tags and the manifest file are ordinary
snapshot content.

---

## The scope classification

Each capability from the ten scope areas, classified. **Core** = a 3.0
release requirement. **Optional** = in 3.0 if it fits, not blocking.
**Deferred** = later than 3.0. **Rejected** = not built, with the
reason. The D-numbers refer to [the design](VAULTLINE-3.0-DESIGN.md).

### 1. Policy and orchestration

| Capability | Class | Reason |
|---|---|---|
| Named backup policies (reusable schedule + retention + verification) | **Core** | L-c; prerequisite for per-source behavior (D-4) |
| Per-source schedules and retention | **Core** | L-c; the most common request a single schedule cannot meet |
| Backup groups (run several applications or sources together) | Optional | Several configs in one timer already work; groups mostly save typing |
| Dependency ordering between sources | Optional | Today's order is the declared order. Explicit `after:` only if a real case needs it. |
| Pre/post hooks | **Core** (bounded) | Today only `quiesce`, pause-first and app checks exist. General hooks need the timeout and redaction rules of D-5, never a shell string built from config. |
| Bounded retries with backoff | **Core** | Transient storage errors fail a whole run today (D-5) |
| Timeouts and cancellation | **Core** | L-d; a hung dump blocks every later run |
| Concurrency limits | Deferred | One run per application is enforced by the state lock. Parallel sources compete for one repository lock. No evidence of need. |
| Partial-failure handling | **Core** | Exit 3 and per-source failures must be reported distinctly (D-9) |

### 2. Verification and repository health

| Capability | Class | Reason |
|---|---|---|
| Integrity checks with sampling (`--read-data-subset`) | **Core** | L2 does not read pack data (B.2) |
| Full verification (`--read-data`) on a schedule | **Core** | Ditto, run less often |
| Verification schedules per policy | **Core** | Exists for one schedule; moves into policies |
| Incomplete-backup detection | Fixed in 2.0.1 (H3) | Carried as recorded history only |
| Verification history | **Core** | L-b (D-2) |
| Repository health status | **Core** | The product's purpose; derived from history (D-7) |
| Separating backup success from verified recoverability | **Core** | Explicit in status and JSON (B.2 table) |

### 3. Recovery

| Capability | Class | Reason |
|---|---|---|
| Guided restore (a plan printed before execution) | **Core** | `--dry-run` exists; it becomes a full preview (D-8) |
| Restore preview via `restic restore --dry-run` | **Core** | Available from 0.17 (B.1) |
| Destination validation | **Core** | Existing protections, made explicit and tested |
| Selective recovery (one source, one path) | **Core** | New: a 2.0.1 restore runs the whole procedure (D-8) |
| Alternate-destination restore | Exists (`--target`, `--path-map`) | Kept; M10 fixed in 2.0.x |
| Conflict detection and safe overwrite policies | **Core** | `--overwrite never/if-newer` (0.17); the default stays today's behavior |
| Post-restore verification | Exists (`--verify`) | Recorded in history in 3.0 |
| Restore reports | **Core** | A history entry + JSON (D-2, D-9) |
| Recovery drills (scheduled L6) | Optional | L6 exists. Scheduling it is a policy entry once policies exist. |
| RTO observations | Optional | Recorded drill duration. A measurement, not a guarantee. |

All existing path-traversal, symlink, permission and overwrite
protections stay. Each gets a named regression test before any
recovery code changes (DESIGN §D-8 DoD).

### 4. Retention and lifecycle

| Capability | Class | Reason |
|---|---|---|
| Named, per-source, per-repository retention | **Core** | With policies (D-4) |
| Retention preview and explanation | Exists | Kept. The plan engine is the 2.x one. |
| One plan for dry-run and execution | Exists (ADR-005) | A hard invariant; a test asserts it (D-4) |
| Safe prune boundaries; append-only repositories refuse prune | **Core** | B.4; protects against a compromised backup host |
| Maintenance scheduling (prune, check) | **Core** | Part of policies |
| Backup/prune/maintenance conflict protection | Exists (state lock + restic lock) | Plus `--retry-lock` waits (D-5) |
| Prune history | Exists | Bounded (the A.2 no-op growth fix) |
| Capacity and growth reporting (`restic stats`) | Optional | Useful; not part of recoverability |

### 5. Monitoring, history and diagnostics

| Capability | Class | Reason |
|---|---|---|
| Unified execution history | **Core** | L-b (D-2) |
| Stable error categories | **Core** | L-g (D-9) |
| Failure explanations | Exists, extended | 2.0.1 explains lock and password failures; extended to every category |
| Audit events | Optional | Covered by history entries; a separate audit log only if needed |
| Machine-readable output | **Core** | D-9 |
| `status` with health | **Core** | D-7 |
| `doctor` covering config, dependencies, repository access, scheduling and credentials | **Core** | Exists in part; timer env (A.2) and restic version (B.5) are missing |
| Notifications (`OnFailure=`, health-check URL) | Optional | L-i; built on history |

### 6. Scheduling reliability

| Capability | Class | Reason |
|---|---|---|
| systemd timers and cron | Exists | Kept |
| Missed-run detection | **Core** | From history: an expected run that never happened (D-7) |
| Locking | Exists (ADR-007) | Kept |
| Recovery after interruption | Exists for prune (ADR-012) | Extended: an interrupted run leaves a history entry marked `interrupted` |
| Persistent execution state | **Core** | = history (D-2) |
| A daemon or always-running service | **Rejected** | systemd timers with `Persistent=true` and cron already provide triggering. Missed-run detection works from history at the next run or `status`. No capability here needs a resident process. |
| launchd and Windows Task Scheduler generation | Deferred | Windows and macOS are restore and test platforms in 2.x; no user evidence for scheduled backups there |

### 7. Configuration, secrets and security

| Capability | Class | Reason |
|---|---|---|
| Versioned config schema | **Core** | L-f (D-3) |
| Validation and migration | **Core** | D-3 |
| Config separate from secrets | Exists | Kept: config holds env-var names, never values |
| Credential sources: systemd `LoadCredential`, file, command | **Core** | L-h (D-6) |
| Documented credential precedence | **Core** | D-6 |
| Rotation workflow (`restic key add`/`remove`) | Optional | 0.17 has the primitives; a guided command is convenience |
| Redaction | Exists (2.0.1) | Extended to history and JSON, with tests |
| Least-privilege guidance | **Core** (docs) | Per backend and for the timer user |
| Security tests | **Core** | Every new output surface gets a secret-leak test |
| Secrets in history or state | **Rejected** | A hard rule |

### 8. Cross-platform and storage

| Capability | Class | Reason |
|---|---|---|
| Consistent Linux, Windows and macOS behavior | Exists (CI: Linux, Windows) | macOS stays untested in CI; documented |
| Filesystem differences and capability detection | **Core** (narrow) | The restic version and systemd version checks (B.4, B.5) |
| Backend consistency | Exists | Kept |
| New backends (GCS, Azure) | Deferred | ADR-009 classifies them as optional evolution. Not added to grow the feature count. |

### 9. Reporting and automation

| Capability | Class | Reason |
|---|---|---|
| Stable JSON for every command | **Core** | D-9 |
| Exit-code contract | **Core** | L-e (D-9) |
| Reports (backup, verify, restore, drill) | **Core** | History entries rendered as text or JSON |
| Documented CLI compatibility policy | **Core** | D-9 |
| Web dashboard | **Rejected** | Needs a server and authentication for what `status --json` plus existing monitoring can show |
| REST API | **Rejected** | The same; the JSON CLI is the integration surface |

### 10. Migration and compatibility

| Capability | Class | Reason |
|---|---|---|
| Versioned config migrations | **Core** | D-3 |
| Compatibility policy | **Core** | D-9 + the roadmap |
| Migration diagnostics (`config migrate --check`) | **Core** | D-3 |
| Old scheduling configs | **Core** | Existing units keep working; regenerated on request |
| State migration | **Core** | D-2 |
| Rollback guidance | **Core** | B.6 |
| Upgrade documentation | **Core** | The roadmap's Phase 5 |

### Non-goals (confirmed)

Replacing restic (B.5); SaaS; Kubernetes operators; a dashboard built
for appeal; a distributed control plane; microservices; an AI
assistant; every storage provider; rewriting stable components. None
of the ten areas needs any of them.

### Open questions (answered 2026-12-24)

1. **The restic floor.** *Answer: keep 0.17.1, provisionally.* The
   floor is revisited after the compatibility CI and the probes. Not
   raised to 0.18 for convenience.
   - The evidence so far: on 2.0.1 code, 0.17.1 and 0.18.1 each pass
     the full Linux gate (296/296, run 51648082453). 0.16.4 failed 1 of
     296, a missing-repository diagnosis.
   - With that fixed on `release/2.0.x` (PR #9, merged `db03083`),
     0.16.4, 0.17.1 and 0.18.1 each pass 315/315, and Windows with
     0.20.0 passes 296 with 15 ignored (run 51650857628).
   - Of the probed behaviors, `restore --dry-run` and lock cleanup on
     SIGTERM need ≥ 0.17. None needs 0.18: its `exit_error` JSON adds
     detail but changes no decision.
2. **Multi-destination.** *Answer: stays optional.* The conditions for
   promoting it to core are in DESIGN §D-4.
3. **History storage.** *Answer: JSON Lines accepted.* The seven points
   to specify before implementation are in DESIGN §D-2.
4. **Probes before implementation.** *Done.* The results are in
   [probes/RESTIC-PROBES.md](probes/RESTIC-PROBES.md), with fixtures
   for 0.16.4, 0.17.1, 0.18.1 and 0.20.0. D-5, D-8 and D-9 are updated
   from them.
