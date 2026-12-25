# Vaultline documentation

The documentation tree, organized by concern.

## Design & decisions

- [architecture.md](architecture.md) — the design, crate layout, and the
  engine-agnostic boundary
- [adr/](adr/) — architecture decision records (language, engine strategy,
  the recovery model, the storage abstraction, operations, hardening,
  reliability, release & ecosystem, the 1.0 completion boundary, YAML
  configuration & templates)
- [release/RELEASE-CHECKLIST.md](release/RELEASE-CHECKLIST.md) — the
  reproducible release procedure (tag-driven, checksummed, smoke-tested)

## Reference

- [config.md](config.md) — the `vaultline.yml` reference: every field,
  the validation rules, and the annotated example
- [cli.md](cli.md) — commands, the exit-code contract, logging and output
  contracts
- [policies.md](policies.md) — named policies: per-component schedules,
  retention and verification
- [migration-3.0.md](migration-3.0.md) — upgrading from 2.x: restic,
  `config migrate`, the state file, rollback
- [history-format.md](history-format.md) — the operation history: the
  JSON Lines format, what each command records, damage and rotation
- [execution.md](execution.md) — time limits, signals, retries, hooks
  and the environment every child program gets
- [credentials.md](credentials.md) — the four secret sources
  (environment, systemd credential, file, command), the one-source
  rule, systemd units and the 0.8.0–2.0.0 password disclosure
- [dashboard.md](dashboard.md) — the optional dashboard image and
  `vaultline serve`: running both, what the token allows, removal, and
  the API reference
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
- [3.0/](3.0/) — the 3.0 research, design and roadmap (proposed; no 3.0
  code exists yet) and [ADR-013](adr/013-3.0-direction.md)
