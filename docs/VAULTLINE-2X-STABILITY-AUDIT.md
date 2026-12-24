# Vaultline 2.x — Stability and Release-Readiness Audit

- **Date:** 2026-12-24
- **Audited code:** `master` at `5c87c85`, the merge of PR #2. Its tree is
  identical to `bb5c375`.
- **Latest release:** `v2.0.0`. Tags: `v0.8.0`, `v0.9.0`, `v1.0.0`, `v2.0.0`.
- **Decision: FAIL.** Vaultline 3.0 architecture work (Stage B) must not
  start until the blocking defects in §5 are fixed. Section 7 says why.

Evidence labels used throughout:

- **PROBED** — reproduced at runtime during this audit, with the commands
  and output summarized here.
- **CODE** — confirmed by reading the code (file:line given), not run.
- **REVIEW** — reported by an independent code review and plausible, but
  not re-verified for this report.
- **SUSPECTED** — needs a runtime probe before it is acted on.

---

## 1. Repository state (verified, not taken from earlier reports)

| Item | Finding |
|---|---|
| Working tree | Clean. Only `target/` and `fuzz/target/` are untracked, and both are ignored. No stash. |
| Local branch | `ftp-sftp-storage` at `bb5c375`, level with `origin/ftp-sftp-storage`. |
| `origin/master` | `5c87c85`, "Merge pull request #2". `git diff bb5c375 origin/master` is empty, so everything from PR #2 is on master. |
| Local `master` | Behind `origin/master`. Left as is: no checkout or reset was done. |
| PR #1 | Merged as `887b369`. |
| PR #2 | Merged as `5c87c85` on 2026-12-24. |
| Version metadata | `Cargo.toml` says `2.0.0`, the CLI reports `vaultline 2.0.0` and state schema v1. CHANGELOG has an `Unreleased` section above `2.0.0 — 2026-09-14`. These agree. |
| Unfinished work | None found in the tree. |

### Documentation drift

These were found here and none of them is fixed yet.

- **The README documents features that are not released.** It describes the
  `ftp` template, FTP/FTPS storage and `backup unlock`, but its install
  commands pin `v2.0.0`, which has none of them. A reader following the
  README gets a binary without the features described. It also gets the
  password disclosure in §5 B1.
- **The Logseq graph is stale.** `s:\Logseq\pages\Vaultline.md` was last
  updated 2026-09-14. It still says "FTP excluded with evidence" and does
  not mention PR #1 or PR #2 (FTP/FTPS, unlock, pending reclamation). The
  BloopLab source-of-truth §6.10 / §8 has the same drift (226 tests, FTP
  excluded).
- **The fuzz job is not running.** `docs/testing.md` describes a weekly
  fuzz smoke, but GitHub disabled `fuzz.yml` (`disabled_inactivity`). Its
  last run was 2026-11-18.

## 2. Validation evidence

### Local (Windows 11)

The tools were downloaded for this audit and checksum-verified: restic
0.20.0 and rclone 1.76.1 (SHA-256), sqlite3 3.55.0 (SHA3-256). The build
used a fresh `CARGO_TARGET_DIR`, which counts as a clean build; the
existing `target/` was not deleted.

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | pass |
| `cargo clippy --workspace --all-targets -- -D warnings` | pass |
| `cargo test --workspace` (with restic, rclone, sqlite3) | 260 "passed", 0 failed, 12 ignored |
| Same, with `VAULTLINE_TEST_REQUIRE=1` | 259 passed, **1 failed = a skip** (`malicious_symlink_does_not_escape`: this host lacks the symlink privilege, os error 1314) |
| `cargo deny check` | advisories, bans, licenses, sources ok |
| `cargo vet check --store-path supply-chain` | Vetting Succeeded (90 fully audited, 213 exempted). Warns about unnecessary exemptions. |
| `scripts/check-workflows.py` | "3 workflow file(s) OK" (needs PyYAML) |

So locally **259 tests executed and passed, 1 skipped, and 12 Docker tests
did not run** (no Docker on this host). The skip counts as "passed" in the
default run; only REQUIRE mode exposes it.

Not runnable locally, and why:

- **Docker suites (12):** no Docker. They include the PostgreSQL, MySQL and
  MariaDB round trips, sidecar, pause-first and named-volume capture, and
  SFTP over a container.
- **vsftpd FTPS, explicit and implicit:** `#[cfg(unix)]` plus a vsftpd
  fixture.
