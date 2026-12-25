# Vaultline 3.0 — Implementation log and handoff

This is the durable record of 3.0 work: what is done, the evidence for
it, what is open, and what the next person needs to know. Newest
entries first. Each entry names commits and CI run ids. Never record a
result that was not observed.

## Current state

- **Phase:** 3.0 complete. **v3.0.1 released 2026-12-25** (`06f7f12`, tag `v3.0.1`; record in `docs/release/3.0.1.md`), after v3.0.0 (`73553d3`). 3.0.x is in maintenance on `master`.
- **Branches:** 3.0 work happens on `master`, through PRs. The 2.0.x line is `release/2.0.x` (latest `v2.0.3`).
- **Open risks:**
  - Git, database and sidecar sources re-read every file on each run
    (temporary staging paths; `docs/limitations.md`). A candidate for
    3.0.x.
  - No local Docker on the development machine. Image builds and
    container tests run in CI only.

## Log

### 2026-12-25 — 3.0.1: restores keep owners and directory modes

A production migration from 2.0.0 to 3.0.0 found the defect: its weekly
isolated restore test failed because a restored `mysql-init` directory
came back `0700 root`. Both restore paths have promoted from staging
since `681a442` (v2.0.1) without owners or directory modes. The
regression test `restores_keep_the_recorded_owner_and_directory_modes`
was pushed alone and failed on all three Linux jobs (run 51794485097).
The fix passes: run 51796630141 (Linux 478/0/0 ×3, Windows 447/0/20).
Record: `docs/release/3.0.1.md`. The 2.0.x line is affected and not
changed.

### 2026-12-25 — v3.0.0 published

- PR #23 merged as `73553d3` (head `a5729ce`, all 7 checks green).
  Annotated tag `v3.0.0` (`300de6f`) on it. The release is published
  and marked latest. Its assets: two binaries, `SHA256SUMS`,
  `install.sh` and `install.ps1`.
- Tag CI run 51726988353: Linux 477/0/0 ×3, Windows 447/0/20, 0.16.4
  1/0/0. Every job is green.
- Release run 51726988388: the GHCR push was denied on its first
  attempt, the one that created the package. Re-running the job
  succeeded: digest `sha256:2e0c8ab4…d634`, provenance attested and
  verified, and the image can be pulled anonymously, so it is public.
- Independent verification from a clean download: details in
  `docs/release/3.0.0.md`, "Publication record".

### 2026-12-25 — Phase 9: performance and the 3.0.0 release commit

- **Measured** (`scripts/perf/e2e.py`, `scripts/perf/parent.py`;
  results in `docs/benchmarks/3.0-end-to-end.md`; Windows, restic
  0.20.0, local repository). Incremental backup medians: raw restic
  0.97 s, 2.0.3 1.27 s, 3.0 2.59 s. `status --offline` 0.011 s;
  `status` 0.63 s (11 snapshots) and 0.68 s (41). `state rebuild` 8.0 s
  for 11 snapshots and 19.8 s for 41, about 0.39 s per snapshot.
- **The 1.3 s backup overhead**, traced with a logging restic wrapper:
  two restic calls 2.0.3 does not make, the interrupted-run listing
  (ADR-012) and the manifest read-back `dump`, each about 0.56 s. Kept:
  both are safety checks.
- **Defect found and fixed:** the manifest was staged in a new
  temporary directory each run, so restic never found a parent and
  re-read every file (`files_new` = the whole dataset each run). The
  regression test `a_second_backup_has_the_first_as_its_parent` failed
  first ("the path set changed between runs"). Fix: a fixed stage,
  `<state_dir>/manifest-stage/<app>/<policy>`, removed after the run.
  On a warm cache the re-read was not measurable in wall time (500 MiB:
  2.64 s before and after). Git, database and sidecar staging still
  use temporary directories (since 2.x, checked with a SQLite source);
  recorded in limitations.md, not changed this late.
- **Microbenchmarks** (`scripts/bench-check.py`): all within threshold.
- **Version 3.0.0:** `Cargo.toml`, `Cargo.lock`, the installers'
  default version, CHANGELOG `3.0.0 — 2026-12-25`, release notes
  `docs/release/3.0.0.md`, README and install docs.
- **Gates (local, Windows):** fmt, clippy `-D warnings`, `cargo vet`,
  `cargo deny` (advisories, bans, licenses, sources ok), workflow
  validation (3 files OK), `git diff --check`, links 0 broken; tests
  446 passed, 1 failed (`malicious_symlink_does_not_escape`, needs the
  symlink privilege), 20 ignored. `scripts/release.ps1`: bundle built,
  `vaultline 3.0.0`, template round trip valid.
- **CI run 51724516920** (`147b9c9`): Linux restic 0.17.1, 0.18.1 and
  0.20.0 477/0/0 each (the upgrade test and
  `a_second_backup_has_the_first_as_its_parent` included); Windows
  447/0/20; the 0.16.4 refusal 1/0/0; supply chain and workflow
  validation green; dashboard Trivy gate and smoke OK under Docker and
  Podman.

### 2026-12-25 — Phase 8: security review, upgrade test, docs set

