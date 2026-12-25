# Architecture Decision Records

Each record: Context → Decision → Consequences, plus the alternatives
considered and the explicit revisit conditions. The numbering continues the
`ADR-V0-n` identifiers used during the research phase (the research record
lives in the project graph; the repository is the durable home).

| ADR | Subject | Status |
|---|---|---|
| [001](001-rust-implementation-language.md) | Implementation language: Rust (ADR-V0-1) | accepted |
| [002](002-engine-strategy-restic-orchestration.md) | Backup engine strategy: orchestrate restic via its `--json` contract (ADR-V0-2) | accepted |
| [003](003-application-recovery-model.md) | The Application Recovery Model and verification levels L1–L6 (ADR-V0-3) | accepted |
| [004](004-storage-abstraction.md) | Storage abstraction: WHAT vs WHERE, backend order (ADR-V0-4) | accepted (FTP exclusion superseded by 011) |
| [005](005-operations-scheduling.md) | Operations & scheduling: cron execution, explainable retention, prune safety, systemd timers (ADR-V0-5) | accepted |
| [006](006-l6-rehearsal-and-app-checks.md) | L6 rehearsal automation, executable app checks, and the hardening layer (ADR-V0-6) | accepted |
| [007](007-reliability-and-performance.md) | Reliability & performance: stale-lock recovery, vanished-source defense, rehearsal isolation, the benchmark baseline (ADR-V0-7) | accepted |
| [008](008-release-and-ecosystem.md) | Release & ecosystem: sidecar and pause-first volume capture, recorded capture paths, the cross-platform path map, the release machinery, the deferred signal edges (ADR-V0-8) | accepted |
| [009](009-v1-completion-boundary.md) | The 1.0 completion boundary: the remaining-items classification, the two finalization fixes, the raw-recovery path, the fuzzing decision, the 1.0 acceptance criteria (ADR-V0-9) | accepted (FTP item superseded by 011) |
| [010](010-yaml-configuration-and-templates.md) | YAML configuration format (noyalib, strict parsing, breaking with no migration), template-driven `init` for the implemented backends (GCS/Azure not selectable; its FTP exclusion is superseded by ADR-011) | accepted (amended by 011) |
| [011](011-ftp-storage-and-sftp-hardening.md) | FTP/FTPS storage through restic's rclone backend (explicit `tls` choice, plaintext warned, isolated from rclone config/env), SFTP hardening (host validation, strict host keys, connection timeouts) | accepted |
| [012](012-repository-unlock-and-pending-reclamation.md) | `backup unlock` through restic's own `unlock` (stale locks only, remaining holders reported, exit 1); prune records the forget before reclaiming and retries an unfinished reclamation; lock contention no longer diagnosed as a wrong password; the password value never in diagnostics | accepted |
| [013](013-3.0-direction.md) | The 3.0 direction: restic kept (floor 0.17.1, provisional), the repository as source of truth (tagged snapshots with an in-snapshot manifest, state as a rebuildable cache), JSON Lines history, versioned config, named policies, bounded execution, one credential source per secret, the exit-code/JSON contract, 2.0.x as a maintenance line | accepted (floor 0.17.1 confirmed; decision 4 amended by 014) |
| [014](014-dashboard-and-local-api.md) | An optional dashboard image over a local API: `vaultline serve` (loopback by default, bearer token, Host check, no cookies), operations as fixed-argv child runs of the same binary, the state lock for concurrency, a static nginx-unprivileged image on GHCR with no binary or secret inside | accepted (the image and its token page superseded by 015) |
| [015](015-dashboard-2-accounts-and-server.md) | Dashboard 2.0: a separate Rust server (`vaultline-dashboard`) that holds serve's token and never gives it to a browser; accounts in its own SQLite database (Argon2id), roles enforced on the server, server-side sessions (`__Host-` cookie, CSRF token, idle and absolute expiry), login throttling, optional TOTP, an audit log, staged restores with confirmation and re-authentication, HTTPS through a trusted proxy only, released on its own (`dashboard-v*`) | accepted |