- **Linux-only paths:** for example the `/proc` start-time lock check.

The CI evidence for all of these is below.

### Hosted CI on the audited commit

Run **51612223869**, push to `master` at `5c87c85`, completed **success**.
Counts come from the job logs, not the summary.

| Job | Executed | Failed | Ignored | Notes |
|---|---|---|---|---|
| build & test (ubuntu) | **273 passed** | 0 | **0** | `--include-ignored` with `VAULTLINE_TEST_REQUIRE=1`, so none of the 273 is a skip: a skip panics. All 12 Docker tests and the vsftpd FTPS test ran. restic is apt `0.18.1-3ubuntu1`. |
| build & test (windows) | 260 "passed" | 0 | 12 | **About 68 of the 260 are silent skips.** The runner installs no restic, sqlite3 or rclone. Reproduced locally in REQUIRE mode with those tools removed from PATH: 192 executed, 68 would skip. The exact tool set on the hosted image may differ slightly. |
| supply chain & workflow validation | — | — | — | vet: "Vetting Succeeded (90 fully audited, 213 exempted)"; deny: all ok; "3 workflow file(s) OK" |

### The CI gating itself (audited)

- `support::skip()` panics when `VAULTLINE_TEST_REQUIRE` is set. All 84
  early `return`s in the integration suites go through `skip()`, directly or
  via `gate()`/`sftp_gate()`, so none bypasses REQUIRE.
- The ubuntu job sets REQUIRE and `--include-ignored`, so a missing tool or
  a missing Docker daemon **fails** it. Its `chmod … || true` cannot hide a
  skip either: the named-volume proof's own gate would panic under REQUIRE.
- Windows runs without REQUIRE. Its Docker tests are reported as
  **ignored**, never as passed. Its tool-gated suites, however, report
  skips as passes. That is the thin coverage in §4.
- `#[cfg(unix)]` / `#[cfg(windows)]` tests are compiled and run on their
  own platform. Linux's are covered by the ubuntu job.
- Actions are pinned by tag (`@v7`, `@stable`, `@v2`), not by commit SHA.
  That is a supply-chain hardening gap (low), not a correctness problem.

## 3. Product behaviour audit — confirmed defects

Severity: **Critical** = security or data loss in normal use; **High** =
silent data loss or false success in the backup/restore promise; **Medium**
= wrong behaviour under realistic but less common conditions; **Low** =
cosmetic or edge-case.

### Critical

**C1. The released v2.0.0 prints the repository password.** PROBED.
- **Where:** in `v2.0.0`, `engine.rs` `into_error(password, …)` interpolates
  the password *value* into the WrongPassword message. The classifier maps
  exit `11 | 12` to WrongPassword, and restic ≥ 0.17 exits 11 for
  **lock contention**.