- **Security review** of the 3.0 code against the threat model
  (`docs/security.md` §6.1–6.8) by a separate reviewer: no critical or
  high finding. Each finding got a failing test first, then the fix.
  - Medium — the state directory and `state.json` used the umask, so
    a default 022 left history paths and snapshot records readable by
    other users. Fix: on unix a new state directory is created 0700
    (`state::create_owner_only_dir`) and `state.json` is written 0600.
    An existing directory keeps its mode (no silent change); `doctor`
    warns when it is open. Tests:
    `a_new_state_directory_and_the_state_file_are_owner_only`,
    `doctor_warns_about_a_state_directory_open_to_others` (unix only:
    first run in CI).
  - Low — `serve` bounded each read at 10 s but not the request, so a
    client trickling one byte every 9 s held a connection slot. Fix: a
    15 s whole-request deadline (408). Test
    `a_trickled_request_times_out_as_a_whole`.
  - Low — `GET …/config` returned the file as written, including a
    token inline in a git `remote:` URL. Fix: the text and the
    validation report are redacted, and a file shown redacted is
    `writable: false`. Test
    `inline_url_credentials_never_leave_through_the_api`.
  - Low — the token file's owner and type were not checked, so a
    symlink or another user's file was accepted. Fix: it must be a
    regular file owned by the effective user (unix unit test).
  - Hardening — a failure's JSON `message` could carry a secret value
    an engine echoed. Fix: redacted against every secret read in the
    run. Test `the_message_never_carries_a_secret_that_was_read`.
  - Not reviewed: hook, quiesce and database restore commands (they
    run what the configuration says, by design) and races in restore
    staging.
- **Upgrade and rollback** (`tests/upgrade.rs`, new; needs the 2.0.3
  binary in `VAULTLINE_2X_BIN`, set by the Linux CI jobs): 2.0.3 backs
  up; 3.0 reads and restores that snapshot; `config migrate --write`
  keeps `.v1.bak`; 3.0 backs up and keeps `state.json.v1.bak`
  byte-equal; 2.0.3 refuses the 3.0 files; rollback by renaming the
  backups; 2.0.3 then lists, backs up, and restores the 3.0 snapshot
  by engine id. Passed locally with the Windows 2.0.3 binary.
- **Docs:** new `install.md`, `quickstart.md`,
  `restic-compatibility.md`, `scheduling.md`, `verification.md`,
  `retention.md`, `json.md`; README and index updated (README says 3.0
  is unreleased until Phase 9). Fixed docs that no longer matched the
  code: the per-policy reason string (policies.md), the prune plan
  note (cli.md), the schema list (exit-codes.md), the restic floor in
  vps.md, and the L5 doc comment in `model.rs`. The security changes
  are in credentials.md, dashboard.md, security.md, cli.md,
  limitations.md and the CHANGELOG.
- **Local run (Windows, restic 0.20.0):** 445 passed, 1 failed
  (`malicious_symlink_does_not_escape`, needs the symlink privilege),
  20 ignored; fmt and clippy clean; links: 0 broken.
- **CI run 51718685794** (`7989337`): Linux restic 0.17.1, 0.18.1 and
  0.20.0 476/0/0 each, including `a_2x_install_upgrades_to_3_and_rolls_back`
  against the 2.0.3 musl binary and the two unix-only mode tests;
  Windows 446/0/20; the 0.16.4 refusal 1/0/0; dashboard smoke OK under
  Docker and Podman.

### 2026-12-25 — Phase 7b: `vaultline serve` and the dashboard image

- **`vaultline serve`** (`vaultline-cli::serve`, new): the ADR-014 API on
  `std::net`, no new crate. A bearer token in `<state_dir>/api-token`
  (32 OS-random bytes, 0600 on unix, constant-time compare), a Host
  check (421), loopback unless `--allow-remote`, bounded requests
  (`vaultline-core::http`, new: 16 KiB head, 1 MiB body,
  Content-Length only, 10 s, 16 connections). Reads and operations run
  the binary itself with a fixed argv (`--flag=value`, snapshot after
  `--`); operations are asynchronous (202, 409 when the server already
  runs one for the app), cancellable (SIGTERM on unix; `taskkill /T /F`
  on Windows). Config writes are off unless `--allow-config-write`,
  then limited by `vaultline-core::edit` (new) to retention, schedules
  and verification, with a `base` check (409), validation (422) and a
  rolling `.bak`.
- **`process::Cmd`** gains `vaultline_child()` (full environment, own
  process group on unix) and `cancel_on(flag)`.
- **The image** (`dashboard/`): static HTML/CSS/JS (text-only rendering,
  token in `sessionStorage`, API-major banner) on
  `alpine:3.25.1` pinned by digest (`sha256:deacde40…9dc2e`) with
  `apk upgrade` and Alpine's nginx at build time, run as the `nginx`
  user, read-only root possible, strict CSP, 421 outside
  `VAULTLINE_DASHBOARD_HOSTS`. The first base,
  `nginxinc/nginx-unprivileged:1.30.6-alpine` (last built 2026-10-19),
  failed the Trivy gate in CI run 51712710994: 39 fixable findings
  (5 critical, 34 high: nginx, busybox, brotli and others).
- **CI:** job `dashboard` builds the image, scans it with Trivy 0.77.0
  (pinned binary, sha256-verified), and runs
  `scripts/ci-dashboard-smoke.sh` under Docker and Podman. The release
  workflow pushes to GHCR (`<version>`, `<major>.<minor>`, `latest`)
  and attests build provenance. A second fuzz target, `http_request`.
