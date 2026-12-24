# Vaultline 3.0 — Roadmap

*Status: Phase 0 (design) complete · implementation phases 1–9 follow ·
updated 2026-12-24*

The phases implement [the design](VAULTLINE-3.0-DESIGN.md) and
[the Phase 0 decisions](VAULTLINE-3.0-DECISIONS.md) in dependency
order. A phase is reported complete only with evidence: CI run ids,
test names and counts, with skipped and ignored tests listed. Progress
is recorded in [the implementation log](IMPLEMENTATION-LOG.md).

## Lines of development

| Line | Branch | What goes there |
|---|---|---|
| **2.0.x maintenance** | `release/2.0.x` | Fixes and security fixes only. Released: 2.0.1, 2.0.2, 2.0.3. |
| **3.0 development** | `master` (from the merge of the design) | Phases 1–9 and the dashboard |

A fix that applies to both lines lands on `release/2.0.x` first and is
merged forward. 3.0 never relies on a redesign to fix a defect that
2.0.x users still have.

## Done before 3.0 implementation

- **2.0.2** (2026-12-24): the research §A.2 defects.
  `docs/release/2.0.2.md`.
- **2.0.3** (2026-12-24): a missing local repository with restic 0.16.4
  is reported as missing. `docs/release/2.0.3.md`.
- **Probes 1–5** ([RESTIC-PROBES.md](probes/RESTIC-PROBES.md)).
- **The restic CI matrix**: 0.16.4, 0.17.1, 0.18.1 and 0.20.0.
- **Phase 0, the design:**
  - the decisions (domain model, manifest, the seven history points,
    exit codes, migration and downgrade, security invariants,
    component boundaries, test strategy);
  - ADR-013 accepted, with the floor of 0.17.1;
  - ADR-014, the dashboard and the local API.

## Phase 1 — Foundation and compatibility

- The restic version check. Below 0.17.1 a run fails with exit 8, and
  `doctor` names the upgrade path.
- Categories and the exit-code table (DECISIONS §4) in
  `vaultline-core::error`. Classification uses restic exit codes.
- One JSON document per `--json` command, carrying `schema`,
  `outcome` and `exit_code`. Diagnostics go to stderr.
- CI: Linux 0.17.1, 0.18.1 and 0.20.0; Windows 0.20.0. The 0.16.4 job
  asserts the refusal.

**Acceptance:** the exit-code table test, `json_stdout_is_one_document`,
and the refusal test on 0.16.4.

## Phase 2 — Manifests and reconstruction

- Tags, the staged manifest, read-back (DECISIONS §2).
- `vaultline state rebuild`, and reconciliation before state reads.

**Acceptance:** the disaster-recovery test on Linux and Windows. Orphan,
corrupt and unsupported diagnostics. Legacy 2.x snapshots stay
restorable. The manifest leak test.

## Phase 3 — Configuration, policies and history

- `version: 2`, v1 read in memory, `config migrate` (preview,
  `--check`, `--write` with `.v1.bak`).
- Named policies, one snapshot per policy group, per-policy retention.
- JSON Lines history (DECISIONS §3), and state v2 with
  `state.json.v1.bak`.
- `vaultline history [--json]`.

**Acceptance:** the migration goldens, retention equivalence with the
2.0.1 fixtures, every history test named in DECISIONS §3, and the
history leak test.

## Phase 4 — Execution orchestration

- The process helper: deadline, signal, 30 s grace, kill, environment
  scrub.
- Timeouts per step, cancellation recorded as `interrupted` with exit
  130, bounded retries for the transient categories, argv-only hooks.

**Acceptance:** a hung child is killed and the lock is released.
SIGTERM during backup, prune, check and restore leaves `interrupted`
(unix). Every `Command::new` goes through the helper (grep test).

## Phase 5 — Verification and health

- `status` health with reasons, missed-run detection, last backup
  versus last verified versus last check, and `recoverable`.
- The new `doctor` checks.

**Acceptance:** the table-driven health test, including DST. The leak
test on `status --json` and `doctor --json`.

## Phase 6 — Restore and retention

- `restore --preview`, normalized across restic versions; overwrite
  policies; `--source` and `--include`; destination validation;
  restore reports in history.
- The retention preview names its policy. Preview equals apply.

**Acceptance:** every row of the D-8 guarantee table has its test.
Preview-equals-execution and dry-run-equals-apply pass.

## Phase 7 — CLI completeness and the dashboard

- Credential sources (D-6), with exactly one per secret.
- `vaultline serve` (ADR-014): auth, Host check, the routes, child-run
  operations, cancel, config edit.
- `dashboard/`: the static frontend, the nginx config and the
  Containerfile.
- CI builds the image, scans it with Trivy and smoke-tests it with
  Docker and Podman.

**Acceptance:** the API auth and validation tests. The image smoke job.
The credential leak tests.

## Phase 8 — Hardening and compatibility

- A security review against DECISIONS §6. Critical and high findings
  block.
- The upgrade test: 2.0.3, then 3.0, then rollback.
- The full documentation set.

## Phase 9 — Performance and release

- Measure before optimizing: backup overhead versus 2.0.3, rebuild time
  per snapshot, `status` latency. The numbers are recorded.
- The release gate, `v3.0.0`, the GitHub release, the GHCR image,
  independent verification, and the post-release records.

## Optional items (none blocks 3.0)

| Item | Note |
|---|---|
| Multi-destination | Promotion conditions in DESIGN §D-4 |
| Notifications (`OnFailure=` template, `notify:` hook) | No built-in HTTP client |
| Capacity reporting (`restic stats`) | |
| Recovery drills with observed RTO | L6 exists |
| `key rotate` | restic 0.17 `key` subcommands |
| An embedded UI in `serve` | ADR-014 alternatives |