- **Probe:** the published `vaultline-2.0.0-x86_64-pc-windows-msvc.exe`
  (SHA-256 verified against the release's `SHA256SUMS`) with restic 0.20.0
  ran `backup prune --apply` while a restic lock was held. It printed
  `error: the repository password was rejected — check the
  <the actual repository password> environment variable` on stderr and
  again in the JSON log line, exit 2.
- **Consequence:** any lock contention or wrong password writes the *correct*
  repository password into the terminal, journald (under systemd timers) and
  any log shipper.
- **Status:** fixed on master by `bb5c375` (CHANGELOG Unreleased, tested),
  but **unreleased**. Every v2.0.0 user is still affected.
- **Earlier releases:** the same interpolation and the same seven
  `into_error(password…)` / `ensure_success(…, password)` call sites are in
  `v0.8.0`, `v0.9.0` and `v1.0.0` (CODE). Every published release is
  affected. Only v2.0.0 was probed.

### High

**H1. A failed `restic restore` is reported as a successful restore.**
PROBED.
- **Where:** `restore.rs:706-718` (`restore`) logs a non-zero `restic
  restore` exit as a WARN and promotes anyway. `restore.rs:600-616`
  (`--from-engine`) prints "raw recovery complete". The rehearsal at
  `restore.rs:1229-1237` (L6 verify) ignores the exit status.
- **Probe:** back up `a.txt` and a 300 KB `big.bin`, corrupt the data packs,
  then `vaultline restore latest`. restic reported `Fatal: There were 3
  errors`, yet Vaultline printed `restore complete: … (1 files …)` and
  **exited 0**. `big.bin` was missing from the target.
- **Complication:** on Windows, restic 0.20 exits non-zero even on a healthy
  restore. The control run gave `Fatal: There were 1 errors` for "failed to
  restore timestamp" on the staging root. That is the "Windows timestamp
  quirk" the code cites. The fix has to tell that benign error apart from
  data errors; ignoring all errors is not an option.

**H2. Retention counts snapshots that are already gone, and forgets
snapshots the policy should keep.** PROBED.
- **Where:** `prune.rs:52-64` and `ops.rs:386` pass *every* recorded snapshot
  to `retention::plan`, including those already forgotten (`is_pruned`) and
  those the engine no longer holds. KEEP decisions are never checked
  against the engine.
- **Probe (master build):** `keep_last: 2`, three backups, then the newest
  removed with `restic forget` outside Vaultline. Dry-run printed `KEEP` for
  the vanished snapshot. `--apply` printed "1 snapshot(s) forgotten, 2
  kept", and **one snapshot remained** in the engine instead of two.
- **Also reachable** by changing the policy. For example, moving from
  `keep_daily` to a larger `keep_last` lets already-forgotten intra-day
  snapshots take the "most recent" slots.
- **Known symptom:** the debt item "stale prune-plan entries" (FORGET
  re-listed) is one visible sign of this defect, not a cosmetic issue.

**H3. A backup that restic completed partially is reported as "repository
does not exist", and its snapshot is left untracked.** PROBED.
- **Where:** `engine.rs:358-360` maps `3 => RepoMissing`. For `restic backup`,
  exit 3 means "snapshot created, but some source data could not be read".
- **Probe:** a source file was held open with an exclusive share lock during
  `backup run`. restic created snapshot `fbf194eb`. Vaultline printed
  `error: repository does not exist`, exited 1, and recorded nothing in the
  state file.
- **Consequences:**
  - Prune never sees that snapshot.
  - `schedule run` treats the backup as still due on every invocation, so
    each run adds another untracked snapshot (REVIEW: `schedule.rs:113-119,
    174-177`).
  - The test `old_restic_exit_codes_are_classified_by_message` pins the
    wrong mapping.

**H4. A missing SQLite file is backed up as an empty database, and an empty
file is created at the live path.** PROBED.
- **Where:** `capture_sqlite` (`database.rs:489-515`) never checks that the
  path exists, and the `sqlite3` CLI creates databases on open.
- **Probe:** `path:` pointed at a file that does not exist. `validate` said
  OK, and `backup run` said `backup complete … verification L2`, exit 0. The
  snapshot holds an empty `appdb.db`, and a 0-byte file now sits at the
  configured live path.

**H5. Scheduled backups installed by `timer install` cannot read their
credentials.** CODE.
- **Where:** `timer.rs:130` writes a `[Service]` with only `ExecStart=`: no
  `Environment=` or `EnvironmentFile=`.
- **The documented path:** `docs/vps.md` §4 and §7 has users `export
  RESTIC_PASSWORD_MY_APP=…` in a shell and then `sudo vaultline timer
  install`. systemd services do not inherit a login shell's environment, so
  `resolve_password` (`backup.rs:180-189`) fails every timer run with
  "environment variable … is not set" (exit 2).
- **Gaps:** no document says how to supply the variables to the units.
- **Not probed:** this audit had no systemd host. CI covers unit generation,
  not a timer-driven run.

**H6. File-source excludes also exclude database dumps.** CODE.
- **Where:** `backup.rs:791` merges every files source's `excludes` into one
  list, and `engine.rs:183` applies it to the whole `restic backup`,
  including the staged dumps.
- **Scenario:** a user excludes `*.db` to skip the live SQLite file. The
  `<name>.db` dump is then excluded too, but its database metadata is still
  recorded and the backup succeeds. Nobody finds out until a restore
  needs it.

**H7. Restore promotion does not fully meet the "never overwrites" or
"setuid" claims in `docs/security.md`.** CODE.
- **Dangling symlinks:** promotion runs `to.exists()` and then
  `std::fs::copy` (`restore.rs:292-301`, `1534-1552`). `exists()` is false
  for a dangling symlink, and `fs::copy` writes through it, so bytes can land
  outside the target. The check-then-copy is also a TOCTOU gap.
- **setuid/setgid:** `fs::copy` copies permission bits, including setuid and
  setgid. A root restore of a snapshot holding a user's mode-4755 file
  produces a root-owned setuid binary.
- **Doc impact:** `docs/security.md` lists both threats and marks the
  defense "enforced". The probe needs a Linux host or symlink privilege,
  neither of which this audit had.

### Medium

| # | Defect | Evidence |
|---|---|---|
| M1 | Cron day-of-week is Quartz-numbered (1 = Sunday, `cron.rs:309-317`). `0 2 * * 1-5` runs Sunday–Thursday, not weekdays. ADR-005 records it, but `docs/config.md` just says "5-field cron". | CODE |
| M2 | `schedule run` judges due-ness in UTC (`schedule.rs:104`), while the generated `OnCalendar=` has no timezone, so systemd uses host local time. The two execution paths disagree, which contradicts ADR-005's "one semantics". | CODE + REVIEW |
| M3 | Stale state-lock reclaim race (`state.rs:220-245`). Two processes that both read the same dead holder can each `remove_file` and recreate the lock, and both proceed. Persistent timers firing together at boot are a realistic trigger. | CODE |
| M4 | State durability. `save` is write-then-rename with no fsync (`state.rs:150-162`), so a power loss can leave a 0-byte `state.json` that every command then refuses. Unknown fields are dropped, so a downgraded binary that saves erases newer data, for example a pending `reclaimed: false`. | CODE (write path), REVIEW (unknown fields) |
| M5 | `password_env` (and the S3/FTP `*_env` fields) are only checked for non-emptiness (`config.rs:542-547`). A literal secret written there by mistake is echoed in "environment variable `<secret>` … is not set". | CODE |
| M6 | Database connection-string sanitizing misses query-string `password=`, `sslpassword` and passwords containing `/`, so fragments can reach `pg_dump` argv and error text (`database.rs:164-255`). | REVIEW |
| M7 | Children inherit the whole environment. A stray `RESTIC_PASSWORD_FILE` or `RESTIC_PASSWORD_COMMAND` takes precedence over `RESTIC_PASSWORD` in restic, and `RCLONE_FTP_SOCKS_PROXY` / `RCLONE_CA_CERT` are not pinned. | REVIEW / SUSPECTED |
| M8 | Health checks can't do HTTPS: `https://` URLs are sent as plain HTTP to port 80, and connect has no timeout (`restore.rs:367-390`). | REVIEW |
| M9 | Volume restore onto a fresh host errors before copying, because `resolve_volume_path` needs the volume to exist. The restore container is hardcoded to `alpine` and ignores the declared image. | REVIEW |
| M10 | `--path-map` matches raw string prefixes: `/srv/app=…` also rewrites `/srv/application`. | REVIEW |
| M11 | `restore --from-engine` passes no `--overwrite never`, and restic ≥ 0.17 defaults to overwriting existing files at `--target`. | SUSPECTED |
| M12 | `backup verify` L4 compares the restored files against today's live tree, so any changed or excluded file fails L4. That is a documented design choice, but it makes L4 unusable for active applications. Important input for 3.0 Recovery Verification. | CODE (by design) |

### Low

- The fixed `state.json.tmp` name makes concurrent saves clobber each other.
  The lock normally prevents concurrent saves; see M3.
- `prune --json --apply` prints text after the JSON on stdout, and
  `"applied": true` is emitted before anything is applied.
- Every no-op `prune --apply` appends a `PruneRecord`, so the state file
  grows without bound.
- `unlock` counts any `cat lock` failure as a vanished lock, so it can
  report "not locked". Still safe: restic's prune takes its own exclusive
  lock.
- Unit names collide (app `x-verify` vs `x`'s verify unit). `ExecStart` paths
  are unquoted. Template env-var names keep dashes (`RESTIC_PASSWORD_THORN-WA`
  cannot be exported).
- `integrity_check` passes on `contains("ok")`. Dumps are buffered whole in
  memory. `mysqldump` output is not validated the way `PGDMP` is.
- S3 accepts a plain `http://` endpoint without a warning. FTP plaintext
  requires opt-in and warns.
- A declared `known_hosts` does not override the global known-hosts file or
  `KnownHostsCommand`.
- A git remote can carry an inline token, and it is passed without `--`.
- Signal handling: SIGTERM or Ctrl-C leaves pause-first containers paused
  and plaintext dumps on disk. There is no handler.

### Verified correct

Each of these was read in the code; probes are noted where run.

- The repository password reaches restic only through `RESTIC_PASSWORD`.
  On master the error path never sees it, and tests assert this.
- FTP: the password is obscured over rclone's stdin and passed as
  `RCLONE_FTP_PASS`. `RCLONE_CONFIG=""`, `no_check_certificate=false` is
  pinned, plaintext needs `tls: none`, and it warns on every run.
- SFTP with `known_hosts` adds `StrictHostKeyChecking=yes` and
  `BatchMode=yes`. Hosts starting with `-` and quote characters in paths
  are rejected.
- No shell anywhere: argv only.
- `restic forget` only receives explicit, engine-checked ids, never policy
  flags.
- `unlock` uses restic's own `unlock`, never `--remove-all` or file deletion.
- Prune dry-run changes nothing except creating and removing the state lock.
- The pending-reclamation flag cannot become `true` without a successful
  prune.
- ISO-week year boundaries, same-timestamp ties, and other apps/hosts in a
  shared repository are handled.
- Unknown configuration keys are rejected (`deny_unknown_fields`).

## 4. Known technical debt — classification

| Item | Kind | Affects | Must fix before 3.0? | Can stay documented debt? |
|---|---|---|---|---|
| Interrupted-backup cleanup | Limitation. restic leaves unreferenced packs, which the next real prune reclaims; nothing referenced is at risk. | Storage cost | No | Yes. But **H3** sits next to it and is a real defect that must be fixed. |
| Stale prune-plan entries | **Real defect**: a symptom of **H2** | Correctness, data retention | **Yes** | No |
| Thin Windows integration coverage | Test-confidence gap: about 68 of 260 Windows CI "passes" are skips | Reliability confidence on Windows | Yes, cheaply: install restic, sqlite3 and rclone on the Windows runner | No |
| Unnecessary cargo-vet exemptions | Maintenance | Supply-chain hygiene | No | Yes (`cargo vet prune` is a separate, user-approved change) |
| chrono `RUSTSEC-2026-0543` (unmaintained) | Ignored on purpose, with a recorded revisit trigger (`deny.toml:25-27`) | Maintenance, not a vulnerability | No | Yes, until a vulnerability is filed or the cron/chrono migration lands |
| Cross-machine lock recovery | Inherent restic limitation: a lock is stale after 30 minutes without refresh | Reliability for multi-host repositories | No | Yes. Documented in `docs/cli.md` / `limitations.md`. |
| Interrupted prune recovery | Implemented (ADR-012). A prune killed mid-repack relies on restic's documented guarantee and is untested here. | Reliability | No | Yes |
| **New:** fuzz workflow disabled | Operations | Regression detection | Re-enable (one click or `gh workflow enable`, owner's decision) | — |
| **New:** README, Logseq and SOT drift | Documentation | Users get unreleased docs | Yes, with the security release | — |

## 5. Blocking issues and recommended fixes

All of these are small, local fixes in existing modules: no new dependency
and no redesign.

| # | Fix | Test that proves it |
|---|---|---|
| **B1 = C1** | Release the master fix as a **2.0.1 security release** and publish an advisory naming the affected versions (every release from 0.8.0 to 2.0.0). Needs owner approval. | Already present on master (`wrong_password_error_points_at_the_password_env_setting`, lock-contention tests). Add a release-smoke assertion that the password is absent. |
| **B2 = H1** | Make a non-zero `restic restore` a failure. Tolerate only lines that are exactly restic's "failed to restore timestamp" / metadata errors, and fail on everything else, including any `Fatal:` that counts data errors beyond them. Apply the same rule to the rehearsal and `--from-engine`. | A corrupted-pack restore must exit non-zero with a partial-restore message, on Windows and Linux. |
| **B3 = H2** | Plan retention only over snapshots that are not `is_pruned`. On `--apply`, also drop those the engine no longer holds, before planning. | The out-of-band-forget probe as an integration test (two real snapshots must remain), plus a policy-change test. |
| **B4 = H3** | Classify exit 3 from `backup` as a *partial backup*. Parse the summary, record the snapshot flagged `partial` with the unreadable paths (additive state field), and fail or warn per an explicit rule (proposed: exit non-zero but record). | The locked-file probe as a test, on Windows with a share lock and on Linux with chmod 000. |
| **B5 = H4** | `capture_sqlite` must refuse a path that does not exist, and open read-only (`file:…?mode=ro`) so it never creates the file. | A missing path must fail the backup and leave no file. |
| **B6 = H5** | Generate an `EnvironmentFile=` line (for example `/etc/vaultline/<app>.env`, root-only 0600, documented) or document a drop-in. Make `doctor` report missing variables for units. | Unit-generation test, plus a doc walkthrough check. |
| **B7 = H6** | Apply files-source excludes only to the files paths, or reject an exclude that matches a staged dump name. | `*.db` exclude plus an SQLite source: the dump must be in the snapshot. |
| **B8 = H7** | Promote with `OpenOptions::create_new(true)` (no follow, no TOCTOU) and mask `0o7000` from copied modes. Correct `docs/security.md` to match. | Dangling-symlink and setuid tests on the ubuntu job. |

Should fix alongside, but not blocking: M1 (document Quartz numbering in
`config.md`, or migrate), M2 (give `OnCalendar` an explicit `UTC`), M3
(rename-based reclaim), M4 (fsync file and directory), M5 (validate
env-var-name syntax), and Windows CI tools.

## 6. Release-readiness assessment

| Dimension | Assessment |
|---|---|
| Correctness | **Fails.** Retention can delete snapshots it should keep (H2). Restore and backup misreport outcomes (H1, H3, H4). |
| Reliability | **Weak.** The documented scheduled-backup path does not work (H5). Partial backups loop under `schedule run` (H3). |
| Security | **Released version fails.** v2.0.0 prints the repository password (C1). Master fixes that but keeps promotion gaps (H7). |
| Test confidence | **Good on Linux:** 273 executed, REQUIRE-gated, Docker included. **Weak on Windows:** about 26% skips. The defects above went uncaught because no test exercised the failure paths. The suites test happy paths and refusals well, and engine-error outcomes poorly. |
| Documentation | Thorough, but overclaims in places (`security.md` "enforced", "never overwrites"), the README is ahead of the release, and Logseq/SOT are stale. |
| Reproducibility | Good: clean build, pinned tools, checksummed release assets, `Cargo.lock` committed. |
| Upgrade compatibility | Good: state v1 is additive and v1 TOML is refused by name. Downgrade erases unknown fields (M4). |
| Maintenance quality | Good: fmt and clippy clean, deny/vet green, ADRs current. The fuzz job is disabled. |

## 7. Decision

**FAIL.** The current release (v2.0.0) has a probe-confirmed critical
security defect (C1). Its fix is unreleased. Current master also has
probe-confirmed high-severity defects in Vaultline's core promise:
- a restore that silently loses files and reports success (H1);
- retention that deletes snapshots the policy keeps (H2);
- partial and empty backups reported wrongly (H3, H4);
- a documented scheduling path that cannot authenticate (H5).

Vaultline 3.0's planned workstreams sit directly on these behaviours.
Recovery Verification needs honest restore outcomes, Policy Simulation
needs correct retention input, and multi-destination execution and
Operational History need truthful per-operation results. Designing 3.0 now
would mean designing around known broken behaviour, which this task
forbids.

**Stage B (3.0 research and architecture) was not started.** No
`VAULTLINE-3.0-*` documents or 3.0 ADRs were written.

To turn this into a PASS:
1. B2–B8 are fixed on a branch, each with its regression test, and CI is
   green. That means ubuntu REQUIRE with 0 skips, plus the Windows runner
   given restic, sqlite3 and rclone so its integration suites execute.
2. B1 ships as a security release, which the owner must approve.
3. This audit is re-run against the result.

## 8. What this audit did not check

- No Linux or systemd host was available, so H5 and H7 are code-confirmed,
  not probed.
- No Docker was available locally; the CI evidence covers the 12 Docker
  suites.
- Not exercised: cross-host unlock, a prune killed mid-repack, real S3 or
  FTP providers (only test fixtures), and very large repositories.
- REVIEW items (M6–M10 and some Low items) come from independent code review
  and were not re-verified one by one.
- Behaviour of other restic versions beyond 0.18.1 (CI) and 0.20.0 (local).
  C1 was probed only on v2.0.0; for the earlier releases it is code-confirmed.

## 9. Re-audit after stabilization (2026-12-24, branch `stabilize-2.0.1` @ `193bfc5`)

Each blocker has been re-checked against the branch. Every fix has a
regression test, and the test was seen failing (or the behaviour
reproduced) before the fix.

| # | Status | Evidence |
|---|---|---|
| B1 = C1 | **Fixed in code; release pending owner approval** | `no_failure_path_ever_prints_a_password`: wrong password, locked and corrupted repository; json and pretty logs; stdout, stderr and the state dir. Mutation-checked. Advisory in `docs/security-advisory-2.0.1.md`. |
| B2 = H1 | Fixed | `a_corrupted_repository_fails_the_restore_and_promotes_nothing`, `restore_outcome_tolerates_only_metadata_errors`. Applies to restore, rehearsal, L4, L5 and `--from-engine`. |
| B3 = H2 | Fixed | `an_out_of_band_forget_never_costs_a_kept_snapshot`, `already_forgotten_snapshots_never_reenter_the_plan`, `unrecorded_engine_snapshots_are_never_forgotten`. |
| B4 = H3 | Fixed | `an_unreadable_source_file_is_an_incomplete_backup_not_a_missing_repository` (ubuntu CI; Windows locally, unelevated), `exit_3_is_a_partial_backup_never_a_missing_repository`. |
| B5 = H4 | Fixed | `a_missing_or_non_file_sqlite_path_fails_and_creates_nothing`. A pre-check, not `mode=ro`: read-only opening would break WAL databases. |
| B6 = H5 | Fixed; the `doctor` part was not done | `EnvironmentFile=-/etc/vaultline/<app>.env`; unit tests; `systemd-analyze verify` on ubuntu CI; walkthrough in `docs/vps.md` §7. |
| B7 = H6 | Fixed | `a_files_exclude_never_drops_a_database_dump`, `excludes_are_scoped_to_their_own_source_paths`. |
| B8 = H7 | Fixed | Create-new promotion, setuid/setgid/sticky masked, symlinked roots refused; unix unit tests on ubuntu; `from_engine_never_overwrites_existing_files`. |

Fixed from "should fix alongside":
- M1: standard weekday numbering — a documented behaviour change.
- M2: explicit `UTC` in timers.
- M3: guarded reclaim.
- M4, write path: fsync of the file and directory, and a per-process temp file.
- M5: env-name validation.
- M6: conninfo parsing.
- M7: env scrubbing.
- M11: `--from-engine` no longer overwrites.
- The `prune --json` stdout mixing, for the notes after the plan; the empty-state message still goes to stdout (see Low).
- Windows CI tools: 279 tests executed under REQUIRE, up from about 192.

### Remaining debt (classified; none blocks 2.0.1)

| Item | Class | Why it can wait |
|---|---|---|
| M4 (unknown state fields are dropped by an older binary that saves) | Compatibility debt | Matters only on downgrade; 2.0.1 adds fields additively. |
| M8 (`https://` health checks sent as plain HTTP; no connect timeout) | Feature gap | It fails loudly rather than silently; documented. |
| M9 (volume restore needs the volume to exist; the restore image is hardcoded) | Feature gap | It errors before copying, so no data is at risk. |
| M10 (path-map matches raw string prefixes) | Correctness debt, low | Only with overlapping prefixes; the target stays non-overwriting. |
| M12 (L4 compares against the live tree) | By design | Input for 3.0 verification. |
| Percent-encoded URI userinfo passed undecoded (`shortcut:` in `database.rs`) | Pre-existing | Fails authentication; never leaks. |
| `doctor` check for timer environment variables | Nice-to-have | Covered by the hint from `timer generate`/`install` and by the docs. |
| Low items: unbounded no-op `PruneRecord`s; `unlock` counting a failed `cat lock` as vanished; `"applied": true` printed before apply; `prune --json` prints the plain-text "no snapshots recorded" line on stdout when there is nothing to plan | Low | Cosmetic or slow-growth. |
| chrono RUSTSEC-2026-0543 (scoped `cargo deny` ignore) | Supply chain, accepted | Kept as decided; no replacement strategy is justified yet. |
| cargo-vet exemptions instead of audits | Supply chain, accepted | Kept as decided; no certifications fabricated. |
| Container runtime on the workstation (WSL2 not installed) | Environment | Docker tests run on ubuntu CI; installing WSL2 needs admin rights and a reboot. |

### Verdict

**PASS for the release candidate.** Every blocker is fixed and tested,
both CI platforms are green with skips enforced as failures, and the
docs match the behaviour. Release, tag and publication of B1 still
require the maintainer's approval (`docs/release/2.0.1.md`). This
verdict covers 2.x stability only. It does not start Stage B or 3.0
work.
