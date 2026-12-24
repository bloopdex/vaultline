# Vaultline 3.0 — Implementation log and handoff

This is the durable record of 3.0 work: what is done, the evidence for
it, what is open, and what the next person needs to know. Newest
entries first. Each entry names commits and CI run ids. Never record a
result that was not observed.

## Current state

- **Phase:** 0 (design) complete. Phase 1 is next.
- **Branches:** 3.0 work happens on `master`, through PRs. The 2.0.x line is `release/2.0.x` (latest `v2.0.3`).
- **Open risks:**
  - GHCR package visibility for the dashboard image. A first push may
    create a private package. Visibility can only be changed in the
    GitHub UI by the owner. Check it with an anonymous pull before the
    release.
  - No local Docker on the development machine. Image builds and
    container tests run in CI only.

## Log

### 2026-12-24 — Phase 0 complete

- The manifest discovery probe (probe §5): Linux CI run 51658682025
  (0.16.4, 0.17.1, 0.18.1, 0.20.0) plus a local Windows run on 0.20.0.
  Its fixtures are committed.
- Decisions written: `VAULTLINE-3.0-DECISIONS.md`.
- ADR-013 accepted (floor 0.17.1). ADR-014 added (the dashboard and the
  local API).
- The roadmap was rewritten into phases 1–9.
