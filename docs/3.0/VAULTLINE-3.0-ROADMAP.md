# Vaultline 3.0 — Roadmap (Stage D)

*Status: proposed — no phase has started · written 2026-12-24*

The phases implement [the design](VAULTLINE-3.0-DESIGN.md) in
dependency order. Each phase ends at a boundary: its acceptance
criteria are met and CI is green on Linux and Windows with skips
enforced as failures (`VAULTLINE_REQUIRE_*`), as for 2.0.1. A phase is
reported complete only with that evidence: the CI run ids and the
test names.

## Lines of development

| Line | Branch | What goes there |
|---|---|---|
| **2.0.x maintenance** | `release/2.0.x` (from `v2.0.1`) | Fixes for the research §A.2 defects, security fixes. No features. Tags `v2.0.2`, … |
| **3.0 development** | `master` once Phase 1 starts. Until then, design branches only. | Phases 1–5 |

A fix that applies to both lines lands on `release/2.0.x` first and is
merged forward. 3.0 never relies on a redesign to fix a defect that
2.0.x users still have.

## Phase 0 — 2.0.2 maintenance release (precondition, not 3.0)

**Status: done.** Vaultline 2.0.2 was released 2026-12-24:
- `v2.0.2` at `b70da86`;
- https://github.com/bloopdex/vaultline/releases/tag/v2.0.2;
- the record is `docs/release/2.0.2.md` on `release/2.0.x`.

Scope: the research §A.2 list.

- **M4, unknown fields.** *Correction:* this was already satisfied.
  Every 2.x binary refuses a state file whose `version` is not 1, both
  on load and therefore before any save (`State::load`,
  `unsupported_state_version_is_refused`). A 3.0 state (v2) is refused,
  not rewritten. 2.0.2 documents the remaining case, a downgrade below
  2.0.1, in `docs/limitations.md`.
- M8 (https health checks, connect timeout), M9 (volume restore on a
  fresh host, the declared image), M10 (path-map component matching).
- Percent-decoding of URI userinfo.
- A `doctor` check for timer environment variables.
- The Low items: bounded no-op prune records, the unlock count,
  `"applied"` printed after the apply, `prune --json` stdout.

**Acceptance:**
- Each fix has a regression test that was seen failing first.
- CI is green on both platforms.
- The CHANGELOG has a 2.0.2 entry, and the release follows the 2.0.1
  process (`docs/release/`).
- M8 may be deferred to 3.0 if TLS needs a new dependency. That
  decision is recorded, not made silently.

## Phase 1 — Foundations

Designs: D-9 (contract, restic floor), D-3 (config versioning), D-2
(history), and the state v2 bump.

- Detect the restic version; refuse anything below 0.17.1 with exit 8.
- Classify failures by exit code; message text is no longer used for
  control flow.
- The exit-code table, the error categories, and the `--json` document
  for every command.
- `version:` in the config, v1 read in memory, `config migrate`
  (`--check`, `--write`).
- The JSON Lines history, `STATE_VERSION = 2`, and the state
  migration with `*.v2.bak`.

**Acceptance:**
- The exit-code table test passes, and so do the JSON schema snapshot
  tests.
- A CI job is pinned to restic 0.17.1, next to 0.18.1 and 0.20.0.
- Every template migrates losslessly; the golden tests pass.
- **Retention equivalence:** the 2.0.1 fixtures give identical keep and
  forget sets through 3.0.
- History: the torn-line, interrupted-run and rotation tests pass, and
  the leak test passes on history and on every `--json` failure.
- An upgrade test: a 2.0.1 state dir and config, then a 3.0 backup.
  Nothing is lost, and the 2.0.1 snapshots still restore.

## Phase 2 — Self-describing repository

Design: D-1. Depends on Phase 1.

- Snapshot tags and the in-snapshot manifest.
- `state rebuild`.
- Reconciliation with the engine before every state read.

**Acceptance:**
- The probe is recorded: the manifest can be located on 0.17.1 and
  0.20.
