# Testing strategy

Tests are part of implementation: a feature without tests is not done.

## Layers

| Layer | Where | What it pins |
|---|---|---|
| unit | `vaultline-core` (`#[cfg(test)]` modules) | the model's serialization contracts (application + snapshot JSON round-trips, RFC 3339 timestamps, level ordering); every validation rule (name rules, duplicates, dangling restore references, per-kind storage fields, retention sanity); the exit-code contract; state-file round-trips, version refusal, corrupt-state refusal, lock exclusivity |
| unit | `vaultline-cli` (engine + backup + database modules) | the failure classifier against **all three** restic exit-code tables (the ADR-002 amendment), tolerant `--json` summary extraction (garbage tolerated, missing summary = failure), repository URL builders for all four storage kinds (the ftp connection string pins every setting — ADR-011), the storage option builder (sftp key/known-hosts with `StrictHostKeyChecking=yes`, the connection timeouts, quoting pinned; the ftp `rclone.program`), the transport-failure diagnoses (host key, authentication, FTP login, FTPS certificate, timeouts), password-env diagnostics, connection-string parsing (URI + key=value) with sanitization that never leaks passwords into argv, the pgpass file format |
| template | `vaultline-cli` (template tests) | every `init` template (local, s3, sftp, ftp — the ftp one with FTPS) validates for any legal name, warning-free; templates carry env-var names only, never literal credentials; must-change values are marked |
| integration | `vaultline-cli/tests/cli.rs` | the real binary against real files: `init` writes and refuses to overwrite, `validate` exit codes and output, `--json` payloads, `--version` |
| engine integration | `vaultline-cli/tests/backup.rs` | the real binary + **the real restic binary**: end-to-end backup (init-if-needed, files + excludes, quiesce, git mirror, config-ref exclusion proven by repository listing), state recording, `backup list`, `--json` payload, wrong-password mapping, missing-restic diagnostics, lock refusal |
| database integration | `vaultline-cli/tests/databases.rs` | **SQLite end-to-end without containers** (dump captured via the backup API, recorded metadata, restore-side `integrity_check` + row counts on the restored copy — the L5-lite proof); **PostgreSQL end-to-end** (testcontainers PostgreSQL + real pg_dump — on Windows through a container shim, on Unix from PATH; the dump is proven to be a valid `-Fc` archive by its PGDMP signature, which the CAPTURE itself also validates — a garbage dump exiting 0 fails the backup named); volume direct capture (host path); the **sidecar capture round trip** (real docker volume semantics: copy-out through the sidecar container, the recorded capture path, wipe → restore → bytes intact) and the **pause-first lifecycle** (the writer is paused and unpaused again — verified by the engine’s state; the guard unpauses even when the capture fails; a stopped writer proceeds with a note) |
| restore & verification integration | `vaultline-cli/tests/restore.rs` | the sandbox-then-promote executor (files promoted, nested content, `--dry-run` writes nothing), the no-overwrite contract, **the disaster end-to-end (backup → destroy → restore → data + database intact)**, the health-endpoint poll, verification L3 (engine cross-check; an engine-lost snapshot fails named), L4 (recursive content comparison, tamper → failure), L5 (SQLite rehearsal, durable state record), the **PostgreSQL pg_restore round trip** (dump → restore into a second database → row count), **restore `--verify` checks the RESTORED sqlite copy** (a corrupted live file does not fail it), the runtime invalid-restore-path messages, the concurrent-restore lock, snapshot selectors |
| hardening integration | `vaultline-cli/tests/hardening.rs` | **the L6 rehearsal** (restores into the declared root with mirrored targets, runs the app checks — passing and failing — and records L6/L5 durably; `schedule run` at L6 rehearses), **the malicious-archive defense** (a symlink to an outside secret never leaks its content), **the corrupt-repository honesty fixture** (a truncated pack fails L2 and the next snapshot records L1), **the redaction failure test** (a failed dump with an embedded password prints the password nowhere), the **MySQL restore round trip** (dump → mysql client into a second database → rows verified, source untouched) |
| reliability integration | `vaultline-cli/tests/operations.rs` + `tests/hardening.rs` | the **stale-lock lifecycle** (a live holder's lock refuses the run; once the holder dies the lock is reclaimed with a warning and the run proceeds — the crashed-run case), the **vanished-source defense** (a missing declared path aborts the backup naming it, no snapshot recorded), **rehearsal-directory pruning** (the forgotten snapshot's rehearsal dir is removed, the kept one remains), the **partial-restore guidance** (the no-overwrite error carries the stopped-part-way retry path), the **MariaDB restore round trip** (dump → client into a second database → rows verified), the **cross-platform restore** (a declared Unix target translates through the configuration’s path map, the dry-run plan shows the mapping, and a CLI `--path-map` entry overrides the configuration on a tie), and the platform-independent snapshot-path translation |
| operations integration | `vaultline-cli/tests/operations.rs` | **prune** (dry-run changes nothing and explains every decision; `--apply` forgets, prunes, records, and re-runs idempotently; `--json` carries the plan), **prune reclamation** (a failed `restic prune` is reported, recorded as pending, shown in the dry run and retried by the next apply, which then reclaims the orphaned data and leaves every kept snapshot passing `check --read-data`; with nothing pending `restic prune` is not run; a forget without a record is recorded and reclaimed), **backup unlock** (a crashed holder's stale lock is removed and prune works again, the locked prune is diagnosed as locked, not as a wrong password; a live holder's lock survives and is reported with exit 1; a live Vaultline run makes unlock refuse; a wrong password is never printed; a missing repository is never created; a second unlock removes nothing), **schedule run** (due backup + verification execute once, bookkeeping recorded, second run finds nothing due), **doctor** (healthy all-ok; a broken restic override fails the check with exit 1; structured `--json`), **status** (summary + retention projection), **timer generate** (unit content incl. the translated OnCalendar, refusal without schedules, install refusal off Linux), **validate** (invalid crons and both-restricted day fields rejected) |
| remote storage integration | `vaultline-cli/tests/remote_storage.rs` | **S3, FTP, FTPS and SFTP against loopback `rclone serve s3/ftp/sftp` servers** (no public servers, no Docker): an S3 backup into a bucket (credential forwarding, inline L2, restic lists it; replaced the MinIO container when MinIO withdrew its public images); an FTP round trip (backup → `check --read-data` → restore, bytes identical); a wrong FTP password is diagnosed and leaks no secret, in plain or obscured form; an unreachable server fails fast; a stalled server times out; a write-refusing server records nothing; stray `RCLONE_FTP_*` / `RCLONE_NO_CHECK_CERTIFICATE` variables cannot redirect the connection or disable verification; a killed upload never becomes a backup and the next run recovers; an untrusted FTPS certificate is refused; **FTPS end to end against vsftpd**, explicit and implicit TLS, with plaintext logins and data connections refused by the server (Unix; the server is started by `scripts/ci-ftps-servers.sh` in CI and found through `VAULTLINE_TEST_VSFTPD_DIR`. rclone's `serve ftp` cannot be the FTPS server: it answers `PBSZ` with 550); SFTP with a pinned host key round-trips; unknown and changed host keys are refused and `known_hosts` stays untouched; a rejected key is an authentication failure; SFTP write refusal and stalls fail within bounds. Skips with a note when restic or rclone is absent; the FTPS cases also need the openssl CLI and the SFTP cases the OpenSSH client |
| execution integration | `vaultline-cli/tests/execution.rs` | bounded execution against real restic, with a fake restic that wraps it and hangs or fails on cue: SIGTERM during backup, prune, verify and restore (unix only, ignored on Windows) records `interrupted`, exits 130 and releases every lock; a hung backup stops at its `timeout` (exit 9); lock-busy is retried with one history operation per attempt, credentials are not; hooks get no secret of any policy, record their output, abort or continue, and a post hook never changes the result. The `process` unit tests pin the scrub list and that no other module starts a process |
| upgrade and rollback | `vaultline-cli/tests/upgrade.rs` (`#[ignore]`d; the Linux CI jobs run it with the released 2.0.3 binary as `VAULTLINE_2X_BIN`) | a 2.0.3 install (config, state, snapshot) read, restored and migrated by 3.0, a 3.0 backup, 2.0.3 refusing the 3.0 files, the documented rollback, then 2.0.3 backing up and restoring the 3.0 snapshot with `--from-engine` |
| local API | `vaultline-core/src/http.rs`, `vaultline-core/src/edit.rs`, `vaultline-cli/src/serve.rs` (unit), `vaultline-cli/tests/serve.rs` | the request-head parser's limits and refusals (2000 mutated heads never panic; fuzzed weekly); which config edits the API may write; operation argv and refused parameters; the token and Host rules, malformed and oversized requests, a backup, restore preview and restore through the API that the CLI's history shows, 409 for a busy application, cancel (exit 130 on unix, tree kill on Windows) and the next run, config writes off by default and limited when on |
| dashboard server | `vaultline-dashboard/src/*.rs` (unit), `vaultline-dashboard/tests/api.rs` | against a real `vaultline serve` and restic: bootstrap and cookie flags, generic sign-in failures and lockout, CSRF/Origin/Host rules, proxy trust and the HTTPS requirement, every route signed out and per role, temporary passwords, idle and absolute expiry, revocation and fixation, TOTP with replay refusal and recovery codes, the MFA-enrollment gate, backup/verify/preview/restore gates, the overwrite setting, the audit trail, serve restarting, no secret in any response, log or database, static files, the host `admin` commands ([dashboard-2/SECURITY.md](dashboard-2/SECURITY.md)) |
| dashboard web app | `dashboard/web` (Vitest, Testing Library, axe; Playwright in `dashboard/web/e2e`) | components, pages, role gating, the restore stepper, accessibility; in a browser against the real stack. `npm audit` in CI |
| dashboard image | `scripts/ci-dashboard-smoke.sh`, CI job `dashboard` | built from `dashboard/Containerfile` over `scripts/build-dashboard.sh`'s bundle, Trivy-scanned (fixable critical/high fail), then run under **Docker and Podman** (read-only root, no capabilities, the token mounted read-only) against a real `vaultline serve`: security headers, 421 for a foreign Host, 401 signed out, `admin create`, sign-in, 403 without the CSRF token, a backup by a signed-in user, no token or password in any response or the log, non-root user, no restic or Vaultline CLI inside, and the CLI's history intact after removal. Linux CI only (no local Docker) |
| credential sources | `vaultline-core/src/config.rs`, `vaultline-cli/src/secret.rs` (unit), `vaultline-cli/tests/credentials.rs` | each of the four sources converts; two sources for one secret and invalid sources are refused without quoting them; a backup with a hostile password read from a file, a command and a systemd credential works, and no output or state file contains the password in any of four forms; a command's failure and a missing credential are named without the value; a secret file open to others is refused (unix); `timer generate` emits `LoadCredential=` and the unit passes `systemd-analyze verify` (Linux CI) |
| restore plan | `vaultline-cli/src/promote.rs` (unit), `vaultline-cli/tests/restore.rs` | the plan's actions per overwrite policy, type clashes, forbidden places, symlinks on the way (unix), include selection and validation, a missing or symlinked root, execution following the plan and stopping when a destination changed, the recorded 0.17.1 and 0.20.0 (Windows) listings parsing alike; against real restic: the preview lists conflicts and writes nothing, the restore promotes exactly the previewed set, `--overwrite always` needs `--yes`, `if-newer` compares times, a conflict refuses before any promotion, selective restore, destination refusals ([restore.md](restore.md#the-guarantees-and-their-tests)) |
| health integration | `vaultline-cli/tests/health.rs` | `status` against real restic: no history is UNKNOWN (exit 12), a fresh backup is OK and recoverable, `--offline` makes recoverable unknown, a failed verification turns it FAIL (exit 11) and not recoverable; `status --json` and `doctor --json` never print a hostile password in any form after each failure fixture. The rules themselves are table-driven unit tests in `vaultline-core::health`, DST included |
| container | `vaultline-cli/tests/containers.rs` | the harness itself: a PostgreSQL container comes up and accepts connections |

## The integration gates

The integration suites need real tools: restic (`VAULTLINE_RESTIC_BIN`
or PATH), sqlite3 (`VAULTLINE_SQLITE3`), pg_dump (`VAULTLINE_PGDUMP`),
rclone (`VAULTLINE_RCLONE_BIN`, for `tests/remote_storage.rs`), the
OpenSSH client and the openssl CLI. Two rules keep the results honest:

- **Docker-gated tests are `#[ignore]`d.** Without Docker they show as
  *ignored*, never as passed. Run them with `--include-ignored`; when
  they run, they need a Docker engine. The 12 tests (plus the container
  harness) are listed by `cargo test --workspace -- --list --ignored`.
- **A missing tool still skips with a note.** The harness counts that
  test as passed, and shows the note only with `--nocapture`. Set
  `VAULTLINE_TEST_REQUIRE=1` and every skip fails the test instead. Both
  CI jobs set it. The ubuntu job also passes `--include-ignored`, so on
  Linux every gated test either executes or fails the job. The Windows
  job installs pinned, checksum-verified restic 0.20.0, sqlite3 3.55.0
  and rclone 1.76.1, so every non-Docker test executes there too; the
  Docker suites need Linux containers and are reported as *ignored*.
- **Engine versions.** The ubuntu job tests the distro restic (0.18.1
  on ubuntu-latest), Windows 0.20.0. Two more ubuntu jobs repeat the
  full Linux gate with pinned, checksum-verified restic **0.17.1** (the
  floor proposed for 3.0) and **0.16.4** (Ubuntu 24.04 LTS's package).
  A version without a job is untested.
- **Tests that cannot exist on Windows are compiled out, not skipped**
  (`#[cfg(unix)]`), so they never count as passed there: the FTPS round
  trip against vsftpd (a Linux server), the direct named-volume capture
  (Linux docker-data paths), and the restore-promotion unit tests for
  dangling symlinks, setuid/setgid/sticky bits and a symlinked source
  root (unix permission and symlink semantics). They run on the ubuntu
  job. `timer install` is tested for its refusal off Linux, and the
  generated units are checked with `systemd-analyze` on Linux only.
- **One test is `#[ignore]`d on Windows only**: the unreadable-source
  (restic exit 3) backup test. Its scenario needs a file restic cannot
  read; the hosted runner is elevated and its restic read a file held
  open with share mode 0. It runs on the ubuntu job and locally on an
  unelevated Windows shell with `--include-ignored`.

Locally, point the overrides at your tools:

```sh
VAULTLINE_RESTIC_BIN=/path/to/restic cargo test --workspace
# everything, failing instead of skipping (needs Docker and every tool):
VAULTLINE_TEST_REQUIRE=1 cargo test --workspace -- --include-ignored
```

## The container harness

`tests/containers.rs` uses testcontainers (PostgreSQL; the SFTP
consumer lives in tests/storage.rs). It is
`#[ignore]`d by default because it needs a running Docker engine:

```sh
cargo test --test containers -- --ignored
```

Recorded 2026-09-07: with the Docker engine stopped, the harness fails
fast with a clear connection error — that is the designed behavior.
Since the CI-honesty change, the ubuntu job runs it with the other
ignored Docker tests.

## What is deliberately not tested yet

- The systemd `install` path itself runs nowhere in CI — unit-content
  generation is fully tested; the install command's systemd interaction
  is thin (write + daemon-reload + enable) and Linux-privilege-gated.
- The SFTP proof is docker-gated (run with `--include-ignored`) —
  it authenticates with a test-owned key file through the product's
  own `key_file`/`known_hosts` wiring (agent-free since 0.9.0: no
  ssh-agent, no mutation of the user's `~/.ssh/known_hosts`), so it
  executes locally on Windows and on the hosted ubuntu job. The named
  docker-volume proof is Unix-gated AND mountpoint-reachability-gated:
  on Desktop VMs the mountpoint lives inside the Docker VM, so the
  proof skips there with the reason named; on the hosted job CI
  grants docker-data traversal and the proof executes. The sidecar
  and pause-first proofs are docker-gated but NOT Unix-gated:
  host-path volumes + real containers run on Desktop and native
  Linux alike.
- Sanitizer fuzzing is targeted, not blanket (the 1.0-finalization
  decision): ONE cargo-fuzz target — the configuration parser, the
  largest untrusted-input surface — runs as a 60-second libFuzzer+ASan
  smoke on the nightly CI job (.github/workflows/fuzz.yml, weekly +
  manual). The deterministic 2000-round mutation harness remains the
  every-push proof on stable Rust. Locally the target compiles; the
  smoke executes on the ubuntu job (Windows lacks the ASan runtime
  DLL — recorded).
- Benchmarks: the std-only example (examples/bench.rs) measures the
  hot paths as medians (configuration load+validate, retention plan,
  cron evaluation, the state round trip, and CLI startup); the
  baseline is committed and scripts/bench-check.py gates regressions
  at 3x.

## Running everything

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
cargo vet check --store-path supply-chain
cargo deny check
python scripts/check-workflows.py
python scripts/bench-check.py
git diff --check
```

(The maintainer checklist in CONTRIBUTING.md carries the same gates in
the order to run before every push; bench-check and diff-check round it
out — the release checklist treats all of them as release gates.)