- **Tests:** core 8 new (http 5, edit 3); cli unit 5 new (serve);
  `tests/serve.rs` 6 new integration tests against real restic.
- **Docs:** `docs/dashboard.md` (new: running both, what the token
  allows, Docker Desktop, removal, the API reference), cli.md,
  security.md, testing.md, index.md, limitations.md, CHANGELOG, ADR-014
  implementation notes.
- **Local run (Windows, restic 0.20.0):** 442 passed, 1 failed (`malicious_symlink_does_not_escape`, known), 19 ignored; clippy clean; `Cargo.lock` unchanged.
- **CI run 51713223230** (`9d75cd2`): Linux restic 0.17.1, 0.18.1 and 0.20.0 470/0/0 each; Windows 443/0/19; the 0.16.4 refusal 1/0/0. Dashboard job: Trivy 0.77.0 found 0 fixable critical/high in the image (alpine 3.25.1, 20 packages); `dashboard smoke (docker): OK` and `dashboard smoke (podman): OK`.
- **No Docker locally:** the image, Trivy and the Docker/Podman smoke
  are proven only by CI.

### 2026-12-25 — Phase 7a: credential sources (D-6)

- **Model.** A typed `Secret` (`Env`, `Credential`, `File`, `Command`)
  replaces the env-name strings for the repository password, the S3
  keys, the FTP password and database URLs. The wire format keeps
  `<name>_env` and adds `<name>_credential`, `<name>_file` and
  `<name>_command`. Exactly one source per secret; two are a
  validation error naming both fields. The required-field error paths
  are unchanged (`application.storage.password_env`, …).
- **Resolution** (`vaultline-cli::secret`, new): read once per process
  and cached. Files must be owner-only on unix (`mode & 0o077 == 0`,
  owned by the effective user). Commands run through the scrubbed
  `process::Cmd` with a 30 s limit; a failure's stderr is shown with the
  value redacted. Every value read joins the redaction list used for
  errors and history.
- **systemd.** `timer generate` adds `LoadCredential=<name>` per
  credential source. The env-file hint no longer prints an empty list
  when no variable is needed (regression test
  `hints_without_env_variables_name_no_empty_list`, failing first).
- **doctor** gains a `credentials` check (warning per unavailable
  source; commands are not run).
- **Tests:** 3 core unit, 5 `secret` unit, 2 `timer` unit, 5 integration
  (`tests/credentials.rs`, hostile password, every output and state
  file scanned), and the `timer_generate_writes_unit_files` variant.
- **Docs:** `docs/credentials.md` (new; includes the 0.8.0–2.0.0
  advisory), config.md, security.md, cli.md, testing.md, index.md,
  CHANGELOG.
- **Not done:** Windows ACL check on secret files; `vaultline key
  rotate`. Both are listed in credentials.md under "Not in 3.0".
- **Local run (Windows, restic 0.20.0):** 423 passed, 1 failed (`malicious_symlink_does_not_escape`, needs the symlink privilege; known), 19 ignored. clippy clean.
- **CI run 51707253152** (`f21ae81`): Linux restic 0.17.1, 0.18.1 and 0.20.0 451/0/0 each; Windows 424/0/19; the 0.16.4 refusal 1/0/0. The unix permission refusal and `systemd-analyze verify` of a `LoadCredential=` unit ran (no skip note). The first run (51705934203, `9ff3360`) failed on Linux: the leak scan required more than four texts, but a refused run has no state files. The guard now requires captured output (`f21ae81`); the refusal itself had passed.

### 2026-12-25 — Phase 6: restore and retention

- **The restore plan** (`vaultline-cli::promote`, new). From the
  snapshot listing (`restic ls --json --no-lock`) and the selected
  steps' units (file sources, host-directory volumes, SQLite files), it
  decides one action per destination: create, overwrite, skip or
  conflict.
  - Conflicts, under every policy: an existing file under `never`; a
    file/directory type clash; a symlink or non-directory on the way
    inside the step's target; a destination inside the state directory
    or a local repository; an existing database file.
  - `--overwrite if-newer` compares the listing's mtime with the
    destination's; `always` replaces. Devices, FIFOs and sockets are
    skipped, never restored.