- **The disaster-recovery test**: back up, delete the state dir,
  rebuild, then a procedure restore with `--verify` reaching L6. It
  runs in CI on Linux and Windows.
- Legacy snapshots written by 2.0.1 stay restorable.
- Orphaned and newer-format snapshots are reported, never deleted.
- `disaster-recovery.md` is rewritten around `state rebuild`.

## Phase 3 — Policies and bounded execution

Designs: D-4 and D-5. Depends on Phase 1. It can run in parallel with
Phase 2, apart from the policy tag, which waits for D-1.

- Named policies; one snapshot per policy group; per-policy retention.
- The append-only refusal.
- The subprocess helper with timeouts and cancellation.
- Retries for transient categories.
- argv-only hooks.

**Acceptance:**
- **The dry-run-equals-apply test** is in CI.
- Per-policy retention golden tests and the partial-run test pass.
- A hung child is killed at its timeout and the lock is released.
- SIGTERM leaves an `interrupted` entry and exits 130 (unix).
- Retries happen only for the transient categories.
- The grep test passes: every `Command::new` goes through the helper.
- The hook tests pass: environment scrub, redaction, and abort versus
  continue.

## Phase 4 — Health, verification and recovery

Designs: D-7, D-8, and L2+ (`--read-data-subset` and `--read-data`
schedules). Depends on Phases 1 and 2.

- `status` health with reasons.
- Missed-run detection.
- The new `doctor` checks.
- Scheduled data verification.
- `restore --preview`, overwrite policies, `--source` and `--include`,
  destination validation and restore reports.

**Acceptance:**
- The table-driven health rule test passes, including the missed-run
  tests across DST.
- Every row of the D-8 recovery-guarantee table has a test in CI.
- The preview-equals-execution test passes.
- The leak test passes on `status --json` and `doctor --json`.
- `observability.md` documents each health state and what each
  verification level proves (research B.2).

## Phase 5 — Credentials, upgrade path and release

Design: D-6, plus the release work.

- The credential sources and the exactly-one-source validation.
- `LoadCredential` in generated units.
- The upgrade guide: the exit-code changes, the config migration, the
  state migration, rollback from `*.bak`, timers, and the new restic
  floor.
- The compatibility policy in `cli.md`.

**Acceptance:**
- Per-source credential tests and the permission refusal pass.
  `systemd-analyze verify` passes on the generated units.
- **The full upgrade test** passes. Start from a 2.0.1 install: config,
  state, a timer and snapshots. Upgrade to 3.0 and lose no policy,
  retention behavior, credential reference or schedule. Roll back to
  2.0.2 from the backups.
- A stability audit in the 2.x style is run before the release
  candidate, and it must pass.
- The release follows `docs/release/` with explicit owner approval.

## Optional items (fit after the phase they depend on; none blocks 3.0)

| Item | After | Note |
|---|---|---|
| Multi-destination (`destinations:`) | Phase 3 | Largest optional item. Research open question 2. |
| Notifications (`OnFailure=` template, `notify:` hook) | Phase 4 | No built-in HTTP client |
| Capacity and growth reporting (`restic stats`) | Phase 4 | |
| Recovery drills with observed RTO | Phase 4 | L6 exists; adds scheduling and recording |
| Backup groups and dependency ordering | Phase 3 | Only on a concrete use case |
| `key rotate` | Phase 5 | restic 0.17 `key` subcommands |
| Audit event log separate from history | Phase 4 | Only if history proves insufficient |

## Recommended next step

Done on 2026-12-24:
- Phase 0 (2.0.2);
- the three probes ([probes/RESTIC-PROBES.md](probes/RESTIC-PROBES.md));
- the restic 0.17.1 CI job (on `release/2.0.x`, PR #9);
- the owner's answers to the three open questions.

**Next:** write the seven JSON Lines history definitions (DESIGN §D-2)
and the D-9 exit-code table as reviewed decisions. Then confirm or
revise the 0.17.1 floor, and move ADR-013 to *accepted*. Phase 1
implementation starts only after that review.
