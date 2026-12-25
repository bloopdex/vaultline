# Vaultline documentation

The documentation tree, organized by concern.

## Getting started

- [install.md](install.md) — release files and installers, checksums,
  platforms, what the host needs, upgrading and uninstalling
- [quickstart.md](quickstart.md) — from nothing to a verified backup
  and a restore, with a local repository
- [restic-compatibility.md](restic-compatibility.md) — the 0.17.1
  floor, the versions CI tests, Ubuntu 24.04, and what Vaultline
  relies on from restic

## Design & decisions

- [architecture.md](architecture.md) — the design, crate layout, and the
  engine-agnostic boundary
- [adr/](adr/) — architecture decision records (language, engine strategy,
  the recovery model, the storage abstraction, operations, hardening,
  reliability, release & ecosystem, the 1.0 completion boundary, YAML
  configuration & templates)
- [release/RELEASE-CHECKLIST.md](release/RELEASE-CHECKLIST.md) — the
  reproducible release procedure (tag-driven, checksummed, smoke-tested)
- [release/3.1.0.md](release/3.1.0.md) — the 3.1.0 release notes (the
  `doctor` API endpoint)
- [release/dashboard-2.0.0.md](release/dashboard-2.0.0.md) — the
  Vaultline Dashboard 2.0.0 release notes
- [release/3.0.1.md](release/3.0.1.md) — the 3.0.1 release notes (restore
  ownership fix)
- [release/3.0.0.md](release/3.0.0.md) — the 3.0.0 release notes
- [benchmarks/3.0-end-to-end.md](benchmarks/3.0-end-to-end.md) — backup
  overhead against 2.0.3, `status` latency and `state rebuild` time
- [3.0/](3.0/) — the 3.0 research, design, decisions, roadmap and
  implementation log, with the restic probes, and
  [ADR-013](adr/013-3.0-direction.md)

## Guides

- [scheduling.md](scheduling.md) — systemd timers, `schedule run`, cron
  in UTC, missed runs, and secrets in units
- [verification.md](verification.md) — the levels L1–L6, `backup
  verify`, app checks and the L6 rehearsal, and how the level is
  recorded
- [retention.md](retention.md) — the `keep_*` rules, the prune preview
  and `--apply`, the reasons, and an interrupted reclaim

## Reference

- [config.md](config.md) — the `vaultline.yml` reference: every field,
  the validation rules, and the annotated example
- [cli.md](cli.md) — commands, the exit-code contract, logging and output
  contracts
- [exit-codes.md](exit-codes.md) — the exit codes and categories
- [json.md](json.md) — the `--json` document: contract fields, schema
  names, and what is stable
- [policies.md](policies.md) — named policies: per-component schedules,
  retention and verification
- [migration-3.0.md](migration-3.0.md) — upgrading from 2.x: restic,
  `config migrate`, the state file, rollback
- [history-format.md](history-format.md) — the operation history: the
  JSON Lines format, what each command records, damage and rotation
- [manifest-format.md](manifest-format.md) — the manifest each snapshot
  carries, its tags, and discovery
- [execution.md](execution.md) — time limits, signals, retries, hooks
  and the environment every child program gets
- [credentials.md](credentials.md) — the four secret sources
  (environment, systemd credential, file, command), the one-source
  rule, systemd units and the 0.8.0–2.0.0 password disclosure
- [dashboard.md](dashboard.md) — `vaultline serve` and the optional
  Vaultline Dashboard 2.0: installing, configuring, the first
  administrator, roles, sessions, the dashboard's database, upgrade,
  removal, and serve's API reference
- [dashboard-2/](dashboard-2/) — Dashboard 2.0's assessment, API
  contract ([API.md](dashboard-2/API.md)) and security model
  ([SECURITY.md](dashboard-2/SECURITY.md))
- [restore.md](restore.md) — how a restore plans and writes: the
  preview, overwrite policies, selective restore, refused destinations,
  the guarantees and their tests.
- [health.md](health.md) — `status` health (OK/WARN/FAIL/UNKNOWN, reasons,
  missed runs, recoverable) and the `doctor` checks

## Quality & operations

- [vps.md](vps.md) — the VPS walkthrough: SFTP storage, scheduling with
  systemd timers, and FTP/FTPS for servers that offer nothing else
- [disaster-recovery.md](disaster-recovery.md) — the VPS-disappears
  runbook (discover, restore, verify, and the raw-recovery fallback)
- [security.md](security.md) — the threat model (threat → boundary →
  defense)
- [testing.md](testing.md) — the test strategy and how to run each layer
- [observability.md](observability.md) — structured logging and the named
  metrics
- [limitations.md](limitations.md) — what is missing, why, what happens
  instead, and what would remove each limitation
- [VAULTLINE-2X-STABILITY-AUDIT.md](VAULTLINE-2X-STABILITY-AUDIT.md) — the
  2026-12-24 release-readiness audit of 2.x: validation evidence, confirmed
  defects, and the FAIL decision that gates 3.0 work
