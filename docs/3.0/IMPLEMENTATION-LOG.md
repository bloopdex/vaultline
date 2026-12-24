# Vaultline 3.0 — Implementation log and handoff

This is the durable record of 3.0 work: what is done, the evidence for
it, what is open, and what the next person needs to know. Newest
entries first. Each entry names commits and CI run ids. Never record a
result that was not observed.

## Current state

- **Phase:** 1 (foundation and compatibility) in review on `feat/3.0-phase1`.
- **Branches:** 3.0 work happens on `master`, through PRs. The 2.0.x line is `release/2.0.x` (latest `v2.0.3`).
- **Open risks:**
  - GHCR package visibility for the dashboard image. A first push may
    create a private package. Visibility can only be changed in the
    GitHub UI by the owner. Check it with an anonymous pull before the
    release.
  - No local Docker on the development machine. Image builds and
    container tests run in CI only.

## Log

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