- **The restore** computes the same plan before staging, refuses on a
  conflict (exit 1, "refusing to overwrite existing file …, nothing was
  restored") or on overwrites without `--yes` (exit 2), stages, then
  promotes exactly the plan's entries. Each entry is classified again
  just before it is written; a change since the plan stops the restore.
  An overwrite writes a sibling temp file and renames it over the
  destination. The rehearsal (L6) keeps the 2.x copy into its fresh
  scratch root.
- **`--preview`** (`--dry-run` is a visible alias) prints the steps, the
  counts and every conflict/overwrite/skip. It is recorded as
  `restore-preview` under the state lock.
- **Selective restore:** `--source` runs only the steps for that name
  (no `wait_healthy`); `--include` (clap value parser) is relative,
  without `..`, and must match. A files-only selection passes `--include`
  to restic. Probe: on Windows restic 0.20.0 matches only the `\C\…`
  form; `/C/…`, `C:\…` and `C:/…` all restore 0 files. Paths with
  pattern characters stage the whole snapshot.
- **Destination validation** (exit 2): `--target` or a destination that
  is the root, inside the state directory or a local repository; a
  `--target` inside a backed-up file source.
- **History:** `counts` `create`/`overwrite`/`skip`/`conflict`/`bytes`;
  `reasons` `overwrite: <policy>`, `source:`/`include:`, the first five
  conflicts; `level_reached` 5 when `--verify` checked a SQLite copy.
- **Retention:** `RetentionDecision.policy` (serde default), `policies`
  with each policy's rules in the JSON, a policy column and rule header
  lines in the text form, and `prune-preview`/`prune` record the
  forgotten ids and the counts in the history.
- **Decisions:**
  - The preview is built on `restic ls`, not `restore --dry-run`
    (recorded in DESIGN D-8, "Implementation note"): staging means
    restic's overwrite logic never sees the destinations.
  - Created directories are not counted as files.
  - `--from-engine` keeps the 2.x behavior; `--source`, `--include` and
    `--overwrite` are refused with it.
  - Drills (optional in D-8) are not implemented.
- **Tests first.** 7 new integration tests and the strengthened
  `restore_refuses_to_overwrite_existing_files` failed before the code
  (8 failed, run locally). The 2.x assertion "stopped part-way" in that
  test is replaced by stronger ones (the message names the file and
  says nothing was restored, and no other file was promoted), because
  the restore now refuses before promoting anything. New: 8 unit tests
  in `promote.rs`; the policies test now also checks each decision's
  `policy` and that the history's preview and apply snapshot sets are
  equal.
- **Local result** (Windows, restic 0.20.0): 410 passed, 1 failed
  (`malicious_symlink_does_not_escape`: symlink privilege, as before),
  19 ignored. clippy and fmt clean. Docs: `docs/restore.md` (new),
  cli.md, history-format.md, limitations.md, security.md,
  migration-3.0.md §7, policies.md, testing.md, index.md, CHANGELOG.
- **CI** (run 51700459221, commit `0445320`, all 6 checks green): Linux
  restic 0.17.1, 0.18.1 and 0.20.0: 436 passed, 0 failed, 0 ignored
  each; Windows: 411 passed, 0 failed, 19 ignored; the 0.16.4 refusal
  job: 1 passed. The selective restore (restic `--include`) and the
  `if-newer` time comparison passed on both platforms.
- **Open:** Docker-volume and server-database steps are not in the plan;
  a race between the last check and the write is possible (documented);
  an SFTP repository on the same host is not detected.

### 2026-12-25 — Phase 5: verification and health

- **`vaultline-core::health`** (new, pure). It takes history
  operations, the policy's schedules, the recorded snapshots, the
  running op and a repository reconciliation, and returns a state
  (OK/WARN/FAIL/UNKNOWN) with reasons, each carrying a stable `code`.
  - **Rules:** DESIGN D-7 plus §12.4: a failed backup or verification
    is FAIL; a missed run is WARN, and two are FAIL; an incomplete,
    interrupted or completeness-unknown backup is WARN; an overdue
    verification is WARN; no backup is UNKNOWN.
  - **App-level reasons**, added in the CLI:
    - unreadable state or history is UNKNOWN;
    - skipped history lines, a pending reclamation and a stale state
      lock are WARN.
  - **Missed runs** are counted from the last backup that made a
    snapshot, with a 15-minute grace, in UTC. A run that failed counts
    as missed, following D-7's "no successful backup since two expected
    fires". A running backup covers its own fire.
  - **`recoverable`** follows §1 and §12.4. `yes` needs the latest
    success's snapshot, or a later one of the policy, listed and tagged
    `vaultline`, and no failed verify of it since. `--offline` or a
    failed listing gives `unknown`, and so does a 2.x snapshot without a
    manifest. `no` means gone, a failed verify, or no success.
- **`status`.**
  - It computes health per policy view, plus the app-level reasons. It
    makes one `restic snapshots --no-lock` call (readers never lock,
    §3.3), skipped by `--offline`.
  - Exits 0, 10, 11 or 12 through `output::set_exit_code`: the document
    has `outcome: success` and `exit_code` equal to the process status.
  - An unreadable state is an UNKNOWN reason, not an abort (§12.9).
  - The 2.x JSON fields are unchanged; `health` is added. The text form
    prints the health, the reasons, and last backed up / last verified /
    last check / recoverable per policy.
- **`doctor`** gains checks for:
  - history (readable, damage, the directory writable via a temp file);
  - the clock, which errors more than 5 minutes behind the latest
    history entry;
  - the systemd version (Linux), noting encrypted credentials from 250;
  - `units` (Linux): `timer::unit_drift` compares the installed units
    with what `timer install` would write now.

  Every detail passes through `history::redact`.
- **Not done, with the reason** (also in health.md):
  - no "recommended restic version" WARN: 0.17.1 is the only threshold,
    and below it every command refuses (§9);
  - no notification mechanism: use the exit code, or a post hook;
  - no restic repository-lock check: an extra engine call, and it shows
    as `lock-busy`;
  - the D-7 "every secret source resolves for the timer's user" stays
    the existing env-file check, until the D-6 credential sources land
    in Phase 7.
- **Tests:**
  - `health` units:
    - the rule table, 12 rows;
    - DST in UTC (Europe 2026-03-29, US 2026-03-08 and 2026-11-01);
    - the running-backup fire;
    - overdue verification;
    - last backup/verified/check kept separate;
    - every `recoverable` branch;
    - rebuilt completeness;
    - the worst order and the exit codes.
  - `ops` units: systemd version parsing, history damage, the clock, and
    an unwritable history directory (unix).
  - `timer`: unit drift.
  - `tests/health.rs`:
    - UNKNOWN, then OK and recoverable, then `--offline`;
    - a failed verification turns status FAIL (exit 11) and not
      recoverable;
    - the leak test on `status --json` and `doctor --json`: a hostile
      password, raw, JSON-escaped and percent-encoded in both cases,
      across four fixtures.
- **Local result** (Windows, restic 0.20.0, `VAULTLINE_TEST_REQUIRE=1`):
  395 passed, 1 failed (`malicious_symlink_does_not_escape`, the symlink privilege), 19 ignored. clippy `-D warnings` clean.
- **Docs:** health.md (new), cli.md, exit-codes.md (only `storage-io`
  and `network` are still reserved), migration-3.0.md §6, index.md,
  testing.md, CHANGELOG.
- **CI** (PR #18, run 51694404507, `1bd40e8`, all 6 checks green on
  the first run):

  | Job | Passed | Failed | Ignored |
  |---|---|---|---|
  | Linux, restic 0.17.1 | 420 | 0 | 0 |
  | Linux, restic 0.18.1 | 420 | 0 | 0 |
  | Linux, restic 0.20.0 | 420 | 0 | 0 |
  | Windows | 396 | 0 | 19 |
  | Linux, restic 0.16.4 refusal | 1 | 0 | 0 |

  - The leak test, the failed-verification test and the
    unwritable-history test ran "ok" in all three Linux jobs. The
    runners are not root, so the last one asserted.
  - On Windows the first two ran "ok"; the unwritable-history test is
    unix-only.
  - The `systemd` and `units` doctor checks have unit coverage only:
    no CI job installs a timer.

### 2026-12-25 — Phase 4: bounded execution

- **One process helper** (`vaultline-cli::process::Cmd`). Every child
  goes through it: restic, rclone, dump and restore tools, docker, git,
  quiesce, app checks, hooks, systemctl and the probes.
  `every_subprocess_goes_through_the_helper` fails on any
  `Command::new`, `.spawn()`, `.status()` or `wait_with_output` in
  `src/` outside `process.rs`.
  - It enforces deadlines: SIGTERM, a grace period (30 s,
    `VAULTLINE_STOP_GRACE_SECONDS`), then kill. On Windows it
    terminates at once. A deadline exits 9 (`timeout`).
  - Stdin is null unless the caller feeds input. Output is read on
    threads, with 2 s patience after a stop.
- **Signals.** The handlers are installed directly: on unix,
  `libc::signal` with an async-signal-safe handler (atomics, `write`,
  `_exit`); on Windows, `SetConsoleCtrlHandler` from `windows-sys`.
  - A first version used the `ctrlc` crate. The supply-chain job
    rejected it (run 51688282420): 4 unvetted crates (`ctrlc`, `nix`,
    `dispatch2`, a `libc` bump), about 64k lines of audit.
  - Both `libc` 0.2.189 and `windows-sys` 0.61.2 were already in the
    tree and covered by exemptions, so the lockfile adds no package.
    `cargo vet check` and `cargo deny check` pass locally.
  - The Windows handler is not exercised by a test: no test sends a
    console control event.

  The first signal sets a
  flag; the running child is stopped and no new child starts. The error
  path runs the normal cleanup, so the pause guard unpauses (its docker
  call is marked `cleanup()` and runs despite the flag) and staging
  directories drop. The history then records `interrupted`, the lock
  is released, and the command exits 130. A second signal exits 130 at
  once.
- **Environment scrub (§6.4).** Every `RESTIC_*` and `RCLONE_*`
  variable is removed except a tuning allowlist, and so are the AWS key
  variables.
  - A first version scrubbed every `RCLONE_*`. Two existing tests
    caught it (`ftp_stalled_server_times_out`,
    `ftp_interrupted_upload_never_becomes_a_backup`): they rely on
    `RCLONE_TIMEOUT`/`RCLONE_CONTIMEOUT`, which vps.md documents as
    passed through. The allowlist keeps them, and the unit test pins
    both sides.
- **Configuration (v2).**
  - Per policy: `timeout`, `retry {attempts 1..=10, backoff}` and
    `hooks {pre, post: [{command, timeout, on_failure}]}`.
  - `timeout` on quiesce, database and app check.
  - Durations are `Ns|Nm|Nh`; a bare number is a parse error.
  - Defaults: hooks, quiesce and app checks 10 min; restic and dumps
    unbounded.
- **Retries.**
  - Opt-in: the default is one attempt, so nothing slows down silently.
  - Only for transient categories, never after a snapshot. Each attempt
    is a history operation (`attempt`, shown by `history --json`).
  - Classification is by exit code, so only lock-busy retries today.
    Vaultline does not use restic's `--retry-lock`, so that every
    attempt stays visible.
- **Hooks.**
  - Per policy, argv only. The quiesce rule stays the per-source
    pre-step.
  - The environment is scrubbed, minus every secret variable of the
    **whole** application.
  - `VAULTLINE_OPERATION_ID` in both phases, `VAULTLINE_OUTCOME` in
    `post`.
  - The redacted output tail goes into `reasons`. `abort` or
    `continue`. A post hook never changes the result.
- **Bug found and fixed in this phase:** hooks computed the secret
  names from the policy *view*, which lacks the other policies'
  databases. So a `nightly` hook saw the `url_env` value of an `hourly`
  database. Regression test
  `hooks_never_see_another_policys_database_secret`: it failed first
  ("another policy's secret reached a hook") and passes with the fix
  (the names come from the full application).
- **Not changed on purpose:**
  - no `TimeoutStartSec` in the generated units: oneshot units are
    unbounded, matching restic's default;
  - quiesce and app checks keep the base scrub, without the secret-name
    removal, because an app check may need the database URL;
  - pg_restore and mysql keep inherited output;
  - `restore --from-engine` and `--dry-run` stay unrecorded.
- **Tests:**
  - `tests/execution.rs`:
    - SIGTERM during backup, prune (`forget`), verify (`snapshots`,
      its L3 cross-check) and restore, each giving exit 130, `interrupted`, and a next
      real backup that succeeds. This is unix-only, ignored on Windows
      with a reason;
    - a hung backup stopped at `timeout: 2s` (exit 9);
    - lock-busy retried with attempts 1 and 2;
    - credentials not retried;
    - hooks: env, outcome, reasons, abort/continue, post failure;
    - the cross-policy secret.

    A fake restic wraps the real one and hangs on one subcommand.
  - The process units, and three config units for durations, execution
    conversion and every bad field.
- **Windows finding:** a stopped `.cmd` fake's own child (`ping`)
  inherits the pipes. The timeout test therefore captures output in
  files. The product has the same limit: on Windows only the direct
  child is terminated, now recorded in limitations.md.
- **Local result** (Windows, restic 0.20.0, `VAULTLINE_TEST_REQUIRE=1`):
  380 passed, 1 failed (`malicious_symlink_does_not_escape`, the
  symlink privilege), 19 ignored, before the cross-policy regression
  test was added. After the fix, `tests/execution.rs` gives 7 passed
  and 1 ignored (the unix-only signal test), and clippy
  `-D warnings` is clean.
- **Docs:** execution.md (new), config.md, policies.md, cli.md,
  history-format.md, limitations.md (the signal limitation rewritten;
  Windows process trees), security.md, migration-3.0.md §5, CHANGELOG.
- **CI** (PR #17, run 51689848712, `4980bdf`, all 6 checks green):

  | Job | Passed | Failed | Ignored |
  |---|---|---|---|
  | Linux, restic 0.17.1 | 405 | 0 | 0 |
  | Linux, restic 0.18.1 | 405 | 0 | 0 |
  | Linux, restic 0.20.0 | 405 | 0 | 0 |
  | Windows | 382 | 0 | 19 |
  | Linux, restic 0.16.4 refusal | 1 | 0 | 0 |

  - `sigterm_during_backup_prune_check_and_restore_is_interrupted` ran
    and passed in all three Linux jobs.
  - Two earlier runs failed and were fixed:
    - run 51688282420: cargo-vet rejected `ctrlc` (see Signals);
    - run 51688798492: the signal test made the fake hang on `restore`
      for verify, which at L1–L3 runs only `snapshots`. Backup and
      prune interruption already passed there.

### 2026-12-24 — Phase 3b: operation history, state v2

- **History** (`vaultline-core::history`): the §3 format, the writer and
  the reader.
  - `HistoryWriter::open` takes a `&StateLock`; there is no other
    constructor (a `compile_fail` doctest pins it). It repairs a torn
    tail (`repaired_bytes` on the next `started`), closes earlier
    processes' unclosed operations once per writer (`closed`,
    `closed_by`), and rotates before a `started` line.
  - Lines are bounded (16 KiB, message 2 KiB, reason 256 bytes,
    `truncated`). `finished`/`closed`/`imported` are synced.
  - `read` never fails: it counts malformed, torn, newer-schema lines
    and an unreadable file, and de-duplicates by `seq` across the
    archive.
- **The lock names the operation** (§12.7): `StateLock::record_op`
  rewrites the lock file with `op` and `app` lines after `pid` and
  `started`; `lock_holder` reads it without the lock.
- **State v2** (§5): `STATE_VERSION` 2; version 1 is read. `save`
  copies a version 1 file to `state.json.v1.bak` once
  (`create_new`), then writes version 2. `seed_from_v1` turns a 2.x
  state into `imported` events for applications without history: the
  newest snapshot per policy, `last_verify_at`, `last_prune_at`.
- **CLI** (`history.rs`): `recorded(lock, state_dir, app, kind, policy,
  f)` wraps backup (per policy group), verify, prune / prune-preview,
  restore, unlock and rebuild. The history never stops an operation:
  a write failure after a success is exit 3 `history-io`; after a
  failure the operation's own error stands. Messages are redacted:
  URL userinfo, plus every secret env value of the config in raw,
  JSON-escaped and percent-encoded (upper and lower hex) forms.
  `schedule run` seeds before its verify bookkeeping save, which would
  otherwise make the state version 2 first.
- **`vaultline history`** (`--kind`, `--limit`, `--json`):
  `running` vs `interrupted (unclosed)` from the lock record and holder
  liveness; warnings on stderr for skipped lines; exit 0.
- **Doc error found and fixed:** cli.md and a code comment gave the
  Linux state directory as `~/.local/state/vaultline`; the code uses the
  platform data directory, `~/.local/share/vaultline`.
- **Tests:**
  - core history units (17): the §3 named tests
    `history_schema_round_trip`, `history_reader_ignores_unknown_fields`,
    `history_reader_refuses_newer_schema_line`,
    `history_line_is_newline_terminated_and_bounded`,
    `history_long_message_is_truncated`,
    `history_writer_requires_the_state_lock`,
    `torn_tail_is_skipped_by_readers`,
    `torn_tail_is_truncated_by_the_next_writer`,
    `malformed_middle_line_is_counted_not_fatal`,
    `unclosed_start_is_closed_as_interrupted`,
    `rotation_keeps_pairs_together`,
    `rotation_carries_latest_of_each_kind`,
    `rotation_archives_one_generation`,
    `history_field_names_are_not_secret_like`; plus the lock record, v1
    seeding, and a missing history;
  - state unit: `a_v1_state_is_read_and_backed_up_once_before_the_first_v2_write`;
  - CLI units: RFC 3986 encoding, `hostile_secrets_are_redacted_in_every_form`,
    the status rule;
  - `tests/history.rs` (real restic, 7 + 1 ignored):
    `each_operation_is_recorded_with_its_outcome`, `history_leak_test`
    (hostile password, every file in the state directory and every
    output, three forms), `unwritable_history_exits_partial_after_successful_backup`,
    `non_utf8_history_warns_and_runs`,
    `missing_history_is_reported_not_an_error`,
    `reader_shows_running_while_locked` (and the next writer closing
    it), `a_2x_state_is_kept_and_seeded_into_history`, and
    `v2_state_is_refused_by_the_2x_binary` (Linux CI, pinned 2.0.3;
    passed once locally with the Windows 2.0.3 binary, as did
    `v2_config_is_refused_by_the_2x_parser`).
  - `version_reports_the_versioned_surfaces` now expects state schema
    2: the contract changed on purpose.
- **Local result** (Windows, restic 0.20.0, `VAULTLINE_TEST_REQUIRE=1`):
  365 passed, 1 failed (`malicious_symlink_does_not_escape`, no symlink
  privilege here), 18 ignored (15 Docker, the 0.16.4 refusal test, the
  two 2.x downgrade tests).
- **CI** (run 51681258750, commit `be83413`): Linux 0.17.1 / 0.18.1 /
  0.20.0 each 387 passed, 0 failed, 0 ignored, with
  `v2_config_is_refused_by_the_2x_parser` and
  `v2_state_is_refused_by_the_2x_binary` executed in all three against
  the checksum-verified 2.0.3 binary; Windows 366 passed, 0 failed, 18
  ignored (15 Docker, the 0.16.4 refusal test, the two 2.x downgrade
  tests); 0.16.4 refusal job 1 passed; supply chain passed.
- **Not yet / decided:**
  - `missing_history_is_unknown_health` belongs to `status` health
    (Phase 5); `history` reports a missing file as `exists: false`;
  - no separate `check` operations: the inline L2 check of `backup
    run` shows as the backup's `level_reached`, verify's levels as
    verify's. A standalone check command is Phase 5;
  - `restore --dry-run` and `restore --from-engine` take no state lock
    and are not recorded; `restore-preview` arrives with `restore
    --preview` (Phase 6);
  - `restic_version`, `attempt` > 1 and `counts` are in the format but
    not filled yet (Phase 4 retries, Phase 6 retention counts);
  - rotation reads the whole file before each `started` line: bounded
    by the 4 MiB cap.

### 2026-12-24 — Phase 3a: config version 2, named policies, migration

- **Config v2** (`config.rs`): `version` (absent = 1; ≥ 3 refused),
  `policies`, `default_policy`, and `policy:` on every component kind.
  Each policy is validated with its own path. v1 is read as one policy
  `default`; `load` warns once per run (`v1_warning`).
  - Policies are a **list** with `name`, not the design's map: a list
    keeps the declared run order, and it matches how sources are
    declared.
  - Policy names follow the application-name rule (they go into tags,
    unit names and file names).
- **Model** (`model.rs`): `Policy`, `Application::{policy, policies,
  component_policies}`, `policy_view` / `policy_views`. A view is an
  ordinary `Application` with one group's components, so backup,
  verify and restore run unchanged on it. `BackupSnapshot.policy`
  (serde default `default`).
- **Commands:** `backup run` (one snapshot per group; partial on a
  failed group), `--policy` on run/verify/inspect/restore, `latest`
  needs `--policy` with several policies (`select_for`),
  `plan_by_policy` for prune and status, per-policy `schedule run`
  (verify bookkeeping in `Operations::last_verify_by_policy`; `default`
  keeps the 2.x field), per-policy timers.
- **`config migrate`** (`config::migrate`, `migrate.rs`): generated via
  noyalib's ordered `Mapping`, checked lossless by comparing the loaded
  `Application`s, LCS line diff, `.v1.bak` + atomic replace + reload.
- **`init` writes version 2.** The 2.0.3 `init` output for every
  backend is committed as fixtures (`tests/fixtures/config-v1/`,
  generated with the released 2.0.3 binary).
- **Bug found by a new test, fixed:** `config migrate --write` failed on
  Windows syncing the `.v1.bak` copy (a read-only handle cannot be
  flushed there). Caught by
  `config_migrate_write_keeps_the_original_and_never_overwrites_a_backup`.
- **Tests:** 13 config units (policies, versions, migration round trip,
  tricky scalars, invalid input), 2 retention units (the v1/v2 golden
  over 900 snapshots, per-policy plans), the template golden, 2
  `migrate.rs` units, and `tests/policies.rs` (12 integration tests,
  real restic: groups, `--policy`, partial run, prune preview equals
  apply, `latest` selection and restore of one group, `schedule run`,
  timers, `config migrate` preview/check/write, the v1 warning, and
  `v2_config_is_refused_by_the_2x_parser`, run in Linux CI with the
  checksum-pinned 2.0.3 binary and once locally with the Windows
  2.0.3 binary).
- **Local result** (Windows, restic 0.20.0, `VAULTLINE_TEST_REQUIRE=1`):
  336 passed, 1 failed (`malicious_symlink_does_not_escape`, no symlink
  privilege here; CI runs it), 17 ignored (15 Docker, the 0.16.4
  refusal test, the 2.x downgrade test).
- **CI** (run 51675045937, commit `450195d`): Linux 0.17.1 / 0.18.1 /
  0.20.0 each 357 passed, 0 failed, 0 ignored, with
  `v2_config_is_refused_by_the_2x_parser` executed in all three against
  the checksum-verified 2.0.3 binary; Windows 337 passed, 0 failed, 17
  ignored (15 Docker, the 0.16.4 refusal test, the 2.x downgrade test);
  0.16.4 refusal job 1 passed; supply chain passed.
- **Not yet / decided:**
  - `status` still reports the default policy's schedules; per-policy
    health is Phase 5;
  - restore of several groups at one point in time is not built (one
    policy per restore; documented in policies.md);
  - the migration golden covers the four `init` templates and the core
    fixtures, not every inline config in the integration suites, which
    keep exercising the v1 path instead.

### 2026-12-24 — Phase 2: the self-describing repository

- **The manifest.** `vaultline-core::manifest::RepositoryManifest` holds
  only what is known before restic runs (§12.3). It is staged as
  `.vaultline/manifest.json`, tagged, and read back after each backup.
  A failed read-back is exit 3, `manifest-unverified`.
- **`vaultline state rebuild`** (`rebuild.rs`): tag + `dump` discovery,
  the `ls` fallback, tag checks, and the orphaned / corrupt /
  unsupported / gone / legacy report. It never deletes anything.
- **Adoption.** `backup run` adopts an unrecorded tagged snapshot
  (cheap path only).
- **Snapshot ids** are fixed before capture.
- **New field.** `BackupSnapshot.completeness_unknown` (serde default)
  is set on rebuilt records.
- **Tests:**
  - the restore suite: `disaster_recovery_from_the_repository_alone`,
    `rebuild_reports_bad_manifests_and_deletes_nothing`,
    `the_next_backup_adopts_an_unrecorded_snapshot`,
    `the_manifest_never_holds_a_secret` (hostile secret, three forms);
  - five `manifest` unit tests.
- **Local result** (Windows, restic 0.20.0, `VAULTLINE_TEST_REQUIRE=1`):
  307 passed, 1 failed (`malicious_symlink_does_not_escape` needs the
  symlink privilege this machine lacks; CI runs it), 16 ignored.
- **Not yet:**
  - state still has `version: 1`. The v2 bump comes with history in
    Phase 3, before any 3.0 release, so 2.x refuses a 3.0 state;
  - the restore in the disaster-recovery test runs without `--verify`
    to L6. The L6 rehearsal stays covered by its existing tests on a
    recorded state.

### 2026-12-24 — Phase 1: the contract and the restic floor

- **Categories and exit codes.** `Category` in `vaultline-core::error`
  holds the DECISIONS §4 table, pinned by `exit_code_table`.
- **The restic floor.** restic below 0.17.1 is refused with exit 8
  (`Restic::locate`, `check_restic_version`), and `doctor` reports it.
  Classification is by exit code only.
- **One JSON document per `--json` command** (`output.rs`), with
  `schema`, `outcome`, `exit_code`, and `category`/`message` on failure.
- **Tests changed on purpose (contract changes, not weakening):**
  - 11 integration and 2 unit assertions of 2.x exit codes now assert
    the 3.0 codes;
  - the five 2.x message-classifier tests are consolidated into
    `restic_exit_codes_decide_the_class` and
    `messages_never_decide_the_class`, which keep the 0.16.4 fixtures.
    The 0.16.4 support itself stays on `release/2.0.x`.
- **New tests:** `exit_code_table`, `json_stdout_is_one_document`,
  `restic_below_the_floor_is_refused_with_exit_8` (a fake restic),
  `installed_restic_below_the_floor_is_refused` (the real 0.16.4, run
  by its CI job), `restic_versions_below_the_floor_are_refused`, and
  two `output.rs` units.
- **Local result** (Windows, restic 0.20.0): 297 passed, 0 failed, 15
  ignored (the Docker suites).

### 2026-12-24 — Phase 0 review

- A fresh-context review found 12 defects in the decisions and ADR-014.
  All are folded in as DECISIONS §12 (PR #4, merged as `5251384`).

### 2026-12-24 — Phase 0 complete

- The manifest discovery probe (probe §5): Linux CI run 51658682025
  (0.16.4, 0.17.1, 0.18.1, 0.20.0) plus a local Windows run on 0.20.0.
  Its fixtures are committed.
- Decisions written: `VAULTLINE-3.0-DECISIONS.md`.
- ADR-013 accepted (floor 0.17.1). ADR-014 added (the dashboard and the
  local API).
- The roadmap was rewritten into phases 1–9.
